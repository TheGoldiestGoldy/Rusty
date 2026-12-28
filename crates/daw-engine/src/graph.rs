// SPDX-License-Identifier: GPL-3.0-or-later
//! Precompiled DAG for track/return/master routing. Construct or edit ONLY off the audio thread.
//! Every buffer, edge delay, and node is allocated before the processor starts.

use crate::arrangement_schedule::AutomationSpan;
use crate::effects::{EffectRack, KEY_SLOTS, KeyInputs};
use crate::instruments::Instrument;
use crate::live_plugin::{LiveMidiMessage, PluginTransportTimeline};
use crate::midi_fx::{MidiFxChain, MidiFxEventBuffer};
use crate::monitor::{MonitorCursor, RecordingMonitor};
use daw_core::{TempoMap, TimeSignature};
use std::f32::consts::TAU;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

mod beats_clip;
mod device_rack;
mod instrument_rack;
pub use device_rack::{PreparedRack, RackInsertNode};
use instrument_rack::{MidiRackBlock, MidiRackLink, MidiRackMessage};
mod node_tap;
mod offline_clip;
#[path = "graph_pdc.rs"]
pub(crate) mod pdc;
mod spatial;
mod streamed_clip;
mod warped_clip;
pub use beats_clip::{BeatSlice, BeatsLaneClip, detect_onsets as detect_beat_onsets};
pub use offline_clip::OfflineLaneClip;
pub use streamed_clip::{LaneClipPlacement, StreamedLaneClip};
#[cfg(test)]
pub(crate) use warped_clip::test_serial as warp_test_serial;
#[cfg(feature = "test-gates")]
#[doc(hidden)]
pub fn test_clear_warp_voice_registry() {
    warped_clip::test_clear_voice_registry();
}
#[cfg(feature = "test-gates")]
#[doc(hidden)]
pub fn test_wait_warp_voices_ahead(frames: u64, timeout: std::time::Duration) -> bool {
    warped_clip::test_wait_voices_ahead(frames, timeout)
}
pub use warped_clip::{
    MAX_WARP_SPEED, WarpMapPoint, WarpMode, WarpParams, WarpPlaybackMap, WarpedLaneClip,
};

// A track may need clip and monitor nodes, an insert bus, and a tap
// bus. The two remaining slots are for the metronome and master.
/// Maximum direct stereo pairs exposed by the supported desktop drivers.
pub const MAX_OUTPUT_PAIRS: usize = 32;
pub(crate) const MAX_NODES: usize = 4 * daw_core::session::MAX_TRACKS + 2 + MAX_OUTPUT_PAIRS;
const MAX_VOICES: usize = 16;
/// Longest block [`AudioGraph::render_block`] renders in one node-major pass.
pub const MAX_BLOCK: usize = 128;
const _: () = assert!(MAX_BLOCK <= crate::live_plugin::LIVE_BLOCK);
/// `AudioGraph::key_out_index` value for nodes that key nothing.
const NO_KEY: usize = usize::MAX;
pub(crate) const MAX_DELAY_SAMPLES: usize = 262_144;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StereoFrame {
    pub left: f32,
    pub right: f32,
}

impl StereoFrame {
    pub const ZERO: Self = Self {
        left: 0.0,
        right: 0.0,
    };

    pub(crate) fn scaled(self, amount: f32) -> Self {
        Self {
            left: self.left * amount,
            right: self.right * amount,
        }
    }

    pub(crate) fn add(&mut self, other: Self) {
        self.left += other.left;
        self.right += other.right;
    }
}

#[derive(Debug, Clone, Copy)]
struct Voice {
    note: u8,
    phase: f32,
    phase_step: f32,
    velocity: f32,
    active: bool,
}

impl Voice {
    const SILENT: Self = Self {
        note: 0,
        phase: 0.0,
        phase_step: 0.0,
        velocity: 0.0,
        active: false,
    };
}

/// How a clip reads its source: backwards and/or at a varispeed rate.
/// `rate` is source frames consumed per output frame (2 = an octave up).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipPlayback {
    pub reversed: bool,
    pub rate: f64,
}

impl ClipPlayback {
    /// Forward at the source speed.
    pub const NORMAL: Self = Self {
        reversed: false,
        rate: 1.0,
    };

    /// Build from the clip's saved settings; a bad rate falls back to 1.
    pub fn new(reversed: bool, rate: f64) -> Self {
        Self {
            reversed,
            rate: if rate.is_finite() && rate > 0.0 {
                rate
            } else {
                1.0
            },
        }
    }

    fn is_plain(self) -> bool {
        !self.reversed && self.rate == 1.0
    }
}

#[derive(Debug)]
pub enum Source {
    Silence,
    /// A MIDI track's event source when its instruments live on rack branches.
    RackMidi(Box<instrument_rack::RackMidiSource>),
    /// Input-to-output monitoring only while armed. The raw microphone path
    /// never overwrites recorded WAV data and is disabled by default.
    LiveInput {
        monitor: std::sync::Arc<RecordingMonitor>,
        cursor: MonitorCursor,
    },
    #[cfg(feature = "native-pipewire")]
    PipeWireInput {
        capture: std::sync::Arc<crate::driver_pipewire::PipeWireCapture>,
        channels: Option<daw_core::RecordInputChannels>,
        cursor: u64,
        fallback: std::sync::Arc<RecordingMonitor>,
        fallback_cursor: MonitorCursor,
    },
    /// Sample-aligned synthesized metronome; first beat of the bar is accented.
    /// No samples, timers or allocations are required in the audio callback.
    Metronome {
        bpm: f64,
        beats_per_bar: u8,
        beat_denominator: u8,
    },
    TimelineMetronome {
        timeline: PluginTransportTimeline,
        click: (u64, u64, bool),
    },
    /// Lightweight built-in diagnostic generator; no disk or allocations on RT.
    Tone {
        frequency_hz: f32,
        phase: f32,
    },
    /// Buffers must be prepared/resampled by the control thread, in project sample rate.
    Samples {
        frames: std::sync::Arc<[StereoFrame]>,
        start_frame: u64,
    },
    /// Arrangement playback bounded by a clip's edited end position.
    /// Non-destructive trim prevents audio from continuing past the visible clip.
    TrimmedSamples {
        frames: std::sync::Arc<[StereoFrame]>,
        start_frame: u64,
        end_frame: u64,
        /// Non-destructive source start offset for split clips.
        source_offset_frames: u64,
        gain: f32,
        fade_in_frames: u64,
        fade_out_frames: u64,
        play: ClipPlayback,
    },
    /// Every Arrangement clip of one audio track, played by a single node so
    /// the track's effects run once (not once per clip) and a project's clip
    /// count no longer adds graph nodes. Build with [`Source::clip_lane`].
    ClipLane(ClipLane),
    /// Session-mode playback with zero allocation in the audio callback.
    /// Short samples are silent for the remainder of a quantized loop.
    LoopedSamples {
        frames: std::sync::Arc<[StereoFrame]>,
        start_frame: u64,
        loop_frames: u64,
        source_offset_frames: u64,
        gain: f32,
        fade_in_frames: u64,
        fade_out_frames: u64,
        play: ClipPlayback,
    },
    /// Fixed 16-voice sine synth for MIDI engine verification (not a plugin replacement).
    MidiSine {
        voices: Box<[MidiVoice; MAX_VOICES]>,
        next_voice: usize,
        /// Pitch-wheel frequency ratio (1.0 = centre).
        bend: f32,
        /// Bend range in semitones (RPN 0).
        bend_range: f32,
        rpn: (u8, u8),
    },
    /// Built-in SoundFont instrument engine (rustysynth). Owned exclusively by
    /// the render thread; presets swap in through a lock-free ring inside the
    /// instrument, never through a graph rebuild.
    SoundFont {
        instrument: Box<dyn Instrument>,
    },
}

/// One clip of a [`ClipLane`]: the same fields as `Source::TrimmedSamples`.
#[derive(Debug, Clone)]
pub struct LaneClip {
    pub frames: std::sync::Arc<[StereoFrame]>,
    pub start_frame: u64,
    pub end_frame: u64,
    pub source_offset_frames: u64,
    pub gain: f32,
    pub fade_in_frames: u64,
    pub fade_out_frames: u64,
    pub crossfade_frames: u64,
    pub crossfade_curve: daw_core::CrossfadeCurve,
    pub play: ClipPlayback,
}

impl LaneClip {
    fn sample(&self, position: u64) -> StereoFrame {
        trimmed_sample(
            &self.frames,
            position,
            self.start_frame,
            self.end_frame,
            self.source_offset_frames,
            self.gain,
            self.fade_in_frames,
            self.fade_out_frames,
            self.play,
        )
    }
}

/// A prepared source on an Arrangement track.
#[derive(Debug)]
pub enum LaneClipSource {
    Resident(LaneClip),
    Streamed(Box<StreamedLaneClip>),
    Offline(Box<OfflineLaneClip>),
    /// Time-stretched and/or pitch-shifted by a worker thread (brief 240).
    Warped(Box<WarpedLaneClip>),
    /// Beats warp: transient slices at original speed (brief 240 slice 7).
    Beats(Box<BeatsLaneClip>),
}

impl LaneClipSource {
    fn warp_worker_failed(&self) -> bool {
        matches!(self, Self::Warped(clip) if clip.worker_failed())
    }

    fn placement(&self) -> LaneClipPlacement {
        match self {
            Self::Resident(clip) => LaneClipPlacement {
                start_frame: clip.start_frame,
                end_frame: clip.end_frame,
                source_offset_frames: clip.source_offset_frames,
                gain: clip.gain,
                fade_in_frames: clip.fade_in_frames,
                fade_out_frames: clip.fade_out_frames,
                crossfade_frames: clip.crossfade_frames,
                crossfade_curve: clip.crossfade_curve,
                play: clip.play,
            },
            Self::Streamed(clip) => clip.placement,
            Self::Offline(clip) => clip.placement,
            Self::Warped(clip) => clip.placement,
            Self::Beats(clip) => clip.placement,
        }
    }

    fn sample(&mut self, position: u64, block: u64, wrapped: bool) -> StereoFrame {
        match self {
            Self::Resident(clip) => clip.sample(position),
            Self::Streamed(clip) => clip.sample(position, block, wrapped),
            Self::Offline(clip) => clip.sample(position, false),
            Self::Warped(clip) => clip.sample(position, block),
            Self::Beats(clip) => clip.sample(position),
        }
    }

    fn seam_sample(&mut self, position: u64) -> StereoFrame {
        match self {
            Self::Resident(clip) => clip.sample(position),
            Self::Streamed(clip) => clip.seam_sample(position),
            Self::Offline(clip) => clip.sample(position, true),
            Self::Warped(clip) => clip.seam_sample(position),
            Self::Beats(clip) => clip.sample(position),
        }
    }
}

/// How far before a warped clip's start its voice is restarted (0.5 s at
/// 48 kHz): well above the priming time measured for 16 voices.
const WARP_CUE_FRAMES: u64 = 24_000;

/// Clips sorted by start, with a running maximum of their ends so the render
/// thread skips finished clips in amortised constant time. Overlapping clips
/// are summed, as separate clip nodes were.
#[derive(Debug)]
pub struct ClipLane {
    clips: Box<[LaneClipSource]>,
    /// Per-clip overlap-fade gains, in the same sorted order as `clips`.
    gains: Box<[CrossfadeGain]>,
    /// `max_end[i]` = latest end among `clips[..=i]`.
    max_end: Box<[u64]>,
    /// First clip that may still sound at the last rendered position.
    cursor: usize,
    last_position: u64,
    /// Each voice refreshes its read-ahead budget once per render block.
    block: u64,
    /// Block in which upcoming warped clips were last cued.
    cued_block: u64,
    /// Arrangement loop to smooth at its wrap, if one is active.
    seam: Option<LoopSeam>,
}

/// The last `frames` frames before a loop's `end` crossfade into the audio
/// just before its `start`, so the wrap continues from where the fade
/// arrived instead of cutting mid-sound (maturity 2).
#[derive(Debug, Clone, Copy, PartialEq)]
struct LoopSeam {
    start: u64,
    end: u64,
    frames: u64,
}

/// The gain shape two overlapping clips share. `in_*` fades the later clip
/// up; `out_*` fades the earlier clip down. Both run over the same window.
#[derive(Debug, Clone, Copy)]
struct CrossfadeGain {
    in_start: u64,
    in_len: u64,
    out_start: u64,
    out_len: u64,
    curve: daw_core::CrossfadeCurve,
}

impl CrossfadeGain {
    const UNITY: Self = Self {
        in_start: 0,
        in_len: 0,
        out_start: 0,
        out_len: 0,
        curve: daw_core::CrossfadeCurve::EqualPower,
    };

    #[inline]
    fn gain(&self, position: u64) -> f32 {
        let incoming = fade_shape(position, self.in_start, self.in_len, self.curve, false);
        let outgoing = fade_shape(position, self.out_start, self.out_len, self.curve, true);
        incoming * outgoing
    }
}

/// One side of a crossfade. `remaining` selects the outgoing (1 -> 0) shape;
/// otherwise the incoming clip rises from 0 to 1. An empty window is unity.
#[inline]
pub(crate) fn fade_shape(
    position: u64,
    start: u64,
    len: u64,
    curve: daw_core::CrossfadeCurve,
    remaining: bool,
) -> f32 {
    if len == 0 {
        return 1.0;
    }
    let x = (position.saturating_sub(start) as f32 / len as f32).clamp(0.0, 1.0);
    let x = if remaining { 1.0 - x } else { x };
    match curve {
        // sin/cos pair: equal power for uncorrelated material, +3 dB when the
        // two clips carry correlated material at the midpoint.
        daw_core::CrossfadeCurve::EqualPower => (x * std::f32::consts::FRAC_PI_2).sin(),
        daw_core::CrossfadeCurve::Linear => x,
    }
}

impl ClipLane {
    fn warp_worker_failed(&self) -> bool {
        self.clips.iter().any(LaneClipSource::warp_worker_failed)
    }

    fn warps(&mut self) -> impl Iterator<Item = &mut WarpedLaneClip> {
        self.clips.iter_mut().filter_map(|clip| match clip {
            LaneClipSource::Warped(voice) => Some(&mut **voice),
            _ => None,
        })
    }

    fn prepare_warp_jump(&mut self, (loop_start, loop_end): (u64, u64)) {
        for clip in self.clips.iter_mut() {
            if let LaneClipSource::Warped(voice) = clip {
                let start = voice.placement.start_frame;
                if (start..voice.placement.end_frame).contains(&loop_start) {
                    voice.prepare_jump_to(loop_start - start);
                } else if (loop_start..loop_end).contains(&start) {
                    // A clip that starts inside the loop is entered at its start
                    // on every lap; prepare that entry.
                    voice.prepare_jump_to(0);
                }
            }
        }
    }

    fn new(mut clips: Vec<LaneClipSource>) -> Self {
        clips.sort_by_key(|clip| clip.placement().start_frame);
        let gains = Self::crossfade_gains(&clips);
        let mut latest = 0;
        let max_end = clips
            .iter()
            .map(|clip| {
                latest = latest.max(clip.placement().end_frame);
                latest
            })
            .collect();
        Self {
            clips: clips.into(),
            gains: gains.into(),
            max_end,
            cursor: 0,
            last_position: 0,
            block: 0,
            cued_block: u64::MAX,
            seam: None,
        }
    }

    /// Pair each clip with the latest-starting earlier clip it overlaps. The
    /// fade window ends at the overlap's end so a shorter fade joins later.
    fn crossfade_gains(clips: &[LaneClipSource]) -> Vec<CrossfadeGain> {
        let placements: Vec<_> = clips.iter().map(LaneClipSource::placement).collect();
        let mut gains = vec![CrossfadeGain::UNITY; placements.len()];
        for index in 1..placements.len() {
            let current = placements[index];
            let mut previous: Option<usize> = None;
            for earlier in 0..index {
                let candidate = placements[earlier];
                if candidate.start_frame < current.start_frame
                    && candidate.end_frame > current.start_frame
                    && previous
                        .is_none_or(|best| candidate.start_frame >= placements[best].start_frame)
                {
                    previous = Some(earlier);
                }
            }
            let Some(earlier) = previous else { continue };
            let overlap_end = placements[earlier].end_frame.min(current.end_frame);
            let overlap = overlap_end.saturating_sub(current.start_frame);
            if overlap == 0 {
                continue;
            }
            let len = match current.crossfade_frames {
                0 => continue,
                u64::MAX => overlap,
                frames => frames.min(overlap),
            };
            if len == 0 {
                continue;
            }
            let start = overlap_end - len;
            gains[index].in_start = start;
            gains[index].in_len = len;
            gains[index].curve = current.crossfade_curve;
            gains[earlier].out_start = start;
            gains[earlier].out_len = len;
            gains[earlier].curve = current.crossfade_curve;
        }
        gains
    }

    pub fn len(&self) -> usize {
        self.clips.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    fn sample(&mut self, position: u64) -> StereoFrame {
        let wrapped = self.seam.is_some_and(|seam| {
            position == seam.start && self.last_position == seam.end.saturating_sub(1)
        });
        let out = self.sample_tracked(position, wrapped);
        let Some(seam) = self.seam else {
            return out;
        };
        if position >= seam.end || position.saturating_add(seam.frames) < seam.end {
            return out;
        }
        // `ahead` runs from `frames` down to 1 across the fade.
        let ahead = seam.end - position;
        let partner = seam
            .start
            .checked_sub(ahead)
            .map_or(StereoFrame::ZERO, |before| self.sample_at(before));
        let x = (seam.frames + 1 - ahead) as f32 / (seam.frames + 1) as f32;
        StereoFrame {
            left: out.left * (1.0 - x) + partner.left * x,
            right: out.right * (1.0 - x) + partner.right * x,
        }
    }

    /// Lane output at `position` without moving the cursor (for the seam's
    /// look-back). Walks back from the last clip starting at or before it.
    fn sample_at(&mut self, position: u64) -> StereoFrame {
        let mut out = StereoFrame::ZERO;
        let started = self
            .clips
            .partition_point(|clip| clip.placement().start_frame <= position);
        for index in (0..started).rev() {
            if self.max_end[index] <= position {
                break;
            }
            if position < self.clips[index].placement().end_frame {
                let sample = self.clips[index].seam_sample(position);
                out.add(sample.scaled(self.gains[index].gain(position)));
            }
        }
        out
    }

    /// Restarts warped clips that begin soon, so a clip that was played before a
    /// rewind has audio ready at its first frame. Realtime safe: atomics only.
    fn cue_upcoming_warps(&mut self, position: u64) {
        for clip in &mut self.clips[self.cursor..] {
            let start = clip.placement().start_frame;
            if start > position.saturating_add(WARP_CUE_FRAMES) {
                break;
            }
            if start > position
                && let LaneClipSource::Warped(voice) = clip
            {
                voice.cue_start();
            }
        }
    }

    fn sample_tracked(&mut self, position: u64, wrapped: bool) -> StereoFrame {
        if position < self.last_position {
            self.cursor = 0; // Seek or loop back: rescan once.
        }
        self.last_position = position;
        while self.cursor < self.clips.len() && self.max_end[self.cursor] <= position {
            self.cursor += 1;
        }
        if self.cued_block != self.block {
            self.cued_block = self.block;
            self.cue_upcoming_warps(position);
        }
        let mut out = StereoFrame::ZERO;
        for index in self.cursor..self.clips.len() {
            let placement = self.clips[index].placement();
            if placement.start_frame > position {
                break;
            }
            if position < placement.end_frame {
                let sample = self.clips[index].sample(position, self.block, wrapped);
                out.add(sample.scaled(self.gains[index].gain(position)));
            }
        }
        out
    }
}

/// One frame of a clip's source at timeline offset `relative`. Plain clips
/// index the buffer directly. Reversed or repitched clips read the visible
/// source region (`timeline_len * rate` frames from `source_offset`, cut at
/// the source end) backwards and/or at a fractional rate with 4-point
/// Hermite interpolation. No allocation; index maths only.
#[inline]
fn read_clip_frame(
    frames: &[StereoFrame],
    source_offset: u64,
    relative: u64,
    timeline_len: u64,
    play: ClipPlayback,
) -> StereoFrame {
    if play.is_plain() {
        return relative
            .checked_add(source_offset)
            .and_then(|offset| usize::try_from(offset).ok())
            .and_then(|offset| frames.get(offset))
            .copied()
            .unwrap_or(StereoFrame::ZERO);
    }
    let Some(position) = clip_source_position(
        frames.len() as u64,
        source_offset,
        relative,
        timeline_len,
        play,
    ) else {
        return StereoFrame::ZERO;
    };
    if play.rate == 1.0 {
        return frames
            .get(position as usize)
            .copied()
            .unwrap_or(StereoFrame::ZERO);
    }
    crate::drum_rack::read_interpolated(frames, position)
}

#[inline]
pub(crate) fn clip_source_position(
    source_frames: u64,
    source_offset: u64,
    relative: u64,
    timeline_len: u64,
    play: ClipPlayback,
) -> Option<f64> {
    let available = source_frames.saturating_sub(source_offset) as f64;
    let region = (timeline_len as f64 * play.rate).min(available);
    let travelled = relative as f64 * play.rate;
    let within = if play.reversed {
        region - 1.0 - travelled
    } else {
        travelled
    };
    (within >= 0.0 && travelled < region).then_some(source_offset as f64 + within)
}

#[allow(clippy::too_many_arguments)]
fn trimmed_sample(
    frames: &[StereoFrame],
    position: u64,
    start_frame: u64,
    end_frame: u64,
    source_offset_frames: u64,
    gain: f32,
    fade_in_frames: u64,
    fade_out_frames: u64,
    play: ClipPlayback,
) -> StereoFrame {
    if position >= end_frame {
        return StereoFrame::ZERO;
    }
    let Some(relative) = position.checked_sub(start_frame) else {
        return StereoFrame::ZERO;
    };
    let length = end_frame.saturating_sub(start_frame);
    let factor = envelope_gain(gain, relative, length, fade_in_frames, fade_out_frames);
    read_clip_frame(frames, source_offset_frames, relative, length, play).scaled(factor)
}

#[derive(Debug, Clone, Copy)]
pub struct MidiVoice(Voice);

/// All operations are scalar and realtime-safe. A linear envelope decays
/// before each clip boundary, avoiding abrupt jumps when editing vocals.
pub(crate) fn envelope_gain(
    gain: f32,
    cursor: u64,
    duration: u64,
    fade_in_frames: u64,
    fade_out_frames: u64,
) -> f32 {
    let gain = if gain.is_finite() {
        gain.clamp(0.0, 4.0)
    } else {
        0.0
    };
    let entry = if fade_in_frames == 0 {
        1.0
    } else {
        (cursor as f32 / fade_in_frames as f32).clamp(0.0, 1.0)
    };
    let exit = if fade_out_frames == 0 {
        1.0
    } else {
        (duration.saturating_sub(cursor) as f32 / fade_out_frames as f32).clamp(0.0, 1.0)
    };
    gain * entry.min(exit)
}

pub(crate) fn metronome_click(
    position: u64,
    sample_rate: u32,
    frames_per_beat: f64,
    beats_per_bar: u8,
) -> StereoFrame {
    if !frames_per_beat.is_finite() || frames_per_beat < 1.0 {
        return StereoFrame::ZERO;
    }
    let beat = (position as f64 / frames_per_beat).floor() as u64;
    let beat_start = (beat as f64 * frames_per_beat).round() as u64;
    metronome_sample(
        position.saturating_sub(beat_start),
        sample_rate,
        beat.is_multiple_of(u64::from(beats_per_bar.max(1))),
    )
}

fn metronome_sample(local: u64, sample_rate: u32, accent: bool) -> StereoFrame {
    let duration = (sample_rate as f64 * 0.035) as u64;
    if local >= duration {
        return StereoFrame::ZERO;
    }
    let freq = if accent { 1600.0_f32 } else { 1050.0_f32 };
    let decay = (-8.0 * local as f32 / duration.max(1) as f32).exp();
    let click = (std::f32::consts::TAU * freq * local as f32 / sample_rate as f32).sin()
        * decay
        * if accent { 0.18 } else { 0.11 };
    StereoFrame {
        left: click,
        right: click,
    }
}

impl Source {
    fn offline_lane_clips(&self) -> impl Iterator<Item = &OfflineLaneClip> {
        match self {
            Self::ClipLane(lane) => Some(lane.clips.iter()),
            _ => None,
        }
        .into_iter()
        .flatten()
        .filter_map(|clip| match clip {
            LaneClipSource::Offline(clip) => Some(clip.as_ref()),
            _ => None,
        })
    }

    pub(crate) fn has_blocking_media(&self) -> bool {
        self.offline_lane_clips().next().is_some()
    }

    /// One node's worth of Arrangement clips (see [`ClipLane`]).
    pub fn clip_lane(clips: Vec<LaneClip>) -> Self {
        Self::prepared_clip_lane(clips.into_iter().map(LaneClipSource::Resident).collect())
    }

    /// One track's prepared Arrangement clips in in-track order.
    pub fn prepared_clip_lane(clips: Vec<LaneClipSource>) -> Self {
        Self::ClipLane(ClipLane::new(clips))
    }

    fn begin_block(&mut self) {
        if let Self::ClipLane(lane) = self {
            lane.block = lane.block.wrapping_add(1);
        }
    }

    pub fn midi_sine() -> Self {
        Self::MidiSine {
            voices: Box::new([MidiVoice(Voice::SILENT); MAX_VOICES]),
            next_voice: 0,
            bend: 1.0,
            bend_range: 2.0,
            rpn: (127, 127),
        }
    }

    pub(crate) fn sample(&mut self, position: u64, sample_rate: u32) -> StereoFrame {
        match self {
            Self::Silence | Self::RackMidi(_) => StereoFrame::ZERO,
            Self::LiveInput { monitor, cursor } => monitor.take_clocked(cursor),
            #[cfg(feature = "native-pipewire")]
            Self::PipeWireInput {
                capture,
                channels,
                cursor,
                fallback,
                fallback_cursor,
            } => {
                if capture.active() {
                    channels.map_or(StereoFrame::ZERO, |channels| {
                        crate::driver_pipewire::PipeWireCapture::select_channels(
                            capture.monitor().take(cursor),
                            channels,
                        )
                    })
                } else {
                    fallback.take_clocked(fallback_cursor)
                }
            }
            Self::Metronome {
                bpm,
                beats_per_bar,
                beat_denominator,
            } => {
                // BPM is measured in quarter notes; the time signature's
                // denominator sets the spacing of the audible subdivisions.
                // E.g. 6/8 at 120 BPM clicks every eighth (0.25 seconds),
                // with the first of six notes accented.
                let frames_per_beat = sample_rate as f64 * 60.0 / *bpm
                    * (4.0 / f64::from((*beat_denominator).max(1)));
                metronome_click(position, sample_rate, frames_per_beat, *beats_per_bar)
            }
            Self::TimelineMetronome { timeline, click } => {
                if !(click.0..click.1).contains(&position) {
                    *click = timeline.click_at(position);
                }
                metronome_sample(position.saturating_sub(click.0), sample_rate, click.2)
            }
            Self::Tone {
                frequency_hz,
                phase,
            } => {
                let amplitude = phase.sin() * 0.15;
                *phase += TAU * *frequency_hz / sample_rate as f32;
                if *phase >= TAU {
                    *phase -= TAU;
                }
                StereoFrame {
                    left: amplitude,
                    right: amplitude,
                }
            }
            Self::Samples {
                frames,
                start_frame,
            } => {
                match position
                    .checked_sub(*start_frame)
                    .and_then(|offset| frames.get(offset as usize))
                {
                    Some(sample) => *sample,
                    None => StereoFrame::ZERO,
                }
            }
            Self::TrimmedSamples {
                frames,
                start_frame,
                end_frame,
                source_offset_frames,
                gain,
                fade_in_frames,
                fade_out_frames,
                play,
            } => trimmed_sample(
                frames,
                position,
                *start_frame,
                *end_frame,
                *source_offset_frames,
                *gain,
                *fade_in_frames,
                *fade_out_frames,
                *play,
            ),
            Self::ClipLane(lane) => lane.sample(position),
            Self::LoopedSamples {
                frames,
                start_frame,
                loop_frames,
                source_offset_frames,
                gain,
                fade_in_frames,
                fade_out_frames,
                play,
            } => match position.checked_sub(*start_frame) {
                Some(offset) if *loop_frames > 0 => {
                    let local = offset % *loop_frames;
                    let playable = ((frames.len() as u64).saturating_sub(*source_offset_frames)
                        as f64
                        / play.rate)
                        .ceil() as u64;
                    let factor = envelope_gain(
                        *gain,
                        local,
                        (*loop_frames).min(playable),
                        *fade_in_frames,
                        *fade_out_frames,
                    );
                    read_clip_frame(frames, *source_offset_frames, local, *loop_frames, *play)
                        .scaled(factor)
                }
                _ => StereoFrame::ZERO,
            },
            Self::MidiSine { voices, bend, .. } => {
                let mut amplitude = 0.0;
                for voice in voices.iter_mut() {
                    if voice.0.active {
                        amplitude += voice.0.phase.sin() * voice.0.velocity * 0.06;
                        voice.0.phase += voice.0.phase_step * *bend;
                        if voice.0.phase >= TAU {
                            voice.0.phase -= TAU;
                        }
                    }
                }
                StereoFrame {
                    left: amplitude,
                    right: amplitude,
                }
            }
            Self::SoundFont { instrument } => {
                // One sample at a time; rustysynth internally buffers into its
                // configured block size, so this does not allocate per frame.
                let mut left = [0.0_f32; 1];
                let mut right = [0.0_f32; 1];
                instrument.render(&mut left, &mut right);
                StereoFrame {
                    left: left[0],
                    right: right[0],
                }
            }
        }
    }

    pub(crate) fn note_on(&mut self, note: u8, velocity: u8, sample_rate: u32) {
        if note > 127 || velocity == 0 {
            if velocity == 0 {
                self.note_off(note);
            }
            return;
        }
        if let Self::MidiSine {
            voices, next_voice, ..
        } = self
        {
            let slot = voices
                .iter()
                .position(|voice| !voice.0.active)
                .unwrap_or(*next_voice);
            voices[slot] = MidiVoice(Voice {
                note,
                phase: 0.0,
                phase_step: TAU * 440.0 * 2.0_f32.powf((note as f32 - 69.0) / 12.0)
                    / sample_rate as f32,
                velocity: velocity as f32 / 127.0,
                active: true,
            });
            *next_voice = (slot + 1) % MAX_VOICES;
        }
        if let Self::SoundFont { instrument } = self {
            instrument.note_on(note, velocity);
        }
    }

    pub(crate) fn note_off(&mut self, note: u8) {
        if let Self::MidiSine { voices, .. } = self {
            for voice in voices.iter_mut() {
                if voice.0.note == note {
                    voice.0.active = false;
                }
            }
        }
        if let Self::SoundFont { instrument } = self {
            instrument.note_off(note);
        }
    }

    pub(crate) fn all_notes_off(&mut self) {
        if let Self::RackMidi(source) = self {
            source.clear();
        }
        if let Self::MidiSine { voices, .. } = self {
            for voice in voices.iter_mut() {
                voice.0.active = false;
            }
        }
        if let Self::SoundFont { instrument } = self {
            instrument.all_notes_off();
        }
    }

    /// Transport Stop/Seek: restart an instrument's per-performance
    /// sequencing state (round robin, seeded RNG) after its notes are off.
    pub(crate) fn reset_performance(&mut self) {
        if let Self::SoundFont { instrument } = self {
            instrument.reset_performance();
        }
    }

    /// Channel-aware MIDI entry point. The existing single-part SoundFont
    /// source deliberately ignores the channel via `Instrument`'s default
    /// implementation, while sf-16 uses it to route each message to a part.
    pub(crate) fn midi_message(
        &mut self,
        channel: u8,
        command: u8,
        data1: u8,
        data2: u8,
        sample_rate: u32,
    ) {
        if let Self::SoundFont { instrument } = self {
            instrument.midi_message(channel, command, data1, data2);
            return;
        }
        match command & 0xF0 {
            0x80 => self.note_off(data1),
            0x90 if data2 == 0 => self.note_off(data1),
            0x90 => self.note_on(data1, data2, sample_rate),
            0xB0 if data1 == 120 || data1 == 123 => self.all_notes_off(),
            0xB0 => {
                if let Self::MidiSine {
                    rpn, bend_range, ..
                } = self
                {
                    match data1 {
                        101 => rpn.0 = data2,
                        100 => rpn.1 = data2,
                        6 if *rpn == (0, 0) => *bend_range = f32::from(data2.min(48)),
                        _ => {}
                    }
                }
            }
            0xE0 => {
                if let Self::MidiSine {
                    bend, bend_range, ..
                } = self
                {
                    let value = u16::from(data1 & 0x7F) | (u16::from(data2 & 0x7F) << 7);
                    let semitones = (f32::from(value) - 8192.0) / 8192.0 * *bend_range;
                    *bend = 2.0_f32.powf(semitones / 12.0);
                }
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    AudioTrack,
    MidiTrack,
    Return,
    Master,
}

/// Deliver one MIDI message to a node's instrument and its live plug-ins.
pub(crate) fn deliver_live_midi(
    source: &mut Source,
    effects: &mut EffectRack,
    channel: u8,
    message: LiveMidiMessage,
    sample_rate: u32,
) {
    if let Source::RackMidi(source) = source {
        source.push(MidiRackMessage::Midi(channel, message));
        return;
    }
    match message {
        LiveMidiMessage::NoteOn(note, velocity) => {
            source.midi_message(channel, 0x90, note, velocity, sample_rate);
        }
        LiveMidiMessage::NoteOff(note) => source.midi_message(channel, 0x80, note, 0, sample_rate),
        LiveMidiMessage::Sustain(value) => {
            source.midi_message(channel, 0xB0, 64, value, sample_rate)
        }
        LiveMidiMessage::PitchBend(value) => source.midi_message(
            channel,
            0xE0,
            (value & 0x7F) as u8,
            ((value >> 7) & 0x7F) as u8,
            sample_rate,
        ),
        LiveMidiMessage::ChannelPanic => source.midi_message(channel, 0xB0, 120, 0, sample_rate),
        LiveMidiMessage::Panic => source.all_notes_off(),
        LiveMidiMessage::ControlChange(controller, value) => {
            source.midi_message(channel, 0xB0, controller & 0x7F, value & 0x7F, sample_rate)
        }
        LiveMidiMessage::PolyPressure(key, value) => {
            source.midi_message(channel, 0xA0, key, value, sample_rate)
        }
        LiveMidiMessage::ChannelPressure(value) => {
            source.midi_message(channel, 0xD0, value & 0x7F, 0, sample_rate)
        }
    }
    effects.live_midi(channel, message);
}

/// Ordinary live input delivery: keep its provenance across rack levels so
/// only the addressed native SYN-1 leaf applies the MPE-disabled CC74 rule.
pub(super) fn deliver_live_input_midi(
    source: &mut Source,
    effects: &mut EffectRack,
    channel: u8,
    message: LiveMidiMessage,
    sample_rate: u32,
) {
    if let Source::RackMidi(source) = source {
        source.push(MidiRackMessage::LiveMidi(channel, message));
        return;
    }
    deliver_live_midi(source, effects, channel, message, sample_rate);
}

/// Controller messages that return an instrument to rest.
const REST_CONTROLLERS: [LiveMidiMessage; 4] = [
    LiveMidiMessage::PitchBend(8192),
    LiveMidiMessage::ControlChange(1, 0),
    LiveMidiMessage::ChannelPressure(0),
    LiveMidiMessage::Sustain(0),
];

/// Member-channel expression rest values. CC74 returns to its neutral 64
/// rather than channel 0's synth filter cutoff.
const MEMBER_REST_CONTROLLERS: [LiveMidiMessage; 5] = [
    LiveMidiMessage::PitchBend(8192),
    LiveMidiMessage::ControlChange(1, 0),
    LiveMidiMessage::ControlChange(74, 64),
    LiveMidiMessage::ChannelPressure(0),
    LiveMidiMessage::Sustain(0),
];

#[derive(Debug)]
pub struct NodeSpec {
    pub id: u32,
    pub kind: NodeKind,
    pub gain: f32,
    pub pan: f32,
    /// Mute/solo still gate a clip envelope driving this channel's fader.
    pub session_fader_audible: bool,
    session_gain: Option<crate::session::SessionFaderValue>,
    session_pan: Option<crate::session::SessionFaderValue>,
    /// External audition/input can leave MIDI or DSP history outside the
    /// recorded slot timeline. Kept until a freshly compiled graph plays.
    live_monitor_history: bool,
    pub latency_samples: usize,
    pub source: Source,
    pub effects: EffectRack,
    /// Fixed-capacity MIDI processors before this node's instrument.
    /// Prepared by the control thread for tracks with MIDI effects.
    pub midi_fx: Option<Box<MidiFxChain>>,
    /// Native SYN-1 keeps its legacy MPE-disabled CC74 behaviour: ordinary
    /// member-channel CC74 drives the master filter rather than member
    /// timbre. Other native and raw-MIDI plug-in destinations preserve the
    /// incoming channel.
    legacy_syn1_cc74: bool,
    /// Session playback: every slot clip of one track (see `session.rs`).
    pub session: Option<crate::session::SessionLane>,
    /// Structural identity of this node's sound source for state-preserving
    /// live swaps (see [`AudioGraph::adopt_state_from`]): when the previous
    /// graph had a node with the same id and key, the new graph takes over
    /// its source (voices, clip cursor) instead of starting fresh. It must
    /// change whenever the source would be built differently, and must not
    /// include live parameters, gain or pan. 0 derives a key from the source
    /// where the engine can (clip lanes, monitors, tones, the sine synth);
    /// [`STATE_KEY_NEVER`] never inherits.
    pub state_key: u64,
}

/// A [`NodeSpec::state_key`] that never matches: the node always starts fresh.
pub const STATE_KEY_NEVER: u64 = u64::MAX;
const NONE: usize = usize::MAX;

fn hash_key(f: impl FnOnce(&mut std::collections::hash_map::DefaultHasher)) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    f(&mut hasher);
    match hasher.finish() {
        0 | STATE_KEY_NEVER => 1,
        key => key,
    }
}

impl Source {
    fn is_live_input(&self) -> bool {
        match self {
            Self::LiveInput { .. } => true,
            #[cfg(feature = "native-pipewire")]
            Self::PipeWireInput { .. } => true,
            _ => false,
        }
    }

    /// Engine-derived structural key, or [`STATE_KEY_NEVER`] for sources
    /// only the compiler can identify (instruments).
    fn derived_state_key(&self) -> u64 {
        use std::hash::Hash;
        match self {
            Self::Silence => hash_key(|h| 0_u8.hash(h)),
            Self::LiveInput { monitor, .. } => hash_key(|h| {
                1_u8.hash(h);
                (std::sync::Arc::as_ptr(monitor) as usize).hash(h);
            }),
            #[cfg(feature = "native-pipewire")]
            Self::PipeWireInput {
                capture,
                channels,
                fallback,
                ..
            } => hash_key(|h| {
                (
                    "pipewire-input",
                    std::sync::Arc::as_ptr(capture) as usize,
                    channels.map(|choice| choice as u8),
                    std::sync::Arc::as_ptr(fallback) as usize,
                )
                    .hash(h);
            }),
            Self::Metronome {
                bpm,
                beats_per_bar,
                beat_denominator,
            } => hash_key(|h| {
                2_u8.hash(h);
                bpm.to_bits().hash(h);
                beats_per_bar.hash(h);
                beat_denominator.hash(h);
            }),
            Self::TimelineMetronome { .. } => STATE_KEY_NEVER,
            Self::Tone { frequency_hz, .. } => hash_key(|h| {
                3_u8.hash(h);
                frequency_hz.to_bits().hash(h);
            }),
            Self::ClipLane(lane) => hash_key(|h| {
                4_u8.hash(h);
                for clip in lane.clips.iter() {
                    match clip {
                        LaneClipSource::Resident(clip) => {
                            0_u8.hash(h);
                            (clip.frames.as_ptr() as usize).hash(h);
                            clip.frames.len().hash(h);
                        }
                        LaneClipSource::Streamed(clip) => {
                            1_u8.hash(h);
                            clip.asset_id.hash(h);
                            clip.loop_start.hash(h);
                        }
                        LaneClipSource::Offline(clip) => {
                            2_u8.hash(h);
                            clip.asset_id.hash(h);
                        }
                        LaneClipSource::Warped(clip) => {
                            3_u8.hash(h);
                            clip.source_id.hash(h);
                            let params = clip.params();
                            params.speed.to_bits().hash(h);
                            params.semitones.to_bits().hash(h);
                            params.accurate_pitch.hash(h);
                            params.seed.hash(h);
                            params.tonality_hz.to_bits().hash(h);
                            clip.mode().hash(h);
                            if let Some(points) = clip.map_points() {
                                for anchor in clip.authored_anchors() {
                                    anchor.output_frame.hash(h);
                                }
                                points.len().hash(h);
                                for point in points {
                                    point.output_frame.hash(h);
                                    point.source_frame.hash(h);
                                }
                            } else {
                                0_usize.hash(h);
                            }
                        }
                        LaneClipSource::Beats(clip) => {
                            4_u8.hash(h);
                            clip.source_id.hash(h);
                            clip.slices().len().hash(h);
                            for slice in clip.slices() {
                                slice.source_start.hash(h);
                                slice.source_len.hash(h);
                                slice.output_start.hash(h);
                                slice.output_len.hash(h);
                            }
                        }
                    }
                    let clip = clip.placement();
                    clip.start_frame.hash(h);
                    clip.end_frame.hash(h);
                    clip.source_offset_frames.hash(h);
                    clip.gain.to_bits().hash(h);
                    clip.fade_in_frames.hash(h);
                    clip.fade_out_frames.hash(h);
                    clip.play.reversed.hash(h);
                    clip.play.rate.to_bits().hash(h);
                }
            }),
            Self::MidiSine { bend_range, .. } => hash_key(|h| {
                5_u8.hash(h);
                bend_range.to_bits().hash(h);
            }),
            Self::Samples { .. }
            | Self::TrimmedSamples { .. }
            | Self::LoopedSamples { .. }
            | Self::RackMidi(_)
            | Self::SoundFont { .. } => STATE_KEY_NEVER,
        }
    }
}

impl NodeSpec {
    pub fn audio(id: u32, source: Source) -> Self {
        Self {
            id,
            kind: NodeKind::AudioTrack,
            gain: 1.0,
            pan: 0.0,
            session_fader_audible: true,
            session_gain: None,
            session_pan: None,
            live_monitor_history: false,
            latency_samples: 0,
            source,
            effects: EffectRack::default(),
            midi_fx: None,
            legacy_syn1_cc74: false,
            session: None,
            state_key: 0,
        }
    }

    /// Restrict the legacy MPE-disabled CC74 channel-0 compatibility rule
    /// to native SYN-1 destinations.
    pub fn set_legacy_syn1_cc74(&mut self, enabled: bool) {
        self.legacy_syn1_cc74 = enabled;
    }

    fn fader_at(&self, frame: u64, gain: f32, pan: f32) -> (f32, f32) {
        let gain = self.session_gain.map_or(gain, |envelope| {
            if self.session_fader_audible {
                envelope.at(frame)
            } else {
                0.0
            }
        });
        let pan = self.session_pan.map_or(pan, |envelope| envelope.at(frame));
        (gain, pan)
    }

    #[inline]
    fn observe_live_monitor(
        &mut self,
        input: StereoFrame,
        pre_fx: StereoFrame,
        post_fx: StereoFrame,
        has_pre_fx_tap: bool,
    ) {
        if self.live_monitor_history {
            return;
        }
        self.live_monitor_history = if matches!(self.source, Source::LiveInput { .. }) {
            input != StereoFrame::ZERO
        } else if self.kind == NodeKind::MidiTrack && self.session.is_none() {
            // A routed CC may also operate a mapped mixer control. Observe
            // actual monitor-channel sound so its silent Track route alone
            // does not invalidate the recorded Remote move.
            // An armed track can hear a Pre FX tap before an insert produces
            // any output on the monitor's own channel.
            post_fx != StereoFrame::ZERO || has_pre_fx_tap && pre_fx != StereoFrame::ZERO
        } else {
            false
        };
    }

    pub(crate) fn live_midi(&mut self, channel: u8, message: LiveMidiMessage, sample_rate: u32) {
        self.live_midi_at(0, channel, message, sample_rate);
    }

    pub(crate) fn live_midi_at(
        &mut self,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        sample_rate: u32,
    ) {
        self.live_midi_with_scale_at(frame, channel, message, sample_rate, None);
    }

    pub(crate) fn live_midi_with_scale_at(
        &mut self,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        sample_rate: u32,
        scale: Option<daw_core::ScaleDefinition>,
    ) {
        self.deliver_live_midi_with_scale_at(frame, channel, message, sample_rate, scale);
    }

    /// Ordinary live input path: preserves native SYN-1's historical
    /// MPE-disabled CC74-to-channel-0 compatibility without changing saved
    /// clip/expression/export semantics.
    pub(crate) fn live_input_midi_with_scale_at(
        &mut self,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        sample_rate: u32,
        scale: Option<daw_core::ScaleDefinition>,
    ) {
        let channel = if self.legacy_syn1_cc74
            && channel > 0
            && matches!(message, LiveMidiMessage::ControlChange(74, _))
        {
            0
        } else {
            channel
        };
        self.deliver_live_input_with_scale_at(frame, channel, message, sample_rate, scale);
    }

    fn deliver_live_input_with_scale_at(
        &mut self,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        sample_rate: u32,
        scale: Option<daw_core::ScaleDefinition>,
    ) {
        let Some(chain) = &mut self.midi_fx else {
            deliver_live_input_midi(
                &mut self.source,
                &mut self.effects,
                channel,
                message,
                sample_rate,
            );
            return;
        };
        let mut output = MidiFxEventBuffer::default();
        chain.input_with_scale(frame, channel, message, scale, &mut output);
        for event in output.as_slice() {
            if let Some(message) = event.message {
                deliver_live_input_midi(
                    &mut self.source,
                    &mut self.effects,
                    event.channel,
                    message,
                    sample_rate,
                );
            }
        }
    }

    fn deliver_live_midi_with_scale_at(
        &mut self,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        sample_rate: u32,
        scale: Option<daw_core::ScaleDefinition>,
    ) {
        let Some(chain) = &mut self.midi_fx else {
            deliver_live_midi(
                &mut self.source,
                &mut self.effects,
                channel,
                message,
                sample_rate,
            );
            return;
        };
        let mut output = MidiFxEventBuffer::default();
        chain.input_with_scale(frame, channel, message, scale, &mut output);
        for event in output.as_slice() {
            if let Some(message) = event.message {
                deliver_live_midi(
                    &mut self.source,
                    &mut self.effects,
                    event.channel,
                    message,
                    sample_rate,
                );
            }
        }
    }

    fn process_midi_frame(&mut self, frame: u64, sample_rate: u32) {
        let Some(chain) = &mut self.midi_fx else {
            return;
        };
        let mut output = MidiFxEventBuffer::default();
        chain.process_frame(frame, &mut output);
        for event in output.as_slice() {
            if let Some(message) = event.message {
                deliver_live_midi(
                    &mut self.source,
                    &mut self.effects,
                    event.channel,
                    message,
                    sample_rate,
                );
            }
        }
    }

    /// Send the pitch-bend range as RPN 0 to this node's instrument and live
    /// plug-ins. Runs on the control thread before the graph is handed over.
    pub fn apply_pitch_bend_range(&mut self, semitones: u8) {
        self.apply_pitch_bend_range_on_channel(0, semitones);
    }

    pub fn apply_pitch_bend_range_on_channel(&mut self, channel: u8, semitones: u8) {
        if self.kind != NodeKind::MidiTrack || channel >= 16 {
            return;
        }
        for (controller, value) in daw_core::pitch_bend_range_rpn(semitones) {
            self.live_midi(
                channel,
                LiveMidiMessage::ControlChange(controller, value),
                48_000,
            );
        }
    }

    pub fn midi(id: u32) -> Self {
        Self {
            kind: NodeKind::MidiTrack,
            ..Self::audio(id, Source::midi_sine())
        }
    }
    pub fn returns(id: u32) -> Self {
        Self {
            kind: NodeKind::Return,
            ..Self::audio(id, Source::Silence)
        }
    }
    pub fn master(id: u32) -> Self {
        Self {
            kind: NodeKind::Master,
            ..Self::audio(id, Source::Silence)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteTap {
    DrumPad(u8),
    PreFx,
    PostFx,
    PostMixer,
}

#[derive(Debug, Clone, Copy)]
pub struct Route {
    pub from: u32,
    pub to: u32,
    pub gain: f32,
    /// Post-effects, pre-fader signal instead of post-mixer output.
    pub pre_fader: bool,
}

/// Route-gain changes (`set_route_gain`) glide by at most this many dB per
/// sample, so a send knob never clicks: 0 dB to -60 dB takes 600 samples.
pub const ROUTE_RAMP_DB_PER_SAMPLE: f32 = 0.1;
/// Below this linear gain (-80 dB) a ramping route jumps straight to its
/// target, so a ramp to or from silence ends instead of creeping forever.
const ROUTE_RAMP_FLOOR: f32 = 1.0e-4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphError {
    InvalidSampleRate,
    TooManyNodes,
    DuplicateId(u32),
    MissingMaster,
    MultipleMasters,
    InvalidRoute,
    RoutingCycle,
    ExcessiveLatency,
    NonFiniteParameter,
    /// An offline-only clip source in a Session lane.
    BlockingSessionMedia(u32),
    /// Sidechain to or from an unknown node, a self-key, or a bad slot.
    InvalidSidechain,
    InvalidRackMidiRoute,
    /// The project tempo/meter timeline could not be compiled.
    InvalidTimeline(daw_core::TimeError),
}

#[derive(Debug)]
struct DelayLine {
    buffer: Box<[StereoFrame]>,
    cursor: usize,
    valid_frames: usize,
    delay: usize,
    /// PCM retention for an existing native Flanger's structural swap.
    // Separate from the live worker's per-frame tap plan.
    native_history: usize,
    taps: Option<Box<[u32; MAX_BLOCK]>>,
}

impl DelayLine {
    fn new(samples: usize) -> Self {
        Self {
            buffer: vec![StereoFrame::ZERO; samples].into(),
            cursor: 0,
            valid_frames: 0,
            delay: samples,
            native_history: 0,
            taps: None,
        }
    }

    fn reserve_history(&mut self, capacity: usize) {
        self.buffer = vec![StereoFrame::ZERO; capacity.max(self.delay)].into();
        self.taps = Some(Box::new([self.delay as u32; MAX_BLOCK]));
    }

    /// Reserve only PCM (no dynamic delay taps) on the control thread. A
    /// nominally zero-delay sibling must still record its recent samples.
    fn reserve_native_history(&mut self, maximum: usize) {
        let capacity = self.delay.max(maximum).min(MAX_DELAY_SAMPLES);
        self.native_history = capacity;
        if self.buffer.len() < capacity {
            self.buffer = vec![StereoFrame::ZERO; capacity].into();
        }
    }

    fn plan(&mut self, at: usize, delay: Option<usize>, exceeded: &mut bool) {
        if let Some(taps) = &mut self.taps {
            let delay = delay.filter(|&delay| {
                *exceeded |= delay > self.buffer.len();
                delay <= self.buffer.len()
            });
            taps[at] = delay.map_or(u32::MAX, |delay| delay as u32);
            self.delay = delay.unwrap_or(0);
        }
    }

    fn process(&mut self, input: StereoFrame) -> StereoFrame {
        self.process_at(input, 0)
    }

    fn process_at(&mut self, input: StereoFrame, at: usize) -> StereoFrame {
        if self.buffer.is_empty() {
            return input;
        }
        let delay = self
            .taps
            .as_ref()
            .map_or(self.delay, |taps| taps[at] as usize);
        let output = if delay == 0 {
            input
        } else if self.valid_frames >= delay {
            let read = if self.cursor >= delay {
                self.cursor - delay
            } else {
                self.cursor + self.buffer.len() - delay
            };
            self.buffer[read]
        } else {
            StereoFrame::ZERO
        };
        self.valid_frames = (self.valid_frames + 1).min(self.buffer.len());
        self.buffer[self.cursor] = input;
        self.cursor += 1;
        if self.cursor == self.buffer.len() {
            self.cursor = 0;
        }
        output
    }

    fn delay_samples(&self) -> usize {
        self.delay
    }

    /// Keep the newest history needed for the destination's active delay.
    /// The retiring graph retains its own history for the crossfade.
    fn copy_state_from(&mut self, other: &Self) {
        self.copy_recent_from(other, self.delay.max(other.delay));
    }

    fn copy_recent_from(&mut self, other: &Self, needed: usize) {
        let (len, from_len) = (self.buffer.len(), other.buffer.len());
        if len == 0 {
            return;
        }
        let kept = other.valid_frames.min(needed).min(len);
        if kept != 0 {
            let start = (other.cursor + from_len - kept) % from_len;
            let first = kept.min(from_len - start);
            self.buffer[..first].copy_from_slice(&other.buffer[start..start + first]);
            self.buffer[first..kept].copy_from_slice(&other.buffer[..kept - first]);
        }
        self.cursor = kept % len;
        self.valid_frames = kept;
    }

    /// Hand off a compatible native-only history ring without copying its
    /// potentially large dormant reserve. The retiring graph reads at most
    /// LIVE_SWAP_FADE_FRAMES more samples at its *fixed* old tap, so its
    /// replacement buffer needs only that chronological read horizon.
    fn adopt_native_history_from(&mut self, old: &mut Self, reference: usize) {
        if self.native_history != 0
            && old.native_history != 0
            && self.taps.is_none()
            && old.taps.is_none()
            && old.buffer.len() >= self.native_history
            && self.buffer.len() >= old.delay
        {
            let active = old.valid_frames.min(old.delay);
            let missing = old.delay - active;
            let kept =
                active.min((crate::engine::LIVE_SWAP_FADE_FRAMES as usize).saturating_sub(missing));
            if kept != 0 {
                let from_len = old.buffer.len();
                let start = (old.cursor + from_len - active) % from_len;
                let first = kept.min(from_len - start);
                self.buffer[..first].copy_from_slice(&old.buffer[start..start + first]);
                self.buffer[first..kept].copy_from_slice(&old.buffer[..kept - first]);
            }
            // Until the retiring tap has read these samples, any later cells
            // are either newly written or unreachable within the fixed fade.
            self.cursor = active % self.buffer.len();
            self.valid_frames = active;
            std::mem::swap(&mut self.buffer, &mut old.buffer);
            std::mem::swap(&mut self.cursor, &mut old.cursor);
            std::mem::swap(&mut self.valid_frames, &mut old.valid_frames);
        } else {
            // A changed capacity/topology may not have a compatible ring to
            // hand over. Keep the actual target tap and a bounded one-Flanger
            // dormant horizon; do not copy the whole unused reserve. Dynamic
            // taps also keep their original nominal-delay copy guarantee.
            let active = if self.taps.is_some() || old.taps.is_some() {
                self.delay.max(old.delay)
            } else {
                self.delay
            };
            self.copy_recent_from(old, active.max(self.native_history.min(reference)));
        }
    }

    /// Transfer the retained PCM that a migrated phase timeline may still
    /// address. The fading graph keeps the ordinary fade history.
    fn inherit_timing_from(&mut self, old: &mut Self, native_reference: usize) {
        if self.native_history != 0 || old.native_history != 0 {
            // A surviving worker's live phase may already be later than the
            // prepared nominal tap. When a Flanger also changes mode and the
            // larger destination ring cannot be handed over, preserve one
            // bounded native reference beyond both active taps. Do not copy
            // the entire dormant reservation or change the timing plan.
            let needed = self.delay.max(old.delay).saturating_add(native_reference);
            self.copy_recent_from(old, needed);
        } else {
            self.copy_state_from(old);
        }
        // Keep a larger new reservation when the edit increases required delay.
        if self.taps.is_some() && old.taps.is_some() && self.buffer.len() <= old.buffer.len() {
            std::mem::swap(&mut self.buffer, &mut old.buffer);
            std::mem::swap(&mut self.cursor, &mut old.cursor);
            std::mem::swap(&mut self.valid_frames, &mut old.valid_frames);
        }
    }

    /// Constant-time reset: stale buffer values are ignored until re-primed.
    fn clear(&mut self) {
        self.cursor = 0;
        self.valid_frames = 0;
    }
}

#[derive(Debug)]
struct Edge {
    source: usize,
    destination: usize,
    /// Gain applied to the current sample; glides toward `target`.
    gain: f32,
    target: f32,
    ramp_step: f32,
    ramp_remaining: u32,
    curve: Option<AutomationSpan>,
    gated: bool,
    rack_selector: Option<device_rack::RackSelector>,
    session_send_audible: bool,
    session_send: Option<crate::session::SessionFaderValue>,
    tap: RouteTap,
    drum_output: usize,
    delay: DelayLine,
}

impl Edge {
    /// This sample's gain, then one ramp step toward the target. The same
    /// call in the frame and block paths keeps them bit-identical.
    #[inline]
    fn next_gain(&mut self) -> f32 {
        if let Some(span) = &mut self.curve {
            self.gain = span.next();
            return if self.gated { 0.0 } else { self.gain };
        }
        let gain = self.gain;
        if self.ramp_remaining != 0 {
            self.ramp_remaining -= 1;
            self.gain = if self.ramp_remaining == 0 {
                self.target
            } else {
                gain + self.ramp_step
            };
        } else if gain != self.target {
            let step = 10_f32.powf(ROUTE_RAMP_DB_PER_SAMPLE / 20.0);
            self.gain = if self.target > gain {
                let up = if gain < ROUTE_RAMP_FLOOR {
                    ROUTE_RAMP_FLOOR
                } else {
                    gain * step
                };
                up.min(self.target)
            } else {
                let down = gain / step;
                if down < ROUTE_RAMP_FLOOR || down < self.target {
                    self.target
                } else {
                    down
                }
            };
        }
        if self.gated { 0.0 } else { gain }
    }

    fn gain_at(&mut self, frame: u64) -> f32 {
        let manual = self.next_gain();
        self.session_send.map_or(manual, |envelope| {
            if self.session_send_audible {
                envelope.at(frame)
            } else {
                0.0
            }
        })
    }

    /// Selector branches keep advancing their PDC histories while unselected.
    /// Every branch responds to a split change at the aligned sum sample.
    fn select_aligned_rack_branch(&mut self, frame: StereoFrame) -> StereoFrame {
        if self
            .rack_selector
            .as_mut()
            .is_some_and(|selector| !selector.selected())
        {
            StereoFrame::ZERO
        } else {
            frame
        }
    }
}

pub struct AudioGraph {
    rack_macros: Vec<device_rack::CompiledMacro>,
    spatial_reservation: usize,
    has_blocking_media: bool,
    sample_rate: u32,
    plugin_transport: PluginTransportTimeline,
    media_underruns: Option<Arc<AtomicU64>>,
    nodes: Vec<NodeSpec>,
    midi_rack_blocks: Vec<MidiRackBlock>,
    midi_rack_block_indices: Vec<usize>,
    midi_rack_inputs: Vec<Option<MidiRackLink>>,
    midi_rack_leaves: Vec<Vec<usize>>,
    midi_rack_adoption: Vec<bool>,
    session_curve_nodes: Vec<usize>,
    session_mix_trace: Option<crate::session::SessionMixerTraceWriter>,
    session_curve_actions: Vec<crate::session::SessionEnvelopeAction>,
    edges: Vec<Edge>,
    outgoing: Vec<Vec<usize>>,
    /// Sidechain taps per source node: `(destination index, key slot,
    /// position in the destination's key_incoming)`. Separate from audio
    /// edges; the key never reaches the mix.
    key_outgoing: Vec<Vec<(usize, usize, usize)>>,
    /// Per node, parallel to `key_incoming`: the delay that aligns each key
    /// with the node's own input (sidechain latency compensation). Owned by
    /// the destination, like incoming edges.
    key_delays: Vec<Vec<DelayLine>>,
    /// Per node: delay on its own source when a slower key arrives later
    /// than its audio inputs, so key and signal meet aligned.
    source_delays: Vec<DelayLine>,
    /// Per-node key accumulators, cleared by the node that consumes them.
    keys: Vec<KeyInputs>,
    topological_order: Vec<usize>,
    scratch: Vec<StereoFrame>,
    /// Post-fader peak of each node since the last publish. Sized at build time.
    node_peaks: Vec<f32>,
    /// Sum of squared post-fader samples per node since the last publish,
    /// with the frame count, for an RMS meter without extra state on the UI.
    node_energy: Vec<f64>,
    node_frames: Vec<u32>,
    /// Latched per-node clip flags. Set at 0 dBFS and cleared only by
    /// [`AudioGraph::reset_clip_meters`], so a UI repaint cannot miss one.
    node_clip_latched: Vec<bool>,
    /// Block rendering pulls: each node reads its inputs from the outputs of
    /// earlier nodes, so nodes of one level never write shared memory.
    /// `MAX_BLOCK` post-fader output frames per node.
    node_out: Vec<StereoFrame>,
    /// `MAX_BLOCK` post-effects, pre-fader frames per node that keys others.
    key_out: Vec<StereoFrame>,
    pre_fx_out: Vec<StereoFrame>,
    pre_fx_out_index: Vec<usize>,
    /// Offline scan tap for one node. Always `None` in live playback.
    node_tap: Option<(usize, crate::mix_scan::node_spans::NodeSpans)>,
    /// Set once the tap has been read, so the next render starts a fresh call.
    node_tap_read: std::sync::atomic::AtomicBool,
    drum_outputs: Vec<StereoFrame>,
    drum_output_taps: Vec<Vec<(u8, usize)>>,
    /// Project-frame delay to each node's post-mixer output.
    output_latency: Vec<usize>,
    timings: Vec<pdc::NodeTiming>,
    live_nodes: Vec<usize>,
    timing_clock: usize,
    timing_active: bool,
    /// Export retains enough delay to keep dry routes present through a
    /// wet path's phase jump. This state is unused during interactive play.
    export_input_latency: Option<Vec<usize>>,
    master_latency_curve: [u64; MAX_BLOCK],
    excessive_live_latency: bool,
    /// Per-frame fader gain and pan for the next block of each node with a
    /// running ramp (`MAX_BLOCK` per node), so ramps render inside blocks.
    gain_curves: Vec<f32>,
    pan_curves: Vec<f32>,
    /// Per node: bit 0 = `gain_curves` holds this block's gain, bit 1 = pan.
    curve_flags: Vec<u8>,
    /// Some node's `curve_flags` is set.
    curves_set: bool,
    /// Block index into `key_out`, or `NO_KEY`.
    key_out_index: Vec<usize>,
    /// Incoming edge ids per node, in the order the frame path sums them.
    incoming: Vec<Vec<usize>>,
    /// Incoming `(source, slot)` keys per node, in frame-path order.
    key_incoming: Vec<Vec<(usize, usize)>>,
    /// Nodes grouped by dependency depth: a node only reads nodes of earlier
    /// levels, so the nodes of one level can render in parallel.
    levels: Vec<Vec<usize>>,
    master: usize,
    master_output_pair: usize,
    /// `(physical pair index, resolved bus index)`, prepared by the builder.
    hardware_outputs: Vec<(usize, usize)>,
    hardware_master_delay: DelayLine,
    hardware_output_delays: Vec<DelayLine>,
    /// Pre-effects master signal delayed by the master chain's intrinsic
    /// latency, aligned to the wet master output for monitoring-only
    /// Before/After comparison. Never exported.
    master_dry_delay: DelayLine,
    /// One block of aligned dry master frames written by the last render.
    master_dry_block: Vec<StereoFrame>,
    /// Set by `Controller::replace_graph_live`: adopt without stopping the
    /// transport, crossfading from the old graph. Carries the arrangement
    /// revision the UI uses to recognise the rebase point.
    pub(crate) live_swap: Option<u64>,
    /// When supplied, change the loop together with its prepared graph.
    pub(crate) live_arrangement_loop: Option<Option<(u64, u64)>>,
    /// Arrangement events this graph plays (see `sequencer.rs`).
    sequencer: Option<Box<crate::sequencer::ArrangementSequencer>>,
    /// Per node: index of the node with the same id in the graph this one
    /// replaces live, or `NONE` (set on the control thread).
    previous_index: Vec<usize>,
    /// Per node: whether that previous node's state key matched, so the
    /// source moves over at adoption.
    inherit_source: Vec<bool>,
    /// Per node, set at adoption: the source was taken over.
    inherited: Vec<bool>,
    /// While this graph fades out after a live swap: per node, the index in
    /// the new graph that took its source (its frames come from there).
    lend_to: Vec<usize>,
    /// Per node: the source frame of the last `render_frame`.
    src_frame: Vec<StereoFrame>,
}

impl AudioGraph {
    /// Prepare transport metadata for the worker blocks starting in this
    /// render span. Insert boundaries can differ after worker adoption.
    pub(crate) fn prepare_plugin_transport(
        &mut self,
        frame: u64,
        frames: usize,
        playing: bool,
        recording: bool,
        loop_range: Option<(u64, u64)>,
    ) {
        let timeline = &self.plugin_transport;
        for node in &mut self.nodes {
            node.effects.prepare_plugin_transport(frames, |offset| {
                let frame = if playing {
                    frame.saturating_add(offset as u64)
                } else {
                    frame
                };
                timeline.at(frame, playing, recording, loop_range)
            });
        }
    }

    pub(crate) fn limit_latency_span(&self, len: usize) -> usize {
        self.live_nodes.iter().fold(len, |len, &index| {
            self.nodes[index].effects.limit_latency_span(len)
        })
    }

    pub(crate) fn session_curve_boundary(&self) -> u64 {
        self.session_curve_nodes
            .iter()
            .filter_map(|&index| {
                self.nodes[index]
                    .session
                    .as_ref()
                    .map(crate::session::SessionLane::envelope_boundary)
            })
            .min()
            .unwrap_or(u64::MAX)
    }

    pub(crate) fn take_session_curve_actions(
        &mut self,
        frame: u64,
    ) -> Option<Vec<crate::session::SessionEnvelopeAction>> {
        if frame < self.session_curve_boundary() {
            return None;
        }
        let mut actions = std::mem::take(&mut self.session_curve_actions);
        for &index in &self.session_curve_nodes {
            let node = &mut self.nodes[index];
            if let Some(lane) = &mut node.session {
                lane.prepare_events(
                    frame,
                    self.sample_rate,
                    &mut node.source,
                    &mut node.effects,
                    &mut node.midi_fx,
                    true,
                );
                lane.restore_envelopes(frame, &mut actions);
            }
        }
        // All released targets restore before any active target takes over.
        // Track order settles simultaneous claims to a shared master target.
        for &index in &self.session_curve_nodes {
            if let Some(lane) = &mut self.nodes[index].session {
                lane.chase_envelopes(frame, &mut actions);
            }
        }
        Some(actions)
    }

    pub(crate) fn put_session_curve_actions(
        &mut self,
        mut actions: Vec<crate::session::SessionEnvelopeAction>,
    ) {
        actions.clear();
        self.session_curve_actions = actions;
    }

    pub(crate) fn set_session_fader(
        &mut self,
        id: u32,
        pan: bool,
        value: Option<crate::session::SessionFaderValue>,
    ) {
        if let Some(node) = self.nodes.iter_mut().find(|node| node.id == id) {
            if pan {
                node.session_pan = value;
            } else {
                node.session_gain = value;
            }
        }
    }

    pub(crate) fn set_session_fader_audible(&mut self, id: u32, audible: bool) {
        if let Some(node) = self.nodes.iter_mut().find(|node| node.id == id) {
            node.session_fader_audible = audible;
        }
    }

    pub(crate) fn set_session_send(
        &mut self,
        from: u32,
        to: u32,
        envelope: Option<crate::session::SessionFaderValue>,
    ) {
        self.edit_route(from, to, |edge| edge.session_send = envelope);
    }

    pub fn set_session_send_audible(&mut self, from: u32, to: u32, audible: bool) {
        self.edit_route(from, to, |edge| edge.session_send_audible = audible);
    }

    pub(crate) fn release_session_mixer(&mut self) {
        for node in &mut self.nodes {
            node.session_gain = None;
            node.session_pan = None;
        }
        for edge in &mut self.edges {
            edge.session_send = None;
        }
    }

    /// Keep a continuous mix clock through plug-in latency decreases. This
    /// preserves parallel dry audio in the interval the wet output skipped.
    pub(crate) fn keep_export_mix_clock(&mut self) {
        self.export_input_latency = Some(
            self.nodes
                .iter()
                .zip(&self.output_latency)
                .map(|(node, arrival)| arrival - node.latency_samples)
                .collect(),
        );
    }

    /// Give every live bridge enough padding for the device's callbacks.
    pub(crate) fn cover_callback(&mut self, largest: usize, granularity: usize) {
        for node in &mut self.nodes {
            match &mut node.source {
                Source::LiveInput { cursor, .. } => cursor.cover_callback(largest),
                #[cfg(feature = "native-pipewire")]
                Source::PipeWireInput {
                    fallback_cursor, ..
                } => fallback_cursor.cover_callback(largest),
                _ => {}
            }
        }
        for &index in &self.live_nodes {
            self.nodes[index]
                .effects
                .cover_callback(largest, granularity);
        }
    }

    fn prepare_live_latency(&mut self, len: usize) {
        if self.live_nodes.is_empty() {
            return;
        }
        let mut changed = false;
        for &index in &self.live_nodes {
            changed |= self.timings[index].prepare(&mut self.nodes[index]);
        }
        if !self.timing_active {
            if !changed {
                self.master_latency_curve[..len].fill(
                    (self.output_latency[self.master] + self.hardware_master_delay.delay_samples())
                        as u64,
                );
                self.timing_clock += len;
                return;
            }
            self.timing_active = true;
            for timing in &mut self.timings {
                timing.begin_transition(self.timing_clock);
            }
        }
        for at in 0..len {
            let clock = self.timing_clock + at;
            for &index in &self.topological_order {
                let audio = self.incoming[index]
                    .iter()
                    .map(|&id| {
                        let edge = &self.edges[id];
                        if matches!(edge.tap, RouteTap::DrumPad(_)) {
                            0
                        } else {
                            self.timings[edge.source].tap(edge.tap).arrival
                        }
                    })
                    .max()
                    .unwrap_or(0);
                let mut input = self.key_incoming[index]
                    .iter()
                    .map(|&(source, _)| self.timings[source].output.arrival)
                    .fold(audio, usize::max);
                if let Some(previous) = &mut self.export_input_latency {
                    previous[index] = previous[index].max(input);
                    input = previous[index];
                }
                self.source_delays[index].plan(
                    at,
                    Some(input - audio),
                    &mut self.excessive_live_latency,
                );
                for &id in &self.incoming[index] {
                    let edge = &mut self.edges[id];
                    let delay = if matches!(edge.tap, RouteTap::DrumPad(_)) {
                        Some(input)
                    } else {
                        self.timings[edge.source]
                            .tap(edge.tap)
                            .delay_to(clock, input)
                    };
                    edge.delay.plan(at, delay, &mut self.excessive_live_latency);
                }
                for (&(source, _), delay) in self.key_incoming[index]
                    .iter()
                    .zip(&mut self.key_delays[index])
                {
                    let tap = self.timings[source].output.delay_to(clock, input);
                    delay.plan(at, tap, &mut self.excessive_live_latency);
                }
                let timing = &mut self.timings[index];
                timing.arrive(clock, input, &mut self.excessive_live_latency);
                self.output_latency[index] = timing.output.arrival;
            }
            let master_timing = &self.timings[self.master];
            let dry_delay = master_timing
                .pre_fx
                .delay_to(clock, master_timing.output.arrival);
            self.master_dry_delay
                .plan(at, dry_delay, &mut self.excessive_live_latency);
            let master = &master_timing.output;
            let hardware = self
                .hardware_outputs
                .iter()
                .map(|&(_, node)| self.timings[node].output.arrival)
                .fold(master.arrival, usize::max);
            self.hardware_master_delay.plan(
                at,
                master.delay_to(clock, hardware),
                &mut self.excessive_live_latency,
            );
            for (&(_, node), delay) in self
                .hardware_outputs
                .iter()
                .zip(&mut self.hardware_output_delays)
            {
                let tap = self.timings[node].output.delay_to(clock, hardware);
                delay.plan(at, tap, &mut self.excessive_live_latency);
            }
            self.master_latency_curve[at] = hardware as u64;
        }
        self.timing_clock += len;
    }

    pub(crate) fn copy_master_latency(&self, latency: &mut [u64]) {
        if self.has_live_latency() {
            latency.copy_from_slice(&self.master_latency_curve[..latency.len()]);
        } else {
            latency.fill(
                (self.output_latency[self.master] + self.hardware_master_delay.delay_samples())
                    as u64,
            );
        }
    }

    /// Whether a worker can change the project delay while this graph renders.
    pub fn has_live_latency(&self) -> bool {
        !self.live_nodes.is_empty()
    }

    pub(crate) fn excessive_live_latency(&self) -> bool {
        self.excessive_live_latency
    }

    /// Allocated PCM windows and reader scratch for checked offline media.
    /// Excludes prepared asset heads, effects and output buffers.
    pub fn offline_media_scratch_bytes(&self) -> usize {
        self.offline_media_sources()
            .map(OfflineLaneClip::scratch_bytes)
            .sum()
    }

    pub(crate) fn has_blocking_media(&self) -> bool {
        self.has_blocking_media
    }

    pub(crate) fn media_read_error(&self) -> Option<&std::io::Error> {
        if !self.has_blocking_media {
            return None;
        }
        self.offline_media_sources()
            .find_map(OfflineLaneClip::error)
    }

    pub(crate) fn warp_worker_failed(&self) -> bool {
        self.nodes.iter().any(|node| match &node.source {
            Source::ClipLane(lane) => lane.warp_worker_failed(),
            _ => false,
        })
    }

    fn offline_media_sources(&self) -> impl Iterator<Item = &OfflineLaneClip> {
        self.nodes.iter().flat_map(|node| {
            node.source.offline_lane_clips().chain(
                node.session
                    .iter()
                    .flat_map(crate::session::SessionLane::offline_media),
            )
        })
    }

    /// Bind the reader's episode counter before handing the graph to playback.
    pub fn set_media_underruns(&mut self, counter: Arc<AtomicU64>) {
        self.media_underruns = Some(counter);
    }

    pub(crate) fn media_underruns(&self) -> u64 {
        self.media_underruns
            .as_ref()
            .map_or(0, |counter| counter.load(Ordering::Relaxed))
    }
    pub(crate) fn queue_session(&mut self, launch: &crate::session::SessionLaunch, now: u64) {
        for node in &mut self.nodes {
            node.queue_session(launch, now);
        }
    }

    pub(crate) fn apply_session_scene_clock(
        &mut self,
        update: &mut crate::session::SessionSceneClockUpdate,
    ) {
        update.old_transport = Some(std::mem::replace(
            &mut self.plugin_transport,
            update.transport.clone(),
        ));
        for node in &mut self.nodes {
            if let Some(previous) = node
                .effects
                .replace_modulation_timeline(Arc::clone(&update.modulation_timeline))
            {
                update.old_modulation_timelines.push(previous);
            }
            if matches!(
                node.source,
                Source::Metronome { .. } | Source::TimelineMetronome { .. }
            ) {
                update.old_clicks.push(std::mem::replace(
                    &mut node.source,
                    Source::TimelineMetronome {
                        timeline: update.transport.clone(),
                        click: (0, 0, false),
                    },
                ));
            }
            if let Some(lane) = &mut node.session {
                update
                    .old_clocks
                    .push(lane.replace_scene_clock(std::sync::Arc::clone(&update.clock)));
                if !update.external
                    && let Some(launch) = &update.launch
                {
                    lane.queue_at(launch, update.frame, Some(update.tick));
                }
            }
        }
    }

    pub fn enable_session_mix_trace(&mut self) -> crate::session::SessionMixerTrace {
        let (writer, reader) = crate::session::SessionMixerTraceWriter::new();
        self.session_mix_trace = Some(writer);
        reader
    }

    pub(crate) fn trace_session_mixer(&mut self, frame: u64, command: crate::EngineCommand) {
        if let Some(trace) = &mut self.session_mix_trace {
            trace.write(frame, command);
        }
    }

    pub(crate) fn set_session_trace(&mut self, frame: u64, enabled: bool) {
        if let Some(trace) = &mut self.session_mix_trace {
            use crate::EngineCommand;
            trace.enabled(enabled);
            if enabled {
                for node in &self.nodes {
                    trace.write(
                        frame,
                        EngineCommand::SetGain {
                            node: node.id,
                            gain: node.gain,
                        },
                    );
                    trace.write(
                        frame,
                        EngineCommand::SetPan {
                            node: node.id,
                            pan: node.pan,
                        },
                    );
                    trace.write(
                        frame,
                        EngineCommand::SetSessionFaderAudible {
                            node: node.id,
                            audible: node.session_fader_audible,
                        },
                    );
                }
                for edge in &self.edges {
                    if matches!(edge.tap, RouteTap::DrumPad(_)) {
                        continue;
                    }
                    let from = self.nodes[edge.source].id;
                    let to = self.nodes[edge.destination].id;
                    trace.write(
                        frame,
                        EngineCommand::AutomateRouteGain {
                            from,
                            to,
                            gain: edge.gain,
                            frames: 0,
                        },
                    );
                    if edge.target != edge.gain {
                        trace.write(
                            frame,
                            EngineCommand::SetRouteGain {
                                from,
                                to,
                                gain: edge.target,
                            },
                        );
                    }
                    if edge.tap == RouteTap::PostFx {
                        trace.write(
                            frame,
                            EngineCommand::SetSessionSendAudible {
                                from,
                                to,
                                audible: edge.session_send_audible,
                            },
                        );
                    }
                }
            }
        }
        for node in &mut self.nodes {
            if let Some(lane) = &mut node.session {
                lane.set_performance_trace(frame, enabled);
            }
        }
    }

    /// A loop reader can restore its own PCM position. MIDI instruments and
    /// racks further down the graph may still hold runtime state from an
    /// earlier clip, including a tail after the last lane stopped.
    pub(crate) fn session_trace_opening_supported(&self) -> bool {
        !self
            .nodes
            .iter()
            .filter_map(|node| node.session.as_ref())
            .any(|lane| lane.has_midi_history())
            && !(self
                .nodes
                .iter()
                .any(|node| node.effects.needs_performance_preroll())
                && self
                    .nodes
                    .iter()
                    .filter_map(|node| node.session.as_ref())
                    .any(|lane| lane.has_audio_history()))
    }

    pub(crate) fn has_live_monitor_history(&self) -> bool {
        self.nodes.iter().any(|node| node.live_monitor_history)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Attach the arrangement events this graph plays. The render thread
    /// dispatches them at their exact frames and chases on seek, loop wrap
    /// and adoption. Control thread only, before the graph is handed over.
    pub fn set_sequencer(&mut self, sequencer: crate::sequencer::ArrangementSequencer) {
        self.sequencer = Some(Box::new(sequencer));
    }

    /// Project frame of the sequencer's next event, if any.
    pub(crate) fn sequencer_next_frame(&self) -> Option<u64> {
        self.sequencer.as_ref().and_then(|s| s.next_frame())
    }

    /// Carry a loop change on a live replacement so playback cannot enter a
    /// new loop using the outgoing graph's prepared PCM.
    pub fn set_live_arrangement_loop(&mut self, range: Option<(u64, u64)>) {
        self.live_arrangement_loop = Some(range.filter(|(start, end)| start < end));
    }

    /// Crossfade audio clip lanes over `frames` frames before the loop's end
    /// into the audio before its start (`None` or 0 frames: hard wrap).
    /// Realtime-safe.
    pub fn set_loop_seam(&mut self, range: Option<(u64, u64)>, frames: u64) {
        let seam = range
            .filter(|(start, end)| end > start && frames > 0)
            .map(|(start, end)| LoopSeam {
                start,
                end,
                frames: frames.min(end - start),
            });
        for node in &mut self.nodes {
            if let Source::ClipLane(lane) = &mut node.source {
                lane.seam = seam;
            }
        }
    }

    /// Hints a loop range to the warped voices: a voice whose clip covers the
    /// loop start gets that jump prepared, and a clip that starts inside the
    /// loop gets its entry prepared, so each wrap can play from a prepared seam
    /// buffer. Only stores atomics, so the command path may call it without
    /// allocating.
    pub fn prepare_warp_jumps(&mut self, loop_range: (u64, u64)) {
        for node in &mut self.nodes {
            if let Source::ClipLane(lane) = &mut node.source {
                lane.prepare_warp_jump(loop_range);
            }
        }
    }

    fn warped_voices(&mut self) -> impl Iterator<Item = &mut WarpedLaneClip> {
        self.nodes
            .iter_mut()
            .filter_map(|node| match &mut node.source {
                Source::ClipLane(lane) => Some(lane.warps()),
                _ => None,
            })
            .flatten()
    }

    /// Prepares stretched clips for a seek to `target` and reports whether all
    /// of them can start there without a gap. With `wrap_near`, clips keep the
    /// loop entry they have prepared until the loop has wrapped. Realtime safe.
    pub(crate) fn prepare_warp_seek(&mut self, target: u64, wrap_near: bool) -> bool {
        let mut ready = true;
        // Ask every voice, so that all of them prepare at the same time.
        for voice in self.warped_voices() {
            ready &= voice.prepare_seek(target, wrap_near);
        }
        ready
    }

    /// Tells stretched clips that the transport now stands at `target`.
    pub(crate) fn warp_seek_to(&mut self, target: u64) {
        for voice in self.warped_voices() {
            voice.seek_to(target);
        }
    }

    /// Revision of the attached sequencer, if any.
    pub(crate) fn sequencer_revision(&self) -> Option<u64> {
        self.sequencer.as_ref().map(|s| s.revision())
    }

    pub fn has_sequencer(&self) -> bool {
        self.sequencer.is_some()
    }

    /// Move the sequencer out while the engine dispatches from it (no allocation).
    pub(crate) fn take_sequencer(&mut self) -> Option<Box<crate::sequencer::ArrangementSequencer>> {
        self.sequencer.take()
    }

    pub(crate) fn put_sequencer(&mut self, sequencer: Box<crate::sequencer::ArrangementSequencer>) {
        self.sequencer = Some(sequencer);
    }

    /// Store each node's peak and RMS since the last call into `slots` and
    /// `rms` as `(node id << 32) | value bits`, mark unused slots empty, and
    /// reset. Realtime-safe: no allocation, relaxed atomics only.
    pub(crate) fn publish_node_peaks(
        &mut self,
        slots: &crate::engine::NodePeaks,
        rms: &crate::engine::NodePeaks,
        reduction: &crate::engine::NodePeaks,
        key_levels: &crate::engine::NodePeaks,
    ) {
        let slots = slots.slots();
        let rms = rms.slots();
        let reduction = reduction.slots();
        let key_levels = key_levels.slots();
        for (index, slot) in slots.iter().enumerate() {
            let (value, rms_value, gr, key) =
                match (self.nodes.get_mut(index), self.node_peaks.get_mut(index)) {
                    (Some(node), Some(peak)) => {
                        let id = u64::from(node.id) << 32;
                        let packed = id | u64::from(peak.to_bits());
                        *peak = 0.0;
                        let frames = self.node_frames.get(index).copied().unwrap_or(0).max(1);
                        // Root of the mean power across both channels: a
                        // correlated stereo tone reads its own RMS, not twice
                        // its power.
                        let mean = self.node_energy.get(index).copied().unwrap_or(0.0)
                            / (2.0 * f64::from(frames));
                        if let Some(energy) = self.node_energy.get_mut(index) {
                            *energy = 0.0;
                        }
                        if let Some(frames) = self.node_frames.get_mut(index) {
                            *frames = 0;
                        }
                        let gr = node.effects.take_gain_reduction_db();
                        let key = node.effects.take_key_level();
                        (
                            packed,
                            id | u64::from((mean.max(0.0).sqrt() as f32).to_bits()),
                            id | u64::from(gr.to_bits()),
                            id | u64::from(key.to_bits()),
                        )
                    }
                    _ => (
                        crate::engine::NodePeaks::EMPTY,
                        crate::engine::NodePeaks::EMPTY,
                        crate::engine::NodePeaks::EMPTY,
                        crate::engine::NodePeaks::EMPTY,
                    ),
                };
            slot.store(value, std::sync::atomic::Ordering::Relaxed);
            if let Some(rms_slot) = rms.get(index) {
                rms_slot.store(rms_value, std::sync::atomic::Ordering::Relaxed);
            }
            if let Some(gr_slot) = reduction.get(index) {
                gr_slot.store(gr, std::sync::atomic::Ordering::Relaxed);
            }
            if let Some(key_slot) = key_levels.get(index) {
                key_slot.store(key, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    /// Publish each node's latched clip flag as `(node id << 32) | 1.0/0.0`.
    pub(crate) fn publish_node_clips(&self, slots: &crate::engine::NodePeaks) {
        for (index, slot) in slots.slots().iter().enumerate() {
            let value = self
                .nodes
                .get(index)
                .map_or(crate::engine::NodePeaks::EMPTY, |node| {
                    let id = u64::from(node.id) << 32;
                    let flag = if self.node_clip_latched.get(index).copied().unwrap_or(false) {
                        1.0_f32
                    } else {
                        0.0
                    };
                    id | u64::from(flag.to_bits())
                });
            slot.store(value, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Clear every latched node clip flag.
    pub(crate) fn reset_clip_meters(&mut self) {
        self.node_clip_latched.fill(false);
    }

    /// Whether a sidechain key is routed from node `from` into node `to`.
    pub fn has_sidechain(&self, from: u32, to: u32) -> bool {
        match (
            self.nodes.iter().position(|n| n.id == from),
            self.nodes.iter().position(|n| n.id == to),
        ) {
            (Some(a), Some(b)) => self.key_outgoing[a].iter().any(|&(dest, _, _)| dest == b),
            _ => false,
        }
    }

    pub fn delay_for_route(&self, from: u32, to: u32) -> Option<usize> {
        let src_idx = self.nodes.iter().position(|n| n.id == from)?;
        let dest_idx = self.nodes.iter().position(|n| n.id == to)?;
        self.outgoing[src_idx]
            .iter()
            .find(|&&i| self.edges[i].destination == dest_idx)
            .map(|&i| self.edges[i].delay.delay_samples())
    }

    /// Nodes in the compiled graph (tests and limits).
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Session lane nodes and the clips they hold, in node order (tests).
    pub fn session_lanes(&self) -> impl Iterator<Item = (u32, usize)> + '_ {
        self.nodes
            .iter()
            .filter_map(|n| n.session.as_ref().map(|lane| (n.id, lane.clip_count())))
    }

    pub fn gain_of(&self, id: u32) -> Option<f32> {
        self.nodes
            .iter()
            .find(|node| node.id == id)
            .map(|node| node.gain)
    }

    pub fn pan_of(&self, id: u32) -> Option<f32> {
        self.nodes
            .iter()
            .find(|node| node.id == id)
            .map(|node| node.pan)
    }

    pub fn set_gain(&mut self, id: u32, gain: f32) {
        if let Some(node) = self.nodes.iter_mut().find(|node| node.id == id)
            && gain.is_finite()
        {
            node.gain = gain.clamp(0.0, 4.0);
        }
    }

    pub fn set_pan(&mut self, id: u32, pan: f32) {
        if let Some(node) = self.nodes.iter_mut().find(|node| node.id == id)
            && pan.is_finite()
        {
            node.pan = pan.clamp(-1.0, 1.0);
        }
    }

    /// Per-frame values of node `id`'s gain (or pan) for the next `len`
    /// block frames: `next()` yields the value set at each frame, applied
    /// with the same finiteness check and clamp as [`Self::set_gain`] /
    /// [`Self::set_pan`]. The node's scalar ends at the last value, as if set
    /// frame by frame. False when no node has `id`. Realtime-safe.
    pub(crate) fn fill_ramp_curve(
        &mut self,
        id: u32,
        pan: bool,
        len: usize,
        mut next: impl FnMut() -> f32,
    ) -> bool {
        let Some(index) = self.nodes.iter().position(|node| node.id == id) else {
            return false;
        };
        let len = len.min(MAX_BLOCK);
        let node = &mut self.nodes[index];
        let (value, curves, flag, low, high) = if pan {
            (&mut node.pan, &mut self.pan_curves, CURVE_PAN, -1.0, 1.0)
        } else {
            (&mut node.gain, &mut self.gain_curves, CURVE_GAIN, 0.0, 4.0)
        };
        for slot in &mut curves[index * MAX_BLOCK..index * MAX_BLOCK + len] {
            let wanted = next();
            if wanted.is_finite() {
                *value = wanted.clamp(low, high);
            }
            *slot = *value;
        }
        self.curve_flags[index] |= flag;
        self.curves_set = true;
        true
    }

    /// Forget the ramp curves after the block they were filled for.
    pub(crate) fn clear_ramp_curves(&mut self) {
        if self.curves_set {
            self.curve_flags.fill(0);
            self.curves_set = false;
        }
    }

    pub fn set_route_gain(&mut self, from: u32, to: u32, gain: f32) {
        if !gain.is_finite() {
            return;
        }
        self.edit_route(from, to, |edge| {
            edge.target = gain.clamp(0.0, 4.0);
            edge.ramp_remaining = 0;
            edge.curve = None;
            edge.gated = false;
        });
    }

    pub(crate) fn automate_route_gain(&mut self, from: u32, to: u32, gain: f32, frames: u32) {
        if !gain.is_finite() {
            return;
        }
        self.edit_route(from, to, |edge| {
            edge.target = gain.clamp(0.0, 1.0);
            edge.ramp_remaining = frames;
            edge.curve = None;
            if frames == 0 {
                edge.gain = edge.target;
            } else {
                edge.ramp_step = (edge.target - edge.gain) / frames as f32;
            }
        });
    }

    pub(crate) fn curve_route_gain(&mut self, from: u32, to: u32, span: AutomationSpan) {
        self.edit_route(from, to, |edge| {
            edge.target = span.target();
            edge.ramp_remaining = 0;
            edge.curve = Some(span);
        });
    }

    pub fn gate_route(&mut self, from: u32, to: u32, audible: bool) {
        self.edit_route(from, to, |edge| edge.gated = !audible);
    }

    pub(crate) fn set_drum_pad_output_gain(&mut self, from: u32, pad: u8, gain: f32) {
        if let Some(source) = self.nodes.iter().position(|node| node.id == from)
            && gain.is_finite()
        {
            for &index in &self.outgoing[source] {
                let edge = &mut self.edges[index];
                if edge.tap == RouteTap::DrumPad(pad) {
                    edge.target = gain.clamp(0.0, 4.0);
                    edge.ramp_remaining = 128;
                    edge.ramp_step = (edge.target - edge.gain) / 128.0;
                }
            }
        }
    }

    fn edit_route(&mut self, from: u32, to: u32, mut edit: impl FnMut(&mut Edge)) {
        if let (Some(a), Some(b)) = (
            self.nodes.iter().position(|n| n.id == from),
            self.nodes.iter().position(|n| n.id == to),
        ) {
            // Ramped per sample (`Edge::next_gain`): no recompile, no click.
            for &edge in &self.outgoing[a] {
                if self.edges[edge].destination == b
                    && !matches!(self.edges[edge].tap, RouteTap::DrumPad(_))
                {
                    edit(&mut self.edges[edge]);
                }
            }
        }
    }

    pub fn note_on(&mut self, id: u32, note: u8, velocity: u8) {
        self.live_midi(id, 0, LiveMidiMessage::NoteOn(note, velocity));
    }

    pub(crate) fn note_on_at(&mut self, frame: u64, id: u32, note: u8, velocity: u8) {
        self.live_midi_at(frame, id, 0, LiveMidiMessage::NoteOn(note, velocity));
    }

    pub(crate) fn note_on_with_scale_at(
        &mut self,
        frame: u64,
        id: u32,
        channel: u8,
        note: u8,
        velocity: u8,
        scale: daw_core::ScaleDefinition,
    ) {
        let rate = self.sample_rate;
        if let Some(node) = self
            .nodes
            .iter_mut()
            .find(|node| node.id == id && node.kind == NodeKind::MidiTrack)
        {
            node.live_midi_with_scale_at(
                frame,
                channel,
                LiveMidiMessage::NoteOn(note, velocity),
                rate,
                Some(scale),
            );
        }
    }

    pub(crate) fn rebase_midi_fx_clock(&mut self, from: u64, to: u64) {
        for node in &mut self.nodes {
            if let Some(chain) = &mut node.midi_fx {
                chain.rebase_clock(from, to);
            }
        }
    }

    pub fn note_off(&mut self, id: u32, note: u8) {
        self.live_midi(id, 0, LiveMidiMessage::NoteOff(note));
    }

    pub(crate) fn note_off_at(&mut self, frame: u64, id: u32, note: u8) {
        self.live_midi_at(frame, id, 0, LiveMidiMessage::NoteOff(note));
    }

    /// Kill only this MIDI clip's voices when a Session slot switches.
    pub fn all_notes_off(&mut self, id: u32) {
        self.live_midi(id, 0, LiveMidiMessage::Panic);
    }

    pub fn live_midi(&mut self, id: u32, channel: u8, message: LiveMidiMessage) {
        self.live_midi_at(0, id, channel, message);
    }

    pub(crate) fn live_midi_at(
        &mut self,
        frame: u64,
        id: u32,
        channel: u8,
        message: LiveMidiMessage,
    ) {
        let rate = self.sample_rate;
        if let Some(node) = self
            .nodes
            .iter_mut()
            .find(|n| n.id == id && n.kind == NodeKind::MidiTrack)
        {
            node.live_midi_at(frame, channel, message, rate);
        }
    }

    pub(crate) fn live_input_midi_at(
        &mut self,
        frame: u64,
        id: u32,
        channel: u8,
        message: LiveMidiMessage,
    ) {
        let rate = self.sample_rate;
        if let Some(node) = self
            .nodes
            .iter_mut()
            .find(|n| n.id == id && n.kind == NodeKind::MidiTrack)
        {
            node.live_input_midi_with_scale_at(frame, channel, message, rate, None);
        }
    }

    /// Automation for a plug-in parameter on node `id` (any node kind).
    pub fn plugin_param(&mut self, id: u32, insert: u64, param: u32, value: f32, frames: u32) {
        if let Some(node) = self.nodes.iter_mut().find(|n| n.id == id) {
            node.effects.plugin_param(insert, param, value, frames);
        }
    }

    pub(crate) fn mark_session_plugin_automation(&self, node: u32, insert: u64) {
        if let Some(node) = self.nodes.iter().find(|candidate| candidate.id == node) {
            node.effects.mark_session_plugin_automation(insert);
        }
    }

    pub(crate) fn automate_native_effect(
        &mut self,
        id: u32,
        device: u64,
        param: u16,
        value: f32,
        frames: u32,
    ) {
        if self.set_rack_macro(id, device, param, value, frames) {
            return;
        }
        if let Some(node) = self.nodes.iter_mut().find(|node| node.id == id) {
            node.effects
                .automate_native_effect(device, param, value, frames);
            if let Some(chain) = &mut node.midi_fx {
                chain.automate_param(device, param, value, frames);
            }
            if let Source::SoundFont { instrument } = &mut node.source {
                instrument.automate_native_parameter(device, param, value, frames);
            }
        }
    }

    pub(crate) fn curve_native_parameter(
        &mut self,
        id: u32,
        device: u64,
        param: u16,
        span: AutomationSpan,
    ) {
        if self.curve_rack_macro(id, device, param, span) {
            return;
        }
        if let Some(node) = self.nodes.iter_mut().find(|node| node.id == id) {
            node.effects.curve_native_parameter(device, param, span);
            if let Some(chain) = &mut node.midi_fx {
                chain.curve_param(device, param, span);
            }
            if let Source::SoundFont { instrument } = &mut node.source {
                instrument.curve_native_parameter(device, param, span);
            }
        }
    }

    pub(crate) fn release_session_native_parameter(&mut self, id: u32, device: u64, param: u16) {
        if self.release_rack_control(id, device, param) {
            return;
        }
        if let Some(node) = self.nodes.iter_mut().find(|node| node.id == id) {
            // The Session graph clears owners before chasing any remaining
            // curves. Other targets on this insert are reinstalled at the
            // same sample, even when two clips target the master effect.
            node.effects.release_session_effect(device);
            if let Some(chain) = &mut node.midi_fx {
                chain.release_param(device, param);
            }
            if let Source::SoundFont { instrument } = &mut node.source {
                instrument.release_native_parameter(device, param);
            }
        }
    }

    pub(crate) fn curve_plugin_parameter(
        &mut self,
        id: u32,
        insert: u64,
        param: u32,
        span: AutomationSpan,
    ) {
        if let Some(node) = self.nodes.iter_mut().find(|node| node.id == id) {
            node.effects.curve_plugin_parameter(insert, param, span);
        }
    }

    pub(crate) fn retain_plugin_automation(
        &mut self,
        schedule: Option<&crate::sequencer::ArrangementSequencer>,
    ) {
        for node in &mut self.nodes {
            node.effects.retain_plugin_automation(|insert, param| {
                schedule
                    .is_some_and(|schedule| schedule.owns_plugin_parameter(node.id, insert, param))
                    || self
                        .rack_macros
                        .iter()
                        .any(|control| control.owns_plugin_parameter(node.id, insert, param))
            });
        }
    }

    pub(crate) fn release_plugin_parameter(&mut self, id: u32, insert: u64, param: u32) {
        if self
            .rack_macros
            .iter()
            .any(|control| control.owns_plugin_parameter(id, insert, param))
        {
            return;
        }
        if let Some(node) = self.nodes.iter_mut().find(|node| node.id == id) {
            node.effects
                .retain_plugin_automation(|owner, key| owner != insert || key != param);
        }
    }

    pub(crate) fn clear_native_effect_automation(&mut self) {
        for node in &mut self.nodes {
            node.effects.clear_native_effect_automation();
            if let Some(chain) = &mut node.midi_fx {
                chain.clear_automation();
            }
            if let Source::SoundFont { instrument } = &mut node.source {
                instrument.clear_native_automation();
            }
        }
        self.restore_rack_values();
    }

    pub fn control_change(&mut self, id: u32, channel: u8, controller: u8, value: u8) {
        self.live_midi(
            id,
            channel,
            LiveMidiMessage::ControlChange(controller, value),
        );
    }

    /// Return pitch bend, mod wheel, member timbre, pressure and sustain on
    /// their applicable MIDI channels to rest. Called on Stop and Seek so
    /// expression never leaks into the next play; the bend range (RPN 0) is
    /// left as configured.
    pub fn reset_controllers(&mut self) {
        let rate = self.sample_rate;
        for node in self
            .nodes
            .iter_mut()
            .filter(|n| n.kind == NodeKind::MidiTrack && !matches!(n.source, Source::RackMidi(_)))
        {
            for message in REST_CONTROLLERS {
                node.live_midi(0, message, rate);
            }
            for channel in 1..16u8 {
                for message in MEMBER_REST_CONTROLLERS {
                    node.live_midi(channel, message, rate);
                }
            }
        }
    }

    pub fn program_change(&mut self, id: u32, channel: u8, program: u8) {
        if let Some(node) = self
            .nodes
            .iter_mut()
            .find(|n| n.id == id && n.kind == NodeKind::MidiTrack)
        {
            if let Source::RackMidi(source) = &mut node.source {
                source.push(MidiRackMessage::Program(channel, program));
            } else {
                node.source
                    .midi_message(channel, 0xC0, program, 0, self.sample_rate);
            }
        }
    }

    /// Re-anchor a preloaded Session audio loop at a future launch boundary.
    /// No graph rebuild or allocation is needed in the render callback.
    pub fn set_loop_start(&mut self, id: u32, frame: u64) {
        if let Some(node) = self.nodes.iter_mut().find(|n| n.id == id)
            && let Source::LoopedSamples { start_frame, .. } = &mut node.source
        {
            *start_frame = frame;
        }
    }

    pub fn reset(&mut self) {
        let restore_midi_setup = self.sequencer.is_none();
        for node in &mut self.nodes {
            node.source.all_notes_off();
            if let Some(chain) = &mut node.midi_fx {
                chain.reset();
            }
            node.effects.reset_with_midi_setup(restore_midi_setup);
        }
        self.reset_controllers();
        // The sustain reset can trigger SFZ pedal processing and consume a
        // random draw. Restart the note sequence after controller delivery.
        for node in &mut self.nodes {
            node.source.reset_performance();
        }
        for edge in &mut self.edges {
            edge.delay.clear();
        }
        for delay in self.key_delays.iter_mut().flatten() {
            delay.clear();
        }
        for delay in &mut self.source_delays {
            delay.clear();
        }
        for key in &mut self.keys {
            key.frames = [StereoFrame::ZERO; KEY_SLOTS];
        }
        self.hardware_master_delay.clear();
        self.master_dry_delay.clear();
        for timing in &mut self.timings {
            timing.clear(self.timing_clock);
        }
        for delay in &mut self.hardware_output_delays {
            delay.clear();
        }
    }

    /// Generated notes and queued strums/gates belong to the old loop lap.
    /// Leave other tracks and audio effect tails alone.
    pub(crate) fn release_midi_fx_notes(&mut self) {
        for node in &mut self.nodes {
            if node
                .midi_fx
                .as_deref()
                .is_some_and(MidiFxChain::has_enabled_devices)
            {
                node.live_midi(0, LiveMidiMessage::Panic, self.sample_rate);
            }
        }
    }

    /// Render `out.len()` (at most [`MAX_BLOCK`]) consecutive frames starting
    /// at `project_frame`, node by node: each node runs its whole block before
    /// the next, keeping its DSP state hot in cache. Bit-identical to calling
    /// [`Self::render_frame`] once per frame. Realtime graphs use buffers
    /// sized at build time. Offline clip sources can read files here.
    pub fn render_block(&mut self, project_frame: u64, out: &mut [StereoFrame]) {
        self.render_block_scoped(project_frame, project_frame, out, true);
    }

    /// Block version of [`Self::render_midi_frame`].
    pub fn render_midi_block(&mut self, project_frame: u64, out: &mut [StereoFrame]) {
        self.render_midi_block_at(project_frame, project_frame, out);
    }

    pub(crate) fn render_midi_block_at(
        &mut self,
        project_frame: u64,
        midi_frame: u64,
        out: &mut [StereoFrame],
    ) {
        self.render_block_scoped(project_frame, midi_frame, out, false);
    }

    /// Offline only. Reserves the node's PreFx and PostFx buffers and the tap
    /// before the first block, so no render call allocates. `frames` is the
    /// longest export call. False for a node this graph does not have.
    pub(crate) fn install_node_tap(&mut self, node: usize, frames: usize) -> bool {
        if node >= self.pre_fx_out_index.len() || node >= self.key_out_index.len() {
            return false;
        }
        if self.pre_fx_out_index[node] == NO_KEY {
            self.pre_fx_out_index[node] = self.pre_fx_out.len() / MAX_BLOCK;
            let grown = self.pre_fx_out.len() + MAX_BLOCK;
            self.pre_fx_out.resize(grown, StereoFrame::ZERO);
        }
        if self.key_out_index[node] == NO_KEY {
            self.key_out_index[node] = self.key_out.len() / MAX_BLOCK;
            let grown = self.key_out.len() + MAX_BLOCK;
            self.key_out.resize(grown, StereoFrame::ZERO);
        }
        let spans = crate::mix_scan::node_spans::NodeSpans::new(frames);
        self.node_tap = Some((node, spans));
        true
    }

    /// Offline only. The tap's spans since it was last read. Call this after
    /// every export call: the next render then starts afresh, so the export
    /// loop needs no mutable graph. `None` without `install_node_tap`.
    pub(crate) fn read_node_tap(&self) -> Option<&crate::mix_scan::node_spans::NodeSpans> {
        let (_, spans) = self.node_tap.as_ref()?;
        self.node_tap_read
            .store(true, std::sync::atomic::Ordering::Relaxed);
        Some(spans)
    }

    fn render_block_scoped(&mut self, start: u64, midi: u64, out: &mut [StereoFrame], audio: bool) {
        self.render_spans(start, midi, out, audio, |_, _, _| {});
    }

    pub(crate) fn render_spans(
        &mut self,
        start: u64,
        midi_start: u64,
        out: &mut [StereoFrame],
        with_audio: bool,
        mut seen: impl FnMut(&Self, usize, usize),
    ) {
        let len = out.len().min(MAX_BLOCK);
        let mut done = 0;
        if let Some((_, tap)) = &mut self.node_tap {
            if std::mem::take(self.node_tap_read.get_mut()) {
                tap.begin();
            }
            tap.rebase();
        }
        while done < len {
            let span = self.limit_latency_span(len - done);
            let job = self.block_job_at(
                start + done as u64,
                midi_start + done as u64,
                span,
                with_audio,
                done,
            );
            for level in &self.levels {
                for &index in level {
                    // SAFETY: the graph is otherwise untouched, and a node only
                    // reads outputs of finished earlier levels.
                    unsafe { job.run_node(index) };
                }
            }
            let master = self.master * MAX_BLOCK;
            out[done..done + span].copy_from_slice(&self.node_out[master..master + span]);
            if let Some((node, tap)) = &mut self.node_tap {
                let pre = self.pre_fx_out_index[*node] * MAX_BLOCK;
                let post = self.key_out_index[*node] * MAX_BLOCK;
                let pre = &self.pre_fx_out[pre..pre + span];
                tap.push_span(done, pre, &self.key_out[post..post + span]);
            }
            seen(self, done, span);
            done += span;
        }
    }

    /// Raw view of the per-node state one block touches. See [`BlockJob`].
    pub(crate) fn block_job_at(
        &mut self,
        start: u64,
        midi_start: u64,
        len: usize,
        with_audio: bool,
        dry_base: usize,
    ) -> BlockJob {
        self.prepare_live_latency(len.min(MAX_BLOCK));
        let dry_base = dry_base.min(MAX_BLOCK.saturating_sub(1));
        BlockJob {
            nodes: self.nodes.as_mut_ptr(),
            midi_rack_blocks: self.midi_rack_blocks.as_mut_ptr(),
            midi_rack_block_indices: self.midi_rack_block_indices.as_ptr(),
            midi_rack_inputs: self.midi_rack_inputs.as_ptr(),
            edges: self.edges.as_mut_ptr(),
            incoming: self.incoming.as_ptr(),
            key_incoming: self.key_incoming.as_ptr(),
            key_delays: self.key_delays.as_mut_ptr(),
            source_delays: self.source_delays.as_mut_ptr(),
            keys: self.keys.as_ptr(),
            key_out_index: self.key_out_index.as_ptr(),
            node_out: self.node_out.as_mut_ptr(),
            key_out: self.key_out.as_mut_ptr(),
            pre_fx_out: self.pre_fx_out.as_mut_ptr(),
            pre_fx_out_index: self.pre_fx_out_index.as_ptr(),
            drum_outputs: self.drum_outputs.as_mut_ptr(),
            drum_output_taps: self.drum_output_taps.as_ptr(),
            node_peaks: self.node_peaks.as_mut_ptr(),
            node_energy: self.node_energy.as_mut_ptr(),
            node_frames: self.node_frames.as_mut_ptr(),
            node_clip_latched: self.node_clip_latched.as_mut_ptr(),
            gain_curves: self.gain_curves.as_ptr(),
            pan_curves: self.pan_curves.as_ptr(),
            curve_flags: self.curve_flags.as_ptr(),
            master_dry_delay: &mut self.master_dry_delay as *mut DelayLine,
            // SAFETY: dry_base is clamped below MAX_BLOCK and the block buffer
            // outlives the job; only the single master node writes this range.
            master_dry_out: unsafe { self.master_dry_block.as_mut_ptr().add(dry_base) },
            sample_rate: self.sample_rate,
            start,
            midi_start,
            len: len.min(MAX_BLOCK),
            with_audio,
        }
    }

    /// Nodes grouped by dependency level (see the `levels` field).
    pub(crate) fn levels(&self) -> &[Vec<usize>] {
        &self.levels
    }

    pub(crate) fn trace_master_reduction(&mut self, uid: u64) {
        self.nodes[self.master].effects.trace_reduction(uid);
    }

    pub(crate) fn master_reduction_trace(
        &self,
        uid: u64,
    ) -> Option<&crate::effects::ReductionTrace> {
        self.nodes[self.master].effects.reduction_trace(uid)
    }

    /// Copy the master's output of the block last run through a [`BlockJob`].
    pub(crate) fn master_block(&self, out: &mut [StereoFrame]) {
        let len = out.len().min(MAX_BLOCK);
        let master = self.master * MAX_BLOCK;
        out[..len].copy_from_slice(&self.node_out[master..master + len]);
    }

    /// Aligned pre-effects master frames from the last render block.
    pub(crate) fn master_dry_block(&self, len: usize) -> &[StereoFrame] {
        &self.master_dry_block[..len.min(MAX_BLOCK)]
    }

    /// Aligned pre-effects master frame from the last single-frame render.
    pub(crate) fn master_dry_frame(&self) -> StereoFrame {
        self.master_dry_block[0]
    }

    pub fn required_output_channels(&self) -> usize {
        let pairs = self.aux_output_pairs().max(self.master_output_pair + 1);
        if self.master_output_pair == 0 && self.hardware_outputs.is_empty() {
            1
        } else {
            pairs * 2
        }
    }

    pub(crate) fn master_output_pair(&self) -> usize {
        self.master_output_pair
    }

    pub(crate) fn aux_output_pairs(&self) -> usize {
        self.hardware_outputs
            .last()
            .map_or(0, |&(pair, _)| pair + 1)
    }

    pub(crate) fn aux_output_nodes(&self) -> &[(usize, usize)] {
        &self.hardware_outputs
    }

    /// Align all live physical pairs to the slowest hardware destination.
    /// This happens after internal recording taps have read their graph nodes.
    pub(crate) fn align_hardware_master(&mut self, master: StereoFrame) -> StereoFrame {
        self.hardware_master_delay.process(master)
    }

    pub(crate) fn auxiliary_frame(&mut self, out: &mut [StereoFrame]) {
        for (&(pair, node), delay) in self
            .hardware_outputs
            .iter()
            .zip(&mut self.hardware_output_delays)
        {
            out[pair].add(delay.process(self.scratch[node]));
        }
    }

    pub(crate) fn align_hardware_block(&mut self, master: &mut [StereoFrame]) {
        if !self.hardware_master_delay.buffer.is_empty() {
            for (at, frame) in master.iter_mut().enumerate() {
                *frame = self.hardware_master_delay.process_at(*frame, at);
            }
        }
        for (&(_, node), delay) in self
            .hardware_outputs
            .iter()
            .zip(&mut self.hardware_output_delays)
        {
            if !delay.buffer.is_empty() {
                let start = node * MAX_BLOCK;
                for (at, frame) in self.node_out[start..start + master.len()]
                    .iter_mut()
                    .enumerate()
                {
                    *frame = delay.process_at(*frame, at);
                }
            }
        }
    }

    /// Delay from project time to a node's rendered output, including PDC.
    pub fn node_output_latency(&self, id: u32) -> Option<u64> {
        self.capture_node(id).map(|(_, latency)| latency)
    }

    /// (PreFx, PostFx) delays in frames. PreFx excludes the node's own effects latency.
    pub fn node_tap_delays(&self, index: usize) -> Option<(u64, u64)> {
        let post = *self.output_latency.get(index)? as u64;
        let own = self.nodes.get(index)?.effects.latency_samples() as u64;
        Some((post.checked_sub(own)?, post))
    }

    pub(crate) fn capture_node(&self, id: u32) -> Option<(usize, u64)> {
        let index = self.nodes.iter().position(|node| node.id == id)?;
        Some((index, self.output_latency[index] as u64))
    }

    pub(crate) fn capture_block(&self, index: usize, len: usize) -> &[StereoFrame] {
        let start = index * MAX_BLOCK;
        &self.node_out[start..start + len]
    }

    pub(crate) fn capture_frame(&self, index: usize) -> StereoFrame {
        self.scratch[index]
    }

    /// Profiling twin of [`Self::render_block`] for the stress harness:
    /// the same output, plus each node's render time in nanoseconds added
    /// to `node_ns[index]`, indexed like [`Self::node_ids`]. Reads the clock
    /// twice per node and block, so it is a diagnostic, not the audio path.
    pub fn render_block_profiled(
        &mut self,
        project_frame: u64,
        out: &mut [StereoFrame],
        node_ns: &mut [u64],
    ) {
        let len = out.len().min(MAX_BLOCK);
        let mut done = 0;
        while done < len {
            let span = self.limit_latency_span(len - done);
            let job = self.block_job_at(
                project_frame + done as u64,
                project_frame + done as u64,
                span,
                true,
                done,
            );
            for level in &self.levels {
                for &index in level {
                    let started = std::time::Instant::now();
                    // SAFETY: as in `render_block_scoped`.
                    unsafe { job.run_node(index) };
                    if let Some(total) = node_ns.get_mut(index) {
                        *total += u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
                    }
                }
            }
            self.master_block(&mut out[done..done + span]);
            done += span;
        }
    }

    /// Node ids in the graph's internal order (the order of
    /// [`Self::render_block_profiled`]'s totals).
    pub fn node_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.nodes.iter().map(|node| node.id)
    }

    /// One frame of signal flow, no allocation, file IO, locks, or sleeping.
    /// The graph and all routes must remain structurally unchanged while rendering.
    pub fn render_frame(&mut self, project_frame: u64) -> StereoFrame {
        self.render_frame_scoped(project_frame, project_frame, true, None)
    }

    /// [`Self::render_frame`] for the graph fading out after a live swap:
    /// sources it handed over read their frames from `lender`, the new
    /// graph's [`Self::source_frames`] of the same frame.
    pub(crate) fn render_frame_lent(
        &mut self,
        project_frame: u64,
        with_audio: bool,
        lender: &[StereoFrame],
    ) -> StereoFrame {
        self.render_frame_lent_at(project_frame, project_frame, with_audio, lender)
    }

    pub(crate) fn render_frame_lent_at(
        &mut self,
        project_frame: u64,
        midi_frame: u64,
        with_audio: bool,
        lender: &[StereoFrame],
    ) -> StereoFrame {
        self.render_frame_scoped(project_frame, midi_frame, with_audio, Some(lender))
    }

    /// Source frames of the last `render_frame`, by node index.
    pub(crate) fn source_frames(&self) -> &[StereoFrame] {
        &self.src_frame
    }

    /// `(id, state key)` of every node, for the next graph's
    /// [`Self::set_previous`]. Control thread.
    pub fn node_keys(&self) -> Vec<(u32, u64)> {
        self.nodes.iter().map(|n| (n.id, n.state_key)).collect()
    }

    /// Record which nodes of the graph this one replaces (given by its
    /// [`Self::node_keys`]) share an id, and which also share a state key.
    /// Control thread, before the graph is handed over.
    pub fn set_previous(&mut self, previous: &[(u32, u64)]) {
        for (index, node) in self.nodes.iter().enumerate() {
            let found = previous.iter().position(|(id, _)| *id == node.id);
            self.previous_index[index] = found.unwrap_or(NONE);
            self.inherit_source[index] = found.is_some_and(|at| {
                node.state_key != STATE_KEY_NEVER && previous[at].1 == node.state_key
            });
        }
    }

    /// Whether node `id`'s source was taken over from the previous graph at
    /// the last live adoption.
    pub(crate) fn source_inherited(&self, id: u32) -> bool {
        self.nodes
            .iter()
            .position(|node| node.id == id)
            .is_some_and(|index| self.inherited[index])
    }

    fn can_inherit_source(&self, index: usize, old: &Self) -> bool {
        let from = self.previous_index[index];
        self.inherit_source[index]
            && self.drum_output_taps[index].is_empty()
            && old.drum_output_taps.get(from).is_some_and(Vec::is_empty)
            && old.nodes.get(from).is_some_and(|previous| {
                let node = &self.nodes[index];
                previous.id == node.id
                    && previous.state_key == node.state_key
                    && previous.kind == node.kind
                    && previous.session.is_some() == node.session.is_some()
                    && matching_midi_fx(node, previous)
                    && match &previous.source {
                        Source::SoundFont { instrument } => instrument.carries_over(),
                        _ => true,
                    }
            })
    }

    /// A shared Arrangement note is chased once through the input. Preserve
    /// either every instrument voice and the upstream MIDI FX, or none of them.
    fn prepare_midi_rack_adoption(&mut self, old: &Self) {
        self.midi_rack_adoption.fill(true);
        for (root, leaves) in self.midi_rack_leaves.iter().enumerate() {
            if leaves.is_empty() {
                continue;
            }
            let previous_root = self.previous_index[root];
            self.midi_rack_adoption[root] = self.can_inherit_source(root, old)
                && old
                    .midi_rack_leaves
                    .get(previous_root)
                    .is_some_and(|previous| previous.len() == leaves.len())
                && leaves.iter().all(|&leaf| {
                    self.can_inherit_source(leaf, old)
                        && self.midi_rack_inputs[leaf]
                            .zip(
                                old.midi_rack_inputs
                                    .get(self.previous_index[leaf])
                                    .copied()
                                    .flatten(),
                            )
                            .is_some_and(|(current, previous)| {
                                previous.from == previous_root && current.route == previous.route
                            })
                });
        }
    }

    /// Take over `old`'s state at a live swap, before the first faded frame
    /// (audio thread; no allocation, no frees). For each node with a
    /// counterpart in `old` (same id): effect units with a surviving uid,
    /// and incoming route and key delay lines, copy their state, so both
    /// graphs continue identically through the fade. When the state key
    /// also matches, the source (voices, clip cursor) moves into this graph
    /// and `old` plays its frames from here until it retires. Returns the
    /// number of sources taken over.
    pub(crate) fn adopt_state_from(&mut self, old: &mut AudioGraph) -> usize {
        self.prepare_midi_rack_adoption(old);
        let inherit_timing = old.has_live_latency()
            && self.has_live_latency()
            && self.export_input_latency.is_none()
            && old.export_input_latency.is_none()
            && (old.timing_active
                || self
                    .previous_index
                    .iter()
                    .enumerate()
                    .any(|(index, &from)| {
                        old.nodes
                            .get(from)
                            .is_some_and(|node| node.id == self.nodes[index].id)
                            && self.timings[index].live_delay_changed(&old.timings[from])
                    }));
        if inherit_timing {
            self.timing_clock = old.timing_clock;
            self.timing_active = true;
            if !old.timing_active {
                for timing in &mut old.timings {
                    timing.begin_transition(self.timing_clock);
                }
            }
            old.timing_active = false;
            for timing in &mut self.timings {
                timing.clear(self.timing_clock);
            }
        }
        let native_reference = crate::beat_effects::flanger_reference_frames(self.sample_rate);
        let adopt_delay = |new: &mut DelayLine, old: &mut DelayLine| {
            if inherit_timing {
                new.inherit_timing_from(old, native_reference);
            } else if new.native_history != 0 {
                new.adopt_native_history_from(old, native_reference);
            } else {
                new.copy_state_from(old);
            }
        };
        adopt_delay(
            &mut self.hardware_master_delay,
            &mut old.hardware_master_delay,
        );
        if inherit_timing
            || self.master_dry_delay.delay_samples() == old.master_dry_delay.delay_samples()
        {
            // A surviving worker may have changed latency since the new graph
            // was prepared. Its phase history and the PCM it references must
            // move together even when the nominal delays differ.
            adopt_delay(&mut self.master_dry_delay, &mut old.master_dry_delay);
        }
        for (&(pair, node), delay) in self
            .hardware_outputs
            .iter()
            .zip(&mut self.hardware_output_delays)
        {
            if let Some(position) = old
                .hardware_outputs
                .iter()
                .position(|&(old_pair, old_node)| {
                    pair == old_pair && self.nodes[node].id == old.nodes[old_node].id
                })
            {
                adopt_delay(delay, &mut old.hardware_output_delays[position]);
            }
        }
        old.lend_to.fill(NONE);
        self.inherited.fill(false);
        let mut taken = 0;
        for index in 0..self.nodes.len() {
            let from = self.previous_index[index];
            if from >= old.nodes.len() || old.nodes[from].id != self.nodes[index].id {
                continue;
            }
            if inherit_timing {
                self.timings[index].inherit(&mut old.timings[from], self.timing_clock);
            }
            self.nodes[index]
                .effects
                .copy_state_from(&old.nodes[from].effects);
            self.nodes[index]
                .effects
                .adopt_spatial_state_from(&mut old.nodes[from].effects);
            // A live plug-in whose running-worker identity is unchanged keeps
            // its worker process and bridge across the swap, whatever else
            // changed in the node (clips, devices, track name).
            let adopted_live = self.nodes[index]
                .effects
                .adopt_live_from(&mut old.nodes[from].effects);
            let source_owner = self.midi_rack_inputs[index]
                .filter(|link| matches!(link.route, instrument_rack::MidiRackRoute::Instrument(_)))
                .map_or(index, |link| link.from);
            let rack_compatible = self.midi_rack_adoption[source_owner];
            let same_midi_fx = matching_midi_fx(&self.nodes[index], &old.nodes[from]);
            if (!same_midi_fx || !rack_compatible) && adopted_live != 0 {
                // The worker survived the edit, but the new chain cannot
                // release notes generated by the old one.
                self.nodes[index].effects.all_notes_off();
            }
            if rack_compatible && self.can_inherit_source(index, old) {
                std::mem::swap(&mut self.nodes[index].source, &mut old.nodes[from].source);
                if let (Some(current), Some(previous)) =
                    (&mut self.nodes[index].midi_fx, &old.nodes[from].midi_fx)
                {
                    current.adopt_state_from(previous);
                }
                if let Source::SoundFont { instrument } = &mut self.nodes[index].source {
                    instrument.clear_native_automation();
                    // The interface holds the handle of the synth just built.
                    if let Source::SoundFont { instrument: fresh } = &mut old.nodes[from].source
                        && let (Some(running), Some(fresh)) =
                            (instrument.as_soundfont(), fresh.as_soundfont())
                    {
                        running.take_control_from(fresh);
                    }
                }
                if let (Some(lane), Some(old_lane)) =
                    (&mut self.nodes[index].session, &mut old.nodes[from].session)
                {
                    lane.take_state_from(old_lane);
                }
                adopt_delay(&mut self.source_delays[index], &mut old.source_delays[from]);
                old.lend_to[from] = index;
                self.inherited[index] = true;
                taken += 1;
            }
            for (route, &edge) in self.incoming[index].iter().enumerate() {
                let source = self.edges[edge].source;
                let source_id = self.nodes[source].id;
                let tap = self.edges[edge].tap;
                // Duplicate ordinary routes are legal. Each may carry a
                // different gain before its delay, and native ring adoption
                // consumes ownership. Match each occurrence only once in the
                // stable per-source route order; an added occurrence has no
                // previous history of its own. Leave ordinary routes unchanged.
                let occurrence = if self.edges[edge].delay.native_history != 0 {
                    self.incoming[index][..route]
                        .iter()
                        .filter(|&&e| self.edges[e].source == source && self.edges[e].tap == tap)
                        .count()
                } else {
                    0
                };
                if let Some(&old_edge) = old.incoming[from]
                    .iter()
                    .filter(|&&e| {
                        old.nodes[old.edges[e].source].id == source_id && old.edges[e].tap == tap
                    })
                    .nth(occurrence)
                {
                    adopt_delay(&mut self.edges[edge].delay, &mut old.edges[old_edge].delay);
                }
            }
            for (route, &(key_from, slot)) in self.key_incoming[index].iter().enumerate() {
                let source_id = self.nodes[key_from].id;
                if let Some(old_route) = old.key_incoming[from]
                    .iter()
                    .position(|&(f, s)| s == slot && old.nodes[f].id == source_id)
                {
                    adopt_delay(
                        &mut self.key_delays[index][route],
                        &mut old.key_delays[from][old_route],
                    );
                }
            }
        }
        self.restore_rack_values();
        taken
    }

    /// Audition live MIDI when transport is stopped. Route synths through
    /// groups and master, but never play an audio clip or advance its clock.
    pub fn render_midi_frame(&mut self, project_frame: u64) -> StereoFrame {
        self.render_midi_frame_at(project_frame, project_frame)
    }

    pub(crate) fn render_midi_frame_at(
        &mut self,
        project_frame: u64,
        midi_frame: u64,
    ) -> StereoFrame {
        self.render_frame_scoped(project_frame, midi_frame, false, None)
    }

    fn render_frame_scoped(
        &mut self,
        project_frame: u64,
        midi_frame: u64,
        with_audio: bool,
        lender: Option<&[StereoFrame]>,
    ) -> StereoFrame {
        self.prepare_live_latency(1);
        self.scratch.fill(StereoFrame::ZERO);
        for &index in &self.topological_order {
            let node = &mut self.nodes[index];
            let (gate, lane_audio) = if let Some(session) = &mut node.session {
                if with_audio {
                    session.begin_block();
                    session.advance(
                        project_frame,
                        self.sample_rate,
                        &mut node.source,
                        &mut node.effects,
                        &mut node.midi_fx,
                    )
                } else {
                    (0.0, StereoFrame::ZERO)
                }
            } else {
                (1.0, StereoFrame::ZERO)
            };
            // Session events can enqueue generated MIDI at this frame, so
            // drain the chain after Session input and before sampling.
            node.process_midi_frame(midi_frame, self.sample_rate);
            let gate = if let Some(input) = self.midi_rack_inputs[index] {
                input.deliver(
                    &self.midi_rack_blocks[input.block],
                    node,
                    0,
                    self.sample_rate,
                ) * gate
            } else {
                gate
            };
            if let Source::RackMidi(source) = &mut node.source {
                let block = &mut self.midi_rack_blocks[self.midi_rack_block_indices[index]];
                block.clear();
                block.record(source, 0, gate);
            }
            // Live input monitors play while stopped too: an armed track is
            // heard as soon as it is armed, not only once the song runs.
            let suppress_arrangement = matches!(node.source, Source::ClipLane(_))
                && node
                    .session
                    .as_ref()
                    .is_some_and(crate::session::SessionLane::suppresses_arrangement_audio);
            let mut source = if (!suppress_arrangement && with_audio)
                || node.kind == NodeKind::MidiTrack
                || node.source.is_live_input()
            {
                // A source handed to the next graph plays there; its frames
                // come back from that graph during the swap's fade.
                match (lender, self.lend_to[index]) {
                    (Some(lender), to) if to != NONE => {
                        lender.get(to).copied().unwrap_or(StereoFrame::ZERO)
                    }
                    _ => {
                        node.source.begin_block();
                        node.source.sample(project_frame, self.sample_rate)
                    }
                }
            } else {
                StereoFrame::ZERO
            };
            if lender.is_none() || self.lend_to[index] == NONE {
                // A lent lane's audio is already in the lender's frame.
                source.add(lane_audio);
            }
            self.src_frame[index] = source;
            let monitor_input = source;
            let source = self.source_delays[index].process(source);
            node.effects.begin_block_at(project_frame);
            let mut result = self.scratch[index];
            result.add(source);
            let keys = &mut self.keys[index];
            let (pre_fx, post_fx) = node.effects.process_tapped(result, keys);
            node.observe_live_monitor(
                monitor_input,
                pre_fx,
                post_fx,
                self.pre_fx_out_index[index] != NO_KEY,
            );
            keys.frames = [StereoFrame::ZERO; KEY_SLOTS];
            let dry_pre_fx = pre_fx.scaled(gate);
            let pre_fx = dry_pre_fx;
            result = post_fx.scaled(gate);
            // Sidechain tap: post-effects, pre-fader, so a muted or quiet
            // key track still drives the compressor it keys.
            for &(destination, slot, route) in &self.key_outgoing[index] {
                let key = self.key_delays[destination][route].process(result);
                self.keys[destination].frames[slot].add(key);
            }
            // The same tap feeds pre-fader sends.
            let pre_fader = result;
            let (gain, pan) = node.fader_at(project_frame, node.gain, node.pan);
            let left_gain = gain * if pan > 0.0 { 1.0 - pan } else { 1.0 };
            let right_gain = gain * if pan < 0.0 { 1.0 + pan } else { 1.0 };
            result.left *= left_gain;
            result.right *= right_gain;
            if index == self.master {
                let dry = self.master_dry_delay.process(dry_pre_fx);
                self.master_dry_block[0] = StereoFrame {
                    left: dry.left * left_gain,
                    right: dry.right * right_gain,
                };
            }
            self.scratch[index] = result;
            self.node_energy[index] += f64::from(result.left) * f64::from(result.left)
                + f64::from(result.right) * f64::from(result.right);
            self.node_frames[index] += 1;
            let peak = result.left.abs().max(result.right.abs());
            if peak.is_finite() && peak > self.node_peaks[index] {
                self.node_peaks[index] = peak;
            }
            if peak >= 1.0 {
                self.node_clip_latched[index] = true;
            }
            for &edge_id in &self.outgoing[index] {
                let edge = &mut self.edges[edge_id];
                let input = match edge.tap {
                    RouteTap::DrumPad(pad) => drum_pad_output(&node.source, pad).scaled(gate),
                    RouteTap::PreFx => pre_fx,
                    RouteTap::PostFx => pre_fader,
                    RouteTap::PostMixer => result,
                };
                let gain = edge.gain_at(project_frame);
                let aligned = edge.delay.process(input.scaled(gain));
                let signal = edge.select_aligned_rack_branch(aligned);
                self.scratch[edge.destination].add(signal);
            }
        }
        self.scratch[self.master]
    }
}

fn drum_pad_output(source: &Source, pad: u8) -> StereoFrame {
    match source {
        Source::SoundFont { instrument } => instrument.drum_pad_output(pad),
        _ => StereoFrame::ZERO,
    }
}

fn matching_midi_fx(current: &NodeSpec, previous: &NodeSpec) -> bool {
    match (&current.midi_fx, &previous.midi_fx) {
        (Some(current), Some(previous)) => current.same_layout(previous),
        (None, None) => true,
        _ => false,
    }
}

/// `curve_flags` bits: the node's gain / pan come from its ramp curve.
const CURVE_GAIN: u8 = 1;
const CURVE_PAN: u8 = 2;

/// Raw pointers to one graph's per-node state for rendering a block, so
/// several threads can each render different nodes of the same level.
///
/// Ownership rule that makes this sound: while a job runs, a node index is
/// rendered by exactly one thread. That thread alone touches the node, its
/// incoming edges (each edge has one destination), its key and source delay
/// lines (`key_delays[index]`, `source_delays[index]`), its
/// Its output blocks, including the independent Drum Rack pad blocks, have
/// one writer and are read only by downstream levels. Everything else it reads (`incoming`, `key_incoming`,
/// `keys[..].connected`, MIDI links, other nodes' outputs) is either never written during
/// the job or was written by an earlier level that finished before this
/// level started (the caller orders levels with acquire/release).
#[derive(Clone, Copy)]
pub(crate) struct BlockJob {
    nodes: *mut NodeSpec,
    midi_rack_blocks: *mut MidiRackBlock,
    midi_rack_block_indices: *const usize,
    midi_rack_inputs: *const Option<MidiRackLink>,
    edges: *mut Edge,
    incoming: *const Vec<usize>,
    key_incoming: *const Vec<(usize, usize)>,
    key_delays: *mut Vec<DelayLine>,
    source_delays: *mut DelayLine,
    keys: *const KeyInputs,
    key_out_index: *const usize,
    node_out: *mut StereoFrame,
    key_out: *mut StereoFrame,
    pre_fx_out: *mut StereoFrame,
    pre_fx_out_index: *const usize,
    drum_outputs: *mut StereoFrame,
    drum_output_taps: *const Vec<(u8, usize)>,
    node_peaks: *mut f32,
    node_energy: *mut f64,
    node_frames: *mut u32,
    node_clip_latched: *mut bool,
    gain_curves: *const f32,
    pan_curves: *const f32,
    curve_flags: *const u8,
    master_dry_delay: *mut DelayLine,
    master_dry_out: *mut StereoFrame,
    sample_rate: u32,
    start: u64,
    midi_start: u64,
    len: usize,
    with_audio: bool,
}

// SAFETY: see the ownership rule on `BlockJob`; the pointed-to graph outlives
// every use because the render thread waits for all workers before it
// touches or swaps the graph again.
unsafe impl Send for BlockJob {}
// SAFETY: as above; shared access is limited to the read-only parts.
unsafe impl Sync for BlockJob {}

impl BlockJob {
    /// Render node `index` for this job's block.
    ///
    /// # Safety
    /// `index` must be a node of the job's graph, rendered by no other thread
    /// during this job, and every node it reads (its audio, key and MIDI sources)
    /// must have finished this block before the call (an earlier level).
    pub(crate) unsafe fn run_node(&self, index: usize) {
        // SAFETY (whole body): exclusive per the caller contract and the
        // ownership rule on `BlockJob`.
        unsafe {
            let node = &mut *self.nodes.add(index);
            let midi_input = *self.midi_rack_inputs.add(index);
            let midi_output = *self.midi_rack_block_indices.add(index);
            let incoming = &*self.incoming.add(index);
            let key_incoming = &*self.key_incoming.add(index);
            let key_delays = &mut *self.key_delays.add(index);
            let source_delay = &mut *self.source_delays.add(index);
            let connected = (*self.keys.add(index)).connected;
            let own_key = *self.key_out_index.add(index);
            let own_pre_fx = *self.pre_fx_out_index.add(index);
            let drum_taps = &*self.drum_output_taps.add(index);
            let base = index * MAX_BLOCK;
            let mut peak = *self.node_peaks.add(index);
            let mut energy = 0.0_f64;
            let flags = *self.curve_flags.add(index);
            node.effects.begin_block_at(self.start);
            node.source.begin_block();
            if let Some(session) = &mut node.session {
                session.begin_block();
            }
            if midi_output != NONE {
                (*self.midi_rack_blocks.add(midi_output)).clear();
            }
            for i in 0..self.len {
                let project_frame = self.start + i as u64;
                // Pull inputs in the order the frame path pushes them.
                let mut result = StereoFrame::ZERO;
                for &edge_id in incoming {
                    let edge = &mut *self.edges.add(edge_id);
                    let input = match edge.tap {
                        RouteTap::DrumPad(_) => {
                            *self.drum_outputs.add(edge.drum_output * MAX_BLOCK + i)
                        }
                        RouteTap::PreFx => {
                            let block = *self.pre_fx_out_index.add(edge.source);
                            *self.pre_fx_out.add(block * MAX_BLOCK + i)
                        }
                        RouteTap::PostFx => {
                            let block = *self.key_out_index.add(edge.source);
                            *self.key_out.add(block * MAX_BLOCK + i)
                        }
                        RouteTap::PostMixer => *self.node_out.add(edge.source * MAX_BLOCK + i),
                    };
                    let gain = edge.gain_at(project_frame);
                    let aligned = edge.delay.process_at(input.scaled(gain), i);
                    result.add(edge.select_aligned_rack_branch(aligned));
                }
                let (gate, lane_audio) = if let Some(session) = &mut node.session {
                    if self.with_audio {
                        session.advance(
                            project_frame,
                            self.sample_rate,
                            &mut node.source,
                            &mut node.effects,
                            &mut node.midi_fx,
                        )
                    } else {
                        (0.0, StereoFrame::ZERO)
                    }
                } else {
                    (1.0, StereoFrame::ZERO)
                };
                node.process_midi_frame(self.midi_start.saturating_add(i as u64), self.sample_rate);
                let gate = if let Some(input) = midi_input {
                    // This input is read only after its producer's level finished.
                    input.deliver(
                        &*self.midi_rack_blocks.add(input.block),
                        node,
                        i,
                        self.sample_rate,
                    ) * gate
                } else {
                    gate
                };
                if let Source::RackMidi(source) = &mut node.source {
                    (*self.midi_rack_blocks.add(midi_output)).record(source, i, gate);
                }
                // As in the frame path: armed inputs are heard while stopped.
                let suppress_arrangement = matches!(node.source, Source::ClipLane(_))
                    && node
                        .session
                        .as_ref()
                        .is_some_and(crate::session::SessionLane::suppresses_arrangement_audio);
                let mut source = if (!suppress_arrangement && self.with_audio)
                    || node.kind == NodeKind::MidiTrack
                    || node.source.is_live_input()
                {
                    node.source.sample(project_frame, self.sample_rate)
                } else {
                    StereoFrame::ZERO
                };
                for &(pad, output) in drum_taps {
                    *self.drum_outputs.add(output * MAX_BLOCK + i) =
                        drum_pad_output(&node.source, pad).scaled(gate);
                }
                source.add(lane_audio);
                result.add(source_delay.process_at(source, i));
                let mut keys = KeyInputs {
                    frames: [StereoFrame::ZERO; KEY_SLOTS],
                    connected,
                };
                for (route, &(from, slot)) in key_incoming.iter().enumerate() {
                    let block = *self.key_out_index.add(from);
                    let key = *self.key_out.add(block * MAX_BLOCK + i);
                    keys.frames[slot].add(key_delays[route].process_at(key, i));
                }
                let (pre_fx, post_fx) = node.effects.process_tapped(result, &keys);
                node.observe_live_monitor(source, pre_fx, post_fx, own_pre_fx != NO_KEY);
                let dry_pre_fx = pre_fx.scaled(gate);
                result = post_fx.scaled(gate);
                if own_pre_fx != NO_KEY {
                    *self.pre_fx_out.add(own_pre_fx * MAX_BLOCK + i) = dry_pre_fx;
                }
                if own_key != NO_KEY {
                    *self.key_out.add(own_key * MAX_BLOCK + i) = result;
                }
                // A running ramp gives this frame's gain and pan; the
                // product is the frame path's, so output is bit-identical.
                let gain = if flags & CURVE_GAIN != 0 {
                    *self.gain_curves.add(base + i)
                } else {
                    node.gain
                };
                let pan = if flags & CURVE_PAN != 0 {
                    *self.pan_curves.add(base + i)
                } else {
                    node.pan
                };
                let (gain, pan) = node.fader_at(project_frame, gain, pan);
                let left_gain = gain * if pan > 0.0 { 1.0 - pan } else { 1.0 };
                let right_gain = gain * if pan < 0.0 { 1.0 + pan } else { 1.0 };
                result.left *= left_gain;
                result.right *= right_gain;
                if node.kind == NodeKind::Master {
                    let dry = (*self.master_dry_delay).process_at(dry_pre_fx, i);
                    *self.master_dry_out.add(i) = StereoFrame {
                        left: dry.left * left_gain,
                        right: dry.right * right_gain,
                    };
                }
                *self.node_out.add(base + i) = result;
                energy += f64::from(result.left) * f64::from(result.left)
                    + f64::from(result.right) * f64::from(result.right);
                let frame_peak = result.left.abs().max(result.right.abs());
                if frame_peak.is_finite() && frame_peak > peak {
                    peak = frame_peak;
                }
            }
            *self.node_peaks.add(index) = peak;
            if peak >= 1.0 {
                *self.node_clip_latched.add(index) = true;
            }
            *self.node_energy.add(index) += energy;
            *self.node_frames.add(index) += self.len as u32;
        }
    }
}

pub struct GraphBuilder {
    rack_macros: Vec<device_rack::CompiledMacro>,
    rack_selectors: Vec<(u32, u32, device_rack::RackSelector)>,
    midi_rack_routes: Vec<(u32, u32, instrument_rack::MidiRackRoute)>,
    sample_rate: u32,
    plugin_transport: PluginTransportTimeline,
    modulation_timeline: Option<Arc<crate::beat_effects::RackTimeline>>,
    pending_timeline_error: Option<daw_core::TimeError>,
    nodes: Vec<NodeSpec>,
    routes: Vec<(Route, RouteTap)>,
    sidechains: Vec<(u32, u32, usize)>,
    master_output_pair: usize,
    hardware_outputs: Vec<(usize, u32)>,
}

impl GraphBuilder {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            rack_macros: Vec::new(),
            rack_selectors: Vec::new(),
            midi_rack_routes: Vec::new(),
            sample_rate,
            plugin_transport: PluginTransportTimeline::new(
                sample_rate,
                &TempoMap::default(),
                TimeSignature::default(),
            ),
            modulation_timeline: None,
            pending_timeline_error: None,
            nodes: Vec::new(),
            routes: Vec::new(),
            sidechains: Vec::new(),
            master_output_pair: 0,
            hardware_outputs: Vec::new(),
        }
    }

    /// Route the existing master to a zero-based stereo pair on live output.
    /// Offline render and capture taps still read the stereo master node.
    pub fn set_master_output_pair(&mut self, pair: usize) {
        self.master_output_pair = pair;
    }

    /// Mark a terminal bus as an auxiliary direct output. Multiple buses may
    /// feed the same physical pair, in graph-declaration order.
    pub fn add_hardware_output(&mut self, pair: usize, node: u32) {
        self.hardware_outputs.push((pair, node));
    }

    /// Add a node. The built-in effects' own delay (LIMITER lookahead,
    /// SATURATOR oversampling) joins its reported latency here, so PDC
    /// aligns it like a plug-in's.
    pub fn add_node(&mut self, mut node: NodeSpec) -> &mut Self {
        node.latency_samples += node.effects.latency_samples();
        self.nodes.push(node);
        self
    }

    /// Compile the project's tempo/signature map for live plug-in transport.
    pub fn plugin_transport(
        &mut self,
        tempo_map: &TempoMap,
        time_signature: TimeSignature,
    ) -> &mut Self {
        self.plugin_transport =
            PluginTransportTimeline::new(self.sample_rate, tempo_map, time_signature);
        self.modulation_timeline = match crate::beat_effects::RackTimeline::new(
            tempo_map,
            self.sample_rate,
            time_signature,
            &[],
        ) {
            Ok(timeline) => {
                self.pending_timeline_error = None;
                Some(Arc::new(timeline))
            }
            Err(error) => {
                self.pending_timeline_error = Some(error);
                None
            }
        };
        self
    }

    /// Compile the project's tempo/signature map for plug-in transport and the metronome.
    /// Returns an error if the modulation timeline cannot be constructed.
    pub fn project_timeline(
        &mut self,
        tempo_map: &TempoMap,
        time_signature: TimeSignature,
        meters: &[(u32, TimeSignature)],
    ) -> Result<Source, daw_core::TimeError> {
        self.plugin_transport = PluginTransportTimeline::with_meter_changes(
            self.sample_rate,
            tempo_map,
            time_signature,
            meters,
        );
        match crate::beat_effects::RackTimeline::new(
            tempo_map,
            self.sample_rate,
            time_signature,
            meters,
        ) {
            Ok(timeline) => {
                self.pending_timeline_error = None;
                self.modulation_timeline = Some(Arc::new(timeline));
            }
            Err(error) => {
                self.pending_timeline_error = Some(error);
                self.modulation_timeline = None;
                return Err(error);
            }
        }
        if meters.is_empty() && tempo_map.changes().count() == 1 {
            return Ok(Source::Metronome {
                bpm: tempo_map
                    .tempo_at(daw_core::MusicalTime::ZERO)
                    .map_or(120.0, |tempo| tempo.bpm()),
                beats_per_bar: time_signature.numerator,
                beat_denominator: time_signature.denominator,
            });
        }
        Ok(Source::TimelineMetronome {
            timeline: self.plugin_transport.clone(),
            click: (0, 0, false),
        })
    }

    pub fn route(&mut self, from: u32, to: u32, gain: f32) -> &mut Self {
        self.routes.push((
            Route {
                from,
                to,
                gain,
                pre_fader: false,
            },
            RouteTap::PostMixer,
        ));
        self
    }

    /// Route one Drum Rack pad to a mixer bus, bypassing the source track's
    /// inserts and fader. Identity is the source node and zero-based pad slot.
    ///
    /// The destination strip owns the live fader, mute, pan and automation.
    /// The source mixer updates audibility through the source/pad command. Ordinary send commands are
    /// addressed only by a node pair, so they never alter pad outputs, even
    /// when a send and a pad both feed the same bus.
    pub fn route_drum_pad(&mut self, from: u32, pad: u8, to: u32, gain: f32) -> &mut Self {
        self.routes.push((
            Route {
                from,
                to,
                gain,
                pre_fader: false,
            },
            RouteTap::DrumPad(pad),
        ));
        self
    }

    /// Route `from`'s post-effects, pre-fader signal (the sidechain tap) to
    /// `to`: a pre-fader send. The source's fader and pan do not touch it.
    pub fn route_pre_fader(&mut self, from: u32, to: u32, gain: f32) -> &mut Self {
        self.routes.push((
            Route {
                from,
                to,
                gain,
                pre_fader: true,
            },
            RouteTap::PostFx,
        ));
        self
    }

    /// Route the channel signal before inserts. For a MIDI channel with a
    /// plug-in instrument this is the instrument's audio output.
    pub fn route_pre_fx(&mut self, from: u32, to: u32) -> &mut Self {
        self.route_pre_fx_gain(from, to, 1.0)
    }

    /// [`Self::route_pre_fx`] with a starting gain that `SetRouteGain` moves.
    pub fn route_pre_fx_gain(&mut self, from: u32, to: u32, gain: f32) -> &mut Self {
        self.routes.push((
            Route {
                from,
                to,
                gain,
                pre_fader: false,
            },
            RouteTap::PreFx,
        ));
        self
    }

    /// Key the first sidechain-enabled compressor slot (effect position 0)
    /// of node `to` from node `from`. See [`Self::sidechain_slot`].
    pub fn sidechain(&mut self, from: u32, to: u32) -> &mut Self {
        self.sidechain_slot(from, to, 0)
    }

    /// Route `from`'s post-effects, pre-fader signal into key slot `slot`
    /// (the compressor's position in the effect list) of node `to`. Keys are
    /// not audio routes: they never reach the mix, but they do order the
    /// graph (the key source renders first) and take part in cycle checks.
    /// Several sources into the same slot are summed.
    pub fn sidechain_slot(&mut self, from: u32, to: u32, slot: usize) -> &mut Self {
        self.sidechains.push((from, to, slot));
        self
    }

    pub fn build(mut self) -> Result<AudioGraph, GraphError> {
        if let Some(error) = self.pending_timeline_error {
            return Err(GraphError::InvalidTimeline(error));
        }
        if let Some(timeline) = &self.modulation_timeline {
            for node in &mut self.nodes {
                node.effects.set_modulation_timeline(Arc::clone(timeline));
            }
        }
        for node in &mut self.nodes {
            if node
                .session
                .as_ref()
                .is_some_and(crate::session::SessionLane::has_blocking_media)
            {
                return Err(GraphError::BlockingSessionMedia(node.id));
            }
            if node.state_key == 0 {
                node.state_key = node.source.derived_state_key();
            }
            // A Session lane carries over only when its instrument and every
            // clip it holds are unchanged.
            if let Some(lane) = &node.session
                && node.state_key != STATE_KEY_NEVER
            {
                let (source, content) = (node.state_key, lane.content_key());
                node.state_key = hash_key(|h| {
                    use std::hash::Hash;
                    source.hash(h);
                    content.hash(h);
                });
            }
        }
        let count = self.nodes.len();
        if self.sample_rate == 0 {
            return Err(GraphError::InvalidSampleRate);
        }
        if count > MAX_NODES {
            return Err(GraphError::TooManyNodes);
        }
        let masters = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.kind == NodeKind::Master)
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        let master = match masters.as_slice() {
            [] => return Err(GraphError::MissingMaster),
            [index] => *index,
            _ => return Err(GraphError::MultipleMasters),
        };
        for (i, node) in self.nodes.iter().enumerate() {
            if self.nodes[..i]
                .iter()
                .any(|existing| existing.id == node.id)
            {
                return Err(GraphError::DuplicateId(node.id));
            }
            if node.latency_samples > MAX_DELAY_SAMPLES {
                return Err(GraphError::ExcessiveLatency);
            }
            if !node.gain.is_finite() || !node.pan.is_finite() {
                return Err(GraphError::NonFiniteParameter);
            }
            if node.kind == NodeKind::Master && i != master {
                return Err(GraphError::MultipleMasters);
            }
        }

        if self.master_output_pair >= MAX_OUTPUT_PAIRS {
            return Err(GraphError::InvalidRoute);
        }
        let mut hardware_outputs = self
            .hardware_outputs
            .iter()
            .map(|&(pair, id)| {
                let index = self
                    .nodes
                    .iter()
                    .position(|node| node.id == id)
                    .filter(|&node| node != master && pair < MAX_OUTPUT_PAIRS)
                    .ok_or(GraphError::InvalidRoute)?;
                Ok((pair, index))
            })
            .collect::<Result<Vec<_>, _>>()?;
        hardware_outputs.sort_by_key(|&(pair, _)| pair);
        if hardware_outputs
            .iter()
            .enumerate()
            .any(|(index, &(_, node))| {
                hardware_outputs[..index]
                    .iter()
                    .any(|&(_, previous)| previous == node)
            })
        {
            return Err(GraphError::InvalidRoute);
        }

        let mut degrees = vec![0_usize; count];
        let mut outgoing = vec![Vec::<usize>::new(); count];
        let mut routes = Vec::new();
        let mut drum_masks = vec![0_u64; count];
        for (route, tap) in self.routes {
            if !route.gain.is_finite() {
                return Err(GraphError::NonFiniteParameter);
            }
            let a = self
                .nodes
                .iter()
                .position(|n| n.id == route.from)
                .ok_or(GraphError::InvalidRoute)?;
            let b = self
                .nodes
                .iter()
                .position(|n| n.id == route.to)
                .ok_or(GraphError::InvalidRoute)?;
            if a == b
                || a == master
                || self.nodes[b].kind == NodeKind::AudioTrack
                || self.nodes[b].kind == NodeKind::MidiTrack
            {
                return Err(GraphError::InvalidRoute);
            }
            if let RouteTap::DrumPad(pad) = tap {
                let bit = 1_u64
                    .checked_shl(u32::from(pad))
                    .ok_or(GraphError::InvalidRoute)?;
                if self.nodes[a].kind != NodeKind::MidiTrack || drum_masks[a] & bit != 0 {
                    return Err(GraphError::InvalidRoute);
                }
                drum_masks[a] |= bit;
            }
            degrees[b] += 1;
            outgoing[a].push(routes.len());
            routes.push((a, b, route.gain, tap));
        }
        for (node, mask) in self.nodes.iter_mut().zip(drum_masks) {
            if mask == 0 {
                continue;
            }
            if let Source::SoundFont { instrument } = &mut node.source
                && instrument.configure_drum_pad_outputs(mask)
            {
                continue;
            }
            return Err(GraphError::InvalidRoute);
        }
        let mut key_pairs = vec![Vec::<(usize, usize)>::new(); count];
        let mut keys = vec![KeyInputs::default(); count];
        for (from, to, slot) in self.sidechains {
            let a = self
                .nodes
                .iter()
                .position(|n| n.id == from)
                .ok_or(GraphError::InvalidSidechain)?;
            let b = self
                .nodes
                .iter()
                .position(|n| n.id == to)
                .ok_or(GraphError::InvalidSidechain)?;
            if a == b || slot >= KEY_SLOTS {
                return Err(GraphError::InvalidSidechain);
            }
            if key_pairs[a].contains(&(b, slot)) {
                continue;
            }
            degrees[b] += 1;
            key_pairs[a].push((b, slot));
            keys[b].connected |= 1u16 << slot;
        }
        let mut midi_rack_blocks = Vec::new();
        let midi_rack_block_indices: Vec<_> = self
            .nodes
            .iter()
            .map(|node| {
                if matches!(node.source, Source::RackMidi(_)) {
                    let index = midi_rack_blocks.len();
                    midi_rack_blocks.push(MidiRackBlock::new());
                    index
                } else {
                    NONE
                }
            })
            .collect();
        let mut midi_rack_inputs = vec![None; count];
        let mut midi_rack_children = vec![Vec::new(); count];
        let mut midi_rack_leaves = vec![Vec::new(); count];
        for (from, to, route) in self.midi_rack_routes {
            let a = self
                .nodes
                .iter()
                .position(|node| node.id == from)
                .ok_or(GraphError::InvalidRackMidiRoute)?;
            let b = self
                .nodes
                .iter()
                .position(|node| node.id == to)
                .ok_or(GraphError::InvalidRackMidiRoute)?;
            let block = midi_rack_block_indices[a];
            if block == NONE || a == b || midi_rack_inputs[b].is_some() {
                return Err(GraphError::InvalidRackMidiRoute);
            }
            midi_rack_inputs[b] = Some(MidiRackLink {
                from: a,
                block,
                route,
            });
            midi_rack_children[a].push(b);
            if matches!(route, instrument_rack::MidiRackRoute::Instrument(_)) {
                midi_rack_leaves[a].push(b);
            }
            degrees[b] += 1;
        }

        // Kahn's DAG ordering, deterministic based on user node insertion order.
        let mut queue = std::collections::VecDeque::new();
        for (i, &degree) in degrees.iter().enumerate() {
            if degree == 0 {
                queue.push_back(i);
            }
        }
        let mut order = Vec::with_capacity(count);
        while let Some(a) = queue.pop_front() {
            order.push(a);
            let audio = outgoing[a].iter().map(|&edge| routes[edge].1);
            let key = key_pairs[a].iter().map(|&(b, _)| b);
            for b in audio
                .chain(key)
                .chain(midi_rack_children[a].iter().copied())
            {
                degrees[b] -= 1;
                if degrees[b] == 0 {
                    queue.push_back(b);
                }
            }
        }
        if order.len() != count {
            return Err(GraphError::RoutingCycle);
        }

        // Longest path through the DAG including each node's *declared* DSP
        // latency. A node's input is aligned to its slowest audio input or
        // sidechain key; `audio_input` is the audio-only part, so a node keyed
        // from a slower track delays its own source to meet the key.
        let mut arrival = vec![0_usize; count];
        let mut input = vec![0_usize; count];
        let mut audio_input = vec![0_usize; count];
        for &a in &order {
            arrival[a] = input[a]
                .checked_add(self.nodes[a].latency_samples)
                .ok_or(GraphError::ExcessiveLatency)?;
            if arrival[a] > MAX_DELAY_SAMPLES {
                return Err(GraphError::ExcessiveLatency);
            }
            for &edge_index in &outgoing[a] {
                let (_, b, _, tap) = routes[edge_index];
                let latency = match tap {
                    RouteTap::DrumPad(_) => 0,
                    RouteTap::PreFx => input[a] + self.nodes[a].effects.input_instrument_latency(),
                    _ => arrival[a],
                };
                input[b] = input[b].max(latency);
                audio_input[b] = audio_input[b].max(latency);
            }
            for &(b, _) in &key_pairs[a] {
                input[b] = input[b].max(arrival[a]);
            }
        }
        let mut source_delays: Vec<_> = (0..count)
            .map(|node| DelayLine::new(input[node] - audio_input[node]))
            .collect();
        // Each destination is aligned to the slowest incoming path.
        let mut edges = Vec::with_capacity(routes.len());
        let mut rack_selectors: std::collections::HashMap<_, _> = self
            .rack_selectors
            .into_iter()
            .map(|(from, to, selector)| ((from, to), selector))
            .collect();
        let mut drum_output_taps = vec![Vec::new(); count];
        let mut drum_output_count = 0;
        for (a, b, gain, tap) in routes {
            let destination_input_latency = arrival[b]
                .checked_sub(self.nodes[b].latency_samples)
                .ok_or(GraphError::ExcessiveLatency)?;
            let latency = match tap {
                RouteTap::DrumPad(_) => 0,
                RouteTap::PreFx => input[a] + self.nodes[a].effects.input_instrument_latency(),
                _ => arrival[a],
            };
            let compensation = destination_input_latency.saturating_sub(latency);
            if compensation > MAX_DELAY_SAMPLES {
                return Err(GraphError::ExcessiveLatency);
            }
            let drum_output = if let RouteTap::DrumPad(pad) = tap {
                let index = drum_output_count;
                drum_output_count += 1;
                drum_output_taps[a].push((pad, index));
                index
            } else {
                NONE
            };
            edges.push(Edge {
                source: a,
                destination: b,
                gain,
                target: gain,
                ramp_step: 0.0,
                ramp_remaining: 0,
                curve: None,
                gated: false,
                rack_selector: rack_selectors.remove(&(self.nodes[a].id, self.nodes[b].id)),
                session_send_audible: true,
                session_send: None,
                tap,
                drum_output,
                delay: DelayLine::new(compensation),
            });
        }

        // Pull lists for block rendering, in the frame path's summing order
        // (source topological position, then route order).
        let mut position = vec![0_usize; count];
        for (pos, &node) in order.iter().enumerate() {
            position[node] = pos;
        }
        let mut incoming = vec![Vec::<usize>::new(); count];
        for (id, edge) in edges.iter().enumerate() {
            incoming[edge.destination].push(id);
        }
        for list in &mut incoming {
            list.sort_by_key(|&id| (position[edges[id].source], id));
        }
        let mut key_incoming = vec![Vec::<(usize, usize)>::new(); count];
        let mut key_out_index = vec![NO_KEY; count];
        let mut key_sources = 0;
        let mut pre_fx_out_index = vec![NO_KEY; count];
        let mut pre_fx_sources = 0;
        for (from, list) in key_pairs.iter().enumerate() {
            // Pre-fader sends read the same post-effects, pre-fader block.
            let taps = || outgoing[from].iter().map(|&edge| edges[edge].tap);
            if taps().any(|tap| tap == RouteTap::PreFx) {
                pre_fx_out_index[from] = pre_fx_sources;
                pre_fx_sources += 1;
            }
            let pre_fader_source = taps().any(|tap| tap == RouteTap::PostFx);
            if !list.is_empty() || pre_fader_source {
                key_out_index[from] = key_sources;
                key_sources += 1;
            }
            for &(to, slot) in list {
                key_incoming[to].push((from, slot));
            }
        }
        for list in &mut key_incoming {
            list.sort_by_key(|&(from, _)| position[from]);
        }
        // Each key waits until the destination's input catches up with it.
        let mut key_delays: Vec<Vec<DelayLine>> = key_incoming
            .iter()
            .enumerate()
            .map(|(to, list)| {
                list.iter()
                    .map(|&(from, _)| DelayLine::new(input[to] - arrival[from]))
                    .collect()
            })
            .collect();
        let key_outgoing: Vec<Vec<(usize, usize, usize)>> = key_pairs
            .iter()
            .enumerate()
            .map(|(from, list)| {
                list.iter()
                    .map(|&(to, slot)| {
                        let route = key_incoming[to]
                            .iter()
                            .position(|&entry| entry == (from, slot))
                            .expect("every key pair is listed at its destination");
                        (to, slot, route)
                    })
                    .collect()
            })
            .collect();
        let mut depth = vec![0_usize; count];
        for &node in &order {
            let from_edges = incoming[node].iter().map(|&id| edges[id].source);
            let from_keys = key_incoming[node].iter().map(|&(from, _)| from);
            depth[node] = from_edges
                .chain(from_keys)
                .chain(midi_rack_inputs[node].iter().map(|input| input.from))
                .map(|from| depth[from] + 1)
                .max()
                .unwrap_or(0);
        }
        let mut levels = vec![Vec::new(); depth.iter().copied().max().unwrap_or(0) + 1];
        for &node in &order {
            levels[depth[node]].push(node);
        }
        let has_blocking_media = self.nodes.iter().any(|node| {
            node.source.has_blocking_media()
                || node
                    .session
                    .as_ref()
                    .is_some_and(|lane| lane.offline_media().next().is_some())
        });
        let hardware_latency = hardware_outputs
            .iter()
            .map(|&(_, node)| arrival[node])
            .fold(arrival[master], usize::max);
        let mut hardware_output_delays: Vec<_> = hardware_outputs
            .iter()
            .map(|&(_, node)| DelayLine::new(hardware_latency - arrival[node]))
            .collect();
        let mut hardware_master_delay = DelayLine::new(hardware_latency - arrival[master]);
        let live_nodes: Vec<_> = self
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(index, node)| node.effects.has_live().then_some(index))
            .collect();
        // The dry tap is taken after any input instrument, but before all
        // effects, including live insert bridges and their declared latency.
        let master_dry_latency = arrival[master]
            .saturating_sub(input[master] + self.nodes[master].effects.input_instrument_latency());
        let mut master_dry_delay = DelayLine::new(master_dry_latency);
        let mut timings = Vec::new();
        if !live_nodes.is_empty() {
            // Long device callbacks can lengthen every bridge after this
            // build, and bridges in series add up.
            let growth: usize = live_nodes
                .iter()
                .map(|&index| self.nodes[index].effects.live_count())
                .sum::<usize>()
                * crate::live_plugin::MAX_BRIDGE_PADDING;
            let history =
                pdc::history_capacity(arrival.iter().copied().max().unwrap_or(0) + growth);
            let mut variable_input = vec![false; count];
            let mut variable_output = vec![false; count];
            let mut variable_pre_fx = vec![false; count];
            for &index in &order {
                let variable_audio = incoming[index].iter().any(|&id| {
                    let edge = &edges[id];
                    match edge.tap {
                        RouteTap::DrumPad(_) => false,
                        RouteTap::PreFx => variable_pre_fx[edge.source],
                        _ => variable_output[edge.source],
                    }
                });
                variable_input[index] = variable_audio
                    || key_incoming[index]
                        .iter()
                        .any(|&(from, _)| variable_output[from]);
                variable_output[index] =
                    variable_input[index] || self.nodes[index].effects.has_live();
                variable_pre_fx[index] = variable_input[index]
                    || (self.nodes[index].effects.has_live()
                        && self.nodes[index].effects.input_instrument_latency() != 0);
                if variable_input[index] {
                    for &id in &incoming[index] {
                        edges[id].delay.reserve_history(history);
                    }
                    for delay in &mut key_delays[index] {
                        delay.reserve_history(history);
                    }
                    if !key_incoming[index].is_empty() {
                        source_delays[index].reserve_history(history);
                    }
                }
            }
            if variable_pre_fx[master] || variable_output[master] {
                master_dry_delay.reserve_history(history);
            }
            if !hardware_outputs.is_empty()
                && (variable_output[master]
                    || hardware_outputs
                        .iter()
                        .any(|&(_, node)| variable_output[node]))
            {
                hardware_master_delay.reserve_history(history);
                for delay in &mut hardware_output_delays {
                    delay.reserve_history(history);
                }
            }

            timings = self
                .nodes
                .iter_mut()
                .enumerate()
                .map(|(index, node)| {
                    pdc::NodeTiming::new(
                        node,
                        input[index],
                        arrival[index],
                        variable_input[index],
                        variable_pre_fx[index],
                        variable_output[index],
                        history,
                    )
                })
                .collect();
        }
        // A native Flanger changes declared latency only on graph replacement.
        // Bound each competing audio route by the largest possible opposing
        // arrival minus its own smallest arrival, independent of the current
        // Flanger modes. Compatible graphs therefore prepare equal capacity
        // instead of growing a dormant ring during a normal/through-zero edit.
        let native_bounds: Vec<_> = self
            .nodes
            .iter()
            .map(|node| node.effects.flanger_latency_bounds(self.sample_rate))
            .collect();
        if native_bounds.iter().any(|&(_, maximum)| maximum != 0) {
            let mut min_input = vec![0_usize; count];
            let mut max_input = vec![0_usize; count];
            let mut min_output = vec![0_usize; count];
            let mut max_output = vec![0_usize; count];
            for &index in &order {
                let route_bounds = |edge: &Edge| match edge.tap {
                    RouteTap::DrumPad(_) => (0, 0),
                    RouteTap::PreFx => {
                        let instrument = self.nodes[edge.source].effects.input_instrument_latency();
                        (
                            min_input[edge.source].saturating_add(instrument),
                            max_input[edge.source].saturating_add(instrument),
                        )
                    }
                    _ => (min_output[edge.source], max_output[edge.source]),
                };
                let (audio_min, audio_max, variable_audio) = incoming[index].iter().fold(
                    (0_usize, 0_usize, false),
                    |(lo, hi, variable), &id| {
                        let (a, b) = route_bounds(&edges[id]);
                        (lo.max(a), hi.max(b), variable || a != b)
                    },
                );
                let (key_min, key_max) = key_incoming[index]
                    .iter()
                    .fold((0_usize, 0_usize), |(lo, hi), &(from, _)| {
                        (lo.max(min_output[from]), hi.max(max_output[from]))
                    });
                if incoming[index].len() > 1 && variable_audio {
                    for &id in &incoming[index] {
                        let own_min = route_bounds(&edges[id]).0;
                        let rival_max = incoming[index]
                            .iter()
                            .filter(|&&other| other != id)
                            .map(|&other| route_bounds(&edges[other]).1)
                            .fold(key_max, usize::max);
                        let maximum = rival_max.saturating_sub(own_min);
                        if maximum != 0 {
                            edges[id].delay.reserve_native_history(maximum);
                        }
                    }
                }
                min_input[index] = audio_min.max(key_min);
                max_input[index] = audio_max.max(key_max);
                let (active, maximum) = native_bounds[index];
                let fixed = self.nodes[index].latency_samples.saturating_sub(active);
                min_output[index] = min_input[index].saturating_add(fixed);
                max_output[index] = max_input[index]
                    .saturating_add(fixed)
                    .saturating_add(maximum);
            }
        }
        let mut session_curve_nodes = Vec::new();
        let mut session_curve_capacity = 0;
        for (index, node) in self.nodes.iter().enumerate() {
            let capacity = node
                .session
                .as_ref()
                .map_or(0, crate::session::SessionLane::envelope_capacity);
            if capacity > 0 {
                session_curve_nodes.push(index);
                session_curve_capacity += capacity;
            }
        }
        let mut graph = AudioGraph {
            rack_macros: self.rack_macros,
            spatial_reservation: 0,
            midi_rack_inputs,
            midi_rack_blocks,
            midi_rack_block_indices,
            midi_rack_leaves,
            midi_rack_adoption: vec![true; count],
            session_curve_nodes,
            session_mix_trace: None,
            session_curve_actions: Vec::with_capacity(session_curve_capacity),
            has_blocking_media,
            media_underruns: None,
            sample_rate: self.sample_rate,
            plugin_transport: self.plugin_transport,
            scratch: vec![StereoFrame::ZERO; count],
            node_out: vec![StereoFrame::ZERO; count * MAX_BLOCK],
            key_out: vec![StereoFrame::ZERO; key_sources * MAX_BLOCK],
            pre_fx_out: vec![StereoFrame::ZERO; pre_fx_sources * MAX_BLOCK],
            pre_fx_out_index,
            node_tap: None,
            node_tap_read: Default::default(),
            drum_outputs: vec![StereoFrame::ZERO; drum_output_count * MAX_BLOCK],
            drum_output_taps,
            output_latency: arrival,
            timings,
            live_nodes,
            timing_clock: MAX_DELAY_SAMPLES + 1,
            timing_active: false,
            export_input_latency: None,
            master_latency_curve: [0; MAX_BLOCK],
            excessive_live_latency: false,
            gain_curves: vec![0.0; count * MAX_BLOCK],
            pan_curves: vec![0.0; count * MAX_BLOCK],
            curve_flags: vec![0; count],
            curves_set: false,
            key_out_index,
            incoming,
            key_incoming,
            levels,
            node_peaks: vec![0.0; count],
            node_energy: vec![0.0; count],
            node_frames: vec![0; count],
            node_clip_latched: vec![false; count],
            nodes: self.nodes,
            edges,
            outgoing,
            key_outgoing,
            key_delays,
            source_delays,
            keys,
            topological_order: order,
            master,
            master_output_pair: self.master_output_pair,
            hardware_outputs,
            hardware_master_delay,
            hardware_output_delays,
            master_dry_delay,
            master_dry_block: vec![StereoFrame::ZERO; MAX_BLOCK],
            live_swap: None,
            live_arrangement_loop: None,
            sequencer: None,
            previous_index: vec![NONE; count],
            inherit_source: vec![false; count],
            inherited: vec![false; count],
            lend_to: vec![NONE; count],
            src_frame: vec![StereoFrame::ZERO; count],
        };
        graph.restore_rack_values();
        Ok(graph)
    }
}

#[cfg(test)]
mod native_compensation_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp_clip(start: u64, end: u64, offset: u64) -> LaneClip {
        LaneClip {
            frames: (0..64)
                .map(|i| StereoFrame {
                    left: i as f32,
                    right: -(i as f32),
                })
                .collect::<Vec<_>>()
                .into(),
            start_frame: start,
            end_frame: end,
            source_offset_frames: offset,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 4,
            play: ClipPlayback::NORMAL,
            crossfade_frames: 0,
            crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
        }
    }

    fn trimmed(clip: &LaneClip) -> Source {
        Source::TrimmedSamples {
            frames: std::sync::Arc::clone(&clip.frames),
            start_frame: clip.start_frame,
            end_frame: clip.end_frame,
            source_offset_frames: clip.source_offset_frames,
            gain: clip.gain,
            fade_in_frames: clip.fade_in_frames,
            fade_out_frames: clip.fade_out_frames,
            play: ClipPlayback::NORMAL,
        }
    }

    fn sine_frames(count: usize, cycles_per_frame: f64) -> std::sync::Arc<[StereoFrame]> {
        (0..count)
            .map(|i| {
                let v = (std::f64::consts::TAU * cycles_per_frame * i as f64).sin() as f32 * 0.8;
                StereoFrame { left: v, right: -v }
            })
            .collect::<Vec<_>>()
            .into()
    }

    fn lane_clip(
        frames: &std::sync::Arc<[StereoFrame]>,
        length: u64,
        play: ClipPlayback,
    ) -> Source {
        Source::clip_lane(vec![LaneClip {
            frames: std::sync::Arc::clone(frames),
            start_frame: 0,
            end_frame: length,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            play,
            crossfade_frames: 0,
            crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
        }])
    }

    #[test]
    fn meter_only_update_replaces_transport_at_the_current_frame() {
        let map = TempoMap::default();
        let meter = daw_core::TimeSignature::new(7, 8).unwrap();
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::master(1));
        let (mut control, mut render) = crate::create_engine(builder.build().unwrap());
        control.immediate(crate::EngineCommand::Play).unwrap();
        render.process_interleaved(&mut [0.0; 524], 2);
        let at = render.project_frame();
        let before = render.graph().plugin_transport.at(at, true, false, None);
        let update =
            crate::session::SessionSceneClockUpdate::for_meter(&map, 48_000, meter, &[]).unwrap();
        control.schedule_session_scene(update).unwrap();
        render.process_interleaved(&mut [0.0; 516], 2);
        let after = render.graph().plugin_transport.at(at, true, false, None);
        assert_eq!(
            (
                after.time_signature_numerator,
                after.time_signature_denominator
            ),
            (7, 8)
        );
        assert_eq!(before.tempo, after.tempo);
        assert_eq!(before.song_pos_beats, after.song_pos_beats);
        assert_eq!(render.project_frame(), at + 258);
    }

    #[test]
    fn timeline_metronome_accents_the_seven_eight_bar_and_uses_ramp_beats_after_seek() {
        use daw_core::{MusicalTime, PPQ, Tempo};
        let mut map = TempoMap::new(Tempo::from_bpm(100.0).unwrap());
        map.insert(
            MusicalTime::from_ticks(8 * PPQ),
            Tempo::from_bpm(140.0).unwrap(),
        )
        .unwrap();
        map.set_ramp(MusicalTime::ZERO, true);
        let mut builder = GraphBuilder::new(48_000);
        let mut click = builder
            .project_timeline(
                &map,
                TimeSignature::default(),
                &[(1, TimeSignature::new(7, 8).unwrap())],
            )
            .expect("project timeline must compile for the metronome");
        for (tick, accent) in [
            (4 * PPQ, true),
            (4 * PPQ + PPQ / 2, false),
            (4 * PPQ + 3 * PPQ, false),
            (4 * PPQ + 7 * PPQ / 2, true),
        ] {
            let frame = map
                .sample_frame_at(MusicalTime::from_ticks(tick), 48_000)
                .unwrap();
            assert_eq!(click.sample(frame - 1, 48_000), StereoFrame::ZERO);
            assert_eq!(
                click.sample(frame + 4, 48_000),
                metronome_sample(4, 48_000, accent)
            );
        }
        let frame = map
            .sample_frame_at(MusicalTime::from_ticks(4 * PPQ), 48_000)
            .unwrap();
        assert_eq!(
            click.sample(frame + 5, 48_000),
            metronome_sample(5, 48_000, true)
        );
        builder
            .add_node(NodeSpec::audio(1, click))
            .add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        let graph = builder.build().unwrap();
        let transport = graph.plugin_transport.at(frame, true, false, None);
        assert_eq!(
            (
                transport.time_signature_numerator,
                transport.time_signature_denominator
            ),
            (7, 8)
        );
        assert_eq!(transport.bar_number, 1);
        assert!((transport.tempo - 120.0).abs() < 0.001);
    }

    #[test]
    fn reversed_clip_renders_the_time_reversed_source_exactly() {
        let frames = sine_frames(1000, 0.0123);
        let mut source = lane_clip(&frames, 1000, ClipPlayback::new(true, 1.0));
        for position in 0..1000u64 {
            let expected = frames[999 - position as usize];
            assert_eq!(
                source.sample(position, 48_000),
                expected,
                "frame {position}"
            );
        }
        assert_eq!(source.sample(1000, 48_000), StereoFrame::ZERO);
    }

    #[test]
    fn reversed_trimmed_clip_reverses_only_the_visible_region() {
        let frames = sine_frames(1000, 0.0123);
        let mut source = Source::TrimmedSamples {
            frames: std::sync::Arc::clone(&frames),
            start_frame: 100,
            end_frame: 400,
            source_offset_frames: 250,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            play: ClipPlayback::new(true, 1.0),
        };
        for position in 100..400u64 {
            let expected = frames[250 + 299 - (position - 100) as usize];
            assert_eq!(source.sample(position, 48_000), expected);
        }
    }

    #[test]
    fn reversed_fades_apply_in_timeline_direction() {
        let frames: std::sync::Arc<[StereoFrame]> = vec![
            StereoFrame {
                left: 1.0,
                right: 1.0
            };
            200
        ]
        .into();
        let mut source = Source::TrimmedSamples {
            frames,
            start_frame: 0,
            end_frame: 200,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 100,
            fade_out_frames: 0,
            play: ClipPlayback::new(true, 1.0),
        };
        assert_eq!(source.sample(0, 48_000).left, 0.0);
        assert!((source.sample(50, 48_000).left - 0.5).abs() < 1e-6);
        assert_eq!(source.sample(150, 48_000).left, 1.0);
    }

    fn pitched_error_db(semitones: f64, cycles_per_frame: f64) -> f64 {
        let rate = 2.0_f64.powf(semitones / 12.0);
        let frames = sine_frames(4800, cycles_per_frame);
        let length = (4800.0 / rate) as u64;
        let mut source = lane_clip(&frames, length, ClipPlayback::new(false, rate));
        let (mut err, mut sig) = (0.0_f64, 0.0_f64);
        // Skip the interpolator's edge taps at both ends.
        for position in 4..length - 4 {
            let ideal =
                (std::f64::consts::TAU * cycles_per_frame * rate * position as f64).sin() * 0.8;
            let got = f64::from(source.sample(position, 48_000).left);
            err += (got - ideal).powi(2);
            sig += ideal.powi(2);
        }
        10.0 * (err / sig).log10()
    }

    #[test]
    fn repitch_plus_and_minus_an_octave_match_an_ideal_resample() {
        assert!(pitched_error_db(12.0, 0.004) < -60.0, "+12 st");
        assert!(pitched_error_db(-12.0, 0.004) < -60.0, "-12 st");
        assert!(pitched_error_db(7.0, 0.004) < -60.0, "+7 st");
        assert!(pitched_error_db(0.25, 0.004) < -60.0, "+25 cents");
    }

    #[test]
    fn repitch_changes_how_much_source_a_clip_consumes() {
        // +12 st: the source ends after half the timeline length.
        let frames = sine_frames(1000, 0.01);
        let mut up = lane_clip(&frames, 1000, ClipPlayback::new(false, 2.0));
        assert!(up.sample(100, 48_000).left.abs() > 0.0);
        assert_eq!(up.sample(600, 48_000), StereoFrame::ZERO);
        // -12 st: the clip stretches to twice the length.
        let mut down = lane_clip(&frames, 2000, ClipPlayback::new(false, 0.5));
        assert!(down.sample(1500, 48_000).left.abs() > 0.0);
        assert_eq!(down.sample(2001, 48_000), StereoFrame::ZERO);
    }

    #[test]
    fn bad_playback_rate_falls_back_to_normal_speed() {
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(ClipPlayback::new(false, bad), ClipPlayback::NORMAL);
        }
    }

    #[test]
    fn session_loop_can_play_reversed() {
        let frames = sine_frames(500, 0.02);
        let mut looped = Source::LoopedSamples {
            frames: std::sync::Arc::clone(&frames),
            start_frame: 0,
            loop_frames: 500,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            play: ClipPlayback::new(true, 1.0),
        };
        for position in 0..1500u64 {
            let local = (position % 500) as usize;
            assert_eq!(looped.sample(position, 48_000), frames[499 - local]);
        }
    }

    #[test]
    fn clip_lane_equals_the_sum_of_separate_clip_sources_across_seeks() {
        // Unsorted, overlapping, one long clip spanning later short ones, and a gap.
        let clips = vec![
            ramp_clip(30, 40, 2),
            ramp_clip(0, 60, 0),
            ramp_clip(10, 20, 5),
            ramp_clip(15, 18, 0),
            ramp_clip(70, 90, 1),
        ];
        let mut separate: Vec<Source> = clips.iter().map(trimmed).collect();
        let mut lane = Source::clip_lane(clips);
        // Forward, then a loop back, then a jump forward past several clips.
        let positions = (0..100).chain(12..50).chain(75..95).chain(0..5);
        for position in positions {
            let mut expected = StereoFrame::ZERO;
            for source in &mut separate {
                expected.add(source.sample(position, 48_000));
            }
            assert_eq!(lane.sample(position, 48_000), expected, "frame {position}");
        }
    }

    fn constant_clip(
        start: u64,
        end: u64,
        crossfade_frames: u64,
        curve: daw_core::CrossfadeCurve,
    ) -> LaneClip {
        LaneClip {
            frames: vec![
                StereoFrame {
                    left: 1.0,
                    right: 1.0
                };
                256
            ]
            .into(),
            start_frame: start,
            end_frame: end,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            crossfade_frames,
            crossfade_curve: curve,
            play: ClipPlayback::NORMAL,
        }
    }

    #[test]
    fn overlap_crossfade_is_equal_power_and_documents_the_correlated_boost() {
        let mut lane = Source::clip_lane(vec![
            constant_clip(0, 100, 0, daw_core::CrossfadeCurve::EqualPower),
            constant_clip(50, 150, u64::MAX, daw_core::CrossfadeCurve::EqualPower),
        ]);
        // Outside the overlap one clip plays alone.
        assert!((lane.sample(49, 48_000).left - 1.0).abs() < 1e-6);
        // At the overlap start the outgoing clip is still at unity.
        assert!((lane.sample(50, 48_000).left - 1.0).abs() < 1e-6);
        // Correlated material sums to sin + cos: +3.01 dB at the midpoint.
        let mid = lane.sample(75, 48_000).left;
        assert!(
            (mid - std::f32::consts::SQRT_2).abs() < 1e-5,
            "midpoint {mid}"
        );
        // The sine/cosine pair is continuous at the overlap's start. One sample
        // before the cut the correlated boost is still present; at the cut the
        // incoming clip is alone and unity.
        let near_cut = (49.0_f32 / 50.0 * std::f32::consts::FRAC_PI_2).sin()
            + (1.0_f32 / 50.0 * std::f32::consts::FRAC_PI_2).sin();
        assert!((lane.sample(99, 48_000).left - near_cut).abs() < 1e-4);
        assert!((lane.sample(100, 48_000).left - 1.0).abs() < 1e-6);
        assert!((lane.sample(149, 48_000).left - 1.0).abs() < 1e-6);
    }

    #[test]
    fn linear_crossfade_sums_correlated_material_to_unity_at_the_midpoint() {
        let mut lane = Source::clip_lane(vec![
            constant_clip(0, 100, 0, daw_core::CrossfadeCurve::Linear),
            constant_clip(50, 150, u64::MAX, daw_core::CrossfadeCurve::Linear),
        ]);
        assert!((lane.sample(50, 48_000).left - 1.0).abs() < 1e-6);
        let at75 = lane.sample(75, 48_000).left;
        assert!((at75 - 1.0).abs() < 1e-5, "at75 {at75}");
        assert!((lane.sample(99, 48_000).left - 1.0).abs() < 2e-3);
    }

    #[test]
    fn a_shorter_crossfade_joins_later_and_ends_at_the_overlap_end() {
        let mut lane = Source::clip_lane(vec![
            constant_clip(0, 100, 0, daw_core::CrossfadeCurve::EqualPower),
            // Overlap is 50..100; a 20-frame fade runs 80..100.
            constant_clip(50, 150, 20, daw_core::CrossfadeCurve::EqualPower),
        ]);
        assert!(
            (lane.sample(60, 48_000).left - 1.0).abs() < 1e-6,
            "incoming clip waits for its fade window"
        );
        assert!((lane.sample(90, 48_000).left - std::f32::consts::SQRT_2).abs() < 1e-5);
        assert!((lane.sample(100, 48_000).left - 1.0).abs() < 1e-6);
    }

    #[test]
    fn zero_crossfade_frames_keep_the_plain_sum_semantics() {
        let mut lane = Source::clip_lane(vec![
            constant_clip(0, 100, 0, daw_core::CrossfadeCurve::EqualPower),
            constant_clip(50, 150, 0, daw_core::CrossfadeCurve::EqualPower),
        ]);
        assert!((lane.sample(75, 48_000).left - 2.0).abs() < 1e-6);
    }

    /// Tone, MIDI synth and a clip lane into a delayed return and a keyed
    /// compressor: rendering in blocks must match rendering frame by frame.
    fn mixed_graph() -> AudioGraph {
        let mut b = GraphBuilder::new(48_000);
        let mut tone = NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 330.0,
                phase: 0.0,
            },
        );
        tone.latency_samples = 37;
        tone.pan = 0.3;
        let mut comp = daw_core::BuiltinEffect::new(daw_core::BuiltinEffectKind::Compressor);
        comp.threshold_db = -30.0;
        comp.ratio = 8.0;
        comp.sidechain = Some(daw_core::SidechainConfig::new(1));
        let mut lane = NodeSpec::audio(
            2,
            Source::clip_lane(vec![ramp_clip(10, 300, 0), ramp_clip(200, 900, 3)]),
        );
        lane.effects = crate::effects::EffectRack::prepare(&[comp], 48_000);
        let mut synth = NodeSpec::midi(3);
        synth.gain = 0.5;
        b.add_node(tone)
            .add_node(lane)
            .add_node(synth)
            .add_node(NodeSpec::returns(4))
            .add_node(NodeSpec::master(9));
        b.route(1, 4, 0.5)
            .route(1, 9, 1.0)
            .route(2, 9, 0.2)
            .route(3, 4, 0.7)
            .route(4, 9, 1.0)
            .sidechain(1, 2);
        let mut graph = b.build().unwrap();
        graph.note_on(3, 60, 100);
        graph
    }

    #[test]
    fn master_dry_tap_follows_the_master_fader_at_the_output_frame() {
        const STEP: usize = 600;
        const LEN: usize = 768;
        let mut observed = Vec::new();
        for blocked in [false, true] {
            let mut builder = GraphBuilder::new(48_000);
            let source = Source::Samples {
                frames: std::sync::Arc::from(vec![
                    StereoFrame {
                        left: 0.1,
                        right: 0.1,
                    };
                    LEN
                ]),
                start_frame: 0,
            };
            let mut master = NodeSpec::master(10);
            master.effects = crate::effects::EffectRack::prepare(
                &[daw_core::BuiltinEffect::new(
                    daw_core::BuiltinEffectKind::Limiter,
                )],
                48_000,
            );
            assert!(master.effects.latency_samples() > 0);
            assert!(master.effects.latency_samples() < STEP);
            builder
                .add_node(NodeSpec::audio(1, source))
                .add_node(master);
            builder.route(1, 10, 1.0);
            let mut graph = builder.build().unwrap();
            let mut dry = Vec::new();
            if blocked {
                for start in (0..LEN).step_by(MAX_BLOCK) {
                    let len = MAX_BLOCK.min(LEN - start);
                    let mut frame = start;
                    assert!(graph.fill_ramp_curve(10, false, len, || {
                        let gain = if frame < STEP { 1.0 } else { 0.5 };
                        frame += 1;
                        gain
                    }));
                    let mut out = [StereoFrame::ZERO; MAX_BLOCK];
                    graph.render_block(start as u64, &mut out[..len]);
                    dry.extend_from_slice(graph.master_dry_block(len));
                    graph.clear_ramp_curves();
                }
            } else {
                for frame in 0..LEN {
                    if frame == STEP {
                        graph.set_gain(10, 0.5);
                    }
                    graph.render_frame(frame as u64);
                    dry.push(graph.master_dry_frame());
                }
            }
            observed.push((blocked, dry[STEP - 1], dry[STEP]));
        }
        assert!(
            observed.iter().all(|(_, before, after)| {
                (before.left - 0.1).abs() < 1e-6
                    && (before.right - 0.1).abs() < 1e-6
                    && (after.left - 0.05).abs() < 1e-6
                    && (after.right - 0.05).abs() < 1e-6
            }),
            "(blocked, before step, at step): {observed:?}"
        );
    }

    #[test]
    fn block_rendering_is_bit_identical_to_frame_rendering() {
        let mut per_frame = mixed_graph();
        let mut blocked = mixed_graph();
        let mut expected = Vec::new();
        for frame in 0..1_000 {
            expected.push(per_frame.render_frame(frame));
        }
        let mut got = Vec::new();
        let mut frame = 0;
        // Uneven block sizes, including 1 and MAX_BLOCK.
        for len in [1, 7, MAX_BLOCK, 64, 3, MAX_BLOCK, 100].iter().cycle() {
            if frame >= 1_000 {
                break;
            }
            let len = (*len).min(1_000 - frame as usize);
            let mut out = [StereoFrame::ZERO; MAX_BLOCK];
            blocked.render_block(frame, &mut out[..len]);
            got.extend_from_slice(&out[..len]);
            frame += len as u64;
        }
        assert_eq!(got, expected);
        assert!(got.iter().any(|f| f.left != 0.0));
    }

    #[test]
    fn a_delay_line_copied_into_another_length_stays_continuous() {
        let frame = |i: usize| StereoFrame {
            left: i as f32,
            right: -(i as f32),
        };
        for (from, to) in [(8, 4), (8, 8), (5, 12), (0, 6), (6, 0), (3, 7)] {
            let mut old = DelayLine::new(from);
            let mut reference = DelayLine::new(to);
            for i in 0..21 {
                old.process(frame(i));
                reference.process(frame(i));
            }
            let mut line = DelayLine::new(to);
            line.copy_state_from(&old);
            for i in 21..60 {
                let expected = reference.process(frame(i));
                let got = line.process(frame(i));
                // Only a longer line has frames it never saw (zeros).
                if to <= from || i >= 21 + to - from {
                    assert_eq!(got, expected, "{from} -> {to} at {i}");
                } else {
                    assert_eq!(got, StereoFrame::ZERO, "{from} -> {to} at {i}");
                }
            }
        }
    }

    #[test]
    fn empty_clip_lane_is_silent() {
        let mut lane = Source::clip_lane(Vec::new());
        assert_eq!(lane.sample(0, 48_000), StereoFrame::ZERO);
        assert_eq!(lane.sample(1_000, 48_000), StereoFrame::ZERO);
    }

    /// N1: a warped lane's state key must change with its warp mode, so a live
    /// swap never reuses a realtime voice's state for an offline one (or the
    /// reverse), while identical warped lanes keep their key.
    /// The loop hint must reach the voices in the graph: a clip inside the loop
    /// gets its entry prepared, a clip covering the loop start gets that jump,
    /// and an untouched clip gets nothing.
    #[test]
    fn loop_hint_is_wired_to_the_graph_voices() {
        let _serial = warp_test_serial();
        use std::sync::Arc;
        let source: Arc<[StereoFrame]> = (0..8192)
            .map(|i| StereoFrame {
                left: (i as f32 * 0.01).sin(),
                right: (i as f32 * 0.01).sin(),
            })
            .collect::<Vec<_>>()
            .into();
        let requested = |loop_range: (u64, u64)| {
            let placement = LaneClipPlacement {
                start_frame: 5000,
                end_frame: 9000,
                source_offset_frames: 0,
                gain: 1.0,
                fade_in_frames: 0,
                fade_out_frames: 0,
                crossfade_frames: 0,
                crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
                play: ClipPlayback::NORMAL,
            };
            let params = WarpParams {
                speed: 1.0,
                semitones: 0.0,
                seed: 1,
                accurate_pitch: false,
                tonality_hz: 0.0,
            };
            let voice = WarpedLaneClip::new(
                placement,
                Arc::clone(&source),
                48_000,
                params,
                WarpMode::Realtime,
                0,
            )
            .unwrap();
            let mut b = GraphBuilder::new(48_000);
            b.add_node(NodeSpec::audio(
                1,
                Source::prepared_clip_lane(vec![LaneClipSource::Warped(Box::new(voice))]),
            ));
            b.add_node(NodeSpec::master(99));
            b.route(1, 99, 1.0);
            let mut graph = b.build().unwrap();
            graph.prepare_warp_jumps(loop_range);
            graph.nodes.iter().find_map(|node| match &node.source {
                Source::ClipLane(lane) => lane.clips.iter().find_map(|clip| match clip {
                    LaneClipSource::Warped(voice) => voice.requested_seam_target(),
                    _ => None,
                }),
                _ => None,
            })
        };
        // The clip starts inside the loop: its entry (clip-relative 0) is prepared.
        assert_eq!(
            requested((4000, 8000)),
            Some(0),
            "loop-entry hint is not wired"
        );
        // The loop starts inside the clip: the jump to the loop start is prepared.
        assert_eq!(requested((6000, 8000)), Some(1000));
        // A loop the clip does not touch prepares nothing.
        assert_eq!(requested((100, 200)), None);
    }

    #[test]
    fn warp_mode_is_part_of_the_warped_lane_state_key() {
        let _serial = warp_test_serial();
        use std::sync::Arc;
        let source: Arc<[StereoFrame]> = (0..4096)
            .map(|i| StereoFrame {
                left: (i as f32 * 0.01).sin(),
                right: (i as f32 * 0.01).sin(),
            })
            .collect::<Vec<_>>()
            .into();
        let warped_key = |mode: WarpMode, tonality_hz: f32, source: &Arc<[StereoFrame]>| {
            let placement = LaneClipPlacement {
                start_frame: 0,
                end_frame: 2048,
                source_offset_frames: 0,
                gain: 1.0,
                fade_in_frames: 0,
                fade_out_frames: 0,
                crossfade_frames: 0,
                crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
                play: ClipPlayback::NORMAL,
            };
            let params = WarpParams {
                speed: 1.0,
                semitones: 0.0,
                seed: 1,
                accurate_pitch: false,
                tonality_hz,
            };
            let voice = WarpedLaneClip::new(placement, Arc::clone(source), 48_000, params, mode, 0)
                .unwrap();
            let mut b = GraphBuilder::new(48_000);
            b.add_node(NodeSpec::audio(
                1,
                Source::prepared_clip_lane(vec![LaneClipSource::Warped(Box::new(voice))]),
            ));
            b.add_node(NodeSpec::master(99));
            b.route(1, 99, 1.0);
            let graph = b.build().unwrap();
            graph
                .node_keys()
                .into_iter()
                .find(|(id, _)| *id == 1)
                .unwrap()
                .1
        };
        let realtime = warped_key(WarpMode::Realtime, 0.0, &source);
        let offline = warped_key(WarpMode::Offline, 0.0, &source);
        assert_ne!(realtime, offline, "warp mode must change the state key");
        assert_eq!(realtime, warped_key(WarpMode::Realtime, 0.0, &source));
        assert_eq!(offline, warped_key(WarpMode::Offline, 0.0, &source));
        // The tonality limit changes the rendered sound, so it must change the key.
        let plain = warped_key(WarpMode::Realtime, 0.0, &source);
        let texture = warped_key(WarpMode::Realtime, 1500.0, &source);
        assert_ne!(plain, texture, "tonality limit must change the state key");
        assert_eq!(texture, warped_key(WarpMode::Realtime, 1500.0, &source));
    }

    fn tone_graph() -> AudioGraph {
        let mut b = GraphBuilder::new(48_000);
        b.add_node(NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        ));
        b.add_node(NodeSpec::master(99));
        b.route(1, 99, 1.0);
        b.build().unwrap()
    }

    #[test]
    fn tone_is_audible_and_gain_changes_are_in_place() {
        let mut graph = tone_graph();
        assert_eq!(graph.render_frame(0), StereoFrame::ZERO);
        let a = graph.render_frame(1);
        assert!(a.left > 0.0 && a.left == a.right);
        graph.set_gain(1, 0.0);
        assert_eq!(graph.render_frame(2), StereoFrame::ZERO);
    }

    #[test]
    fn mono_audio_buffer_feeds_the_master_without_allocating_during_render() {
        let mut b = GraphBuilder::new(48_000);
        b.add_node(NodeSpec::audio(
            10,
            Source::Samples {
                frames: vec![
                    StereoFrame {
                        left: 0.5,
                        right: -0.5
                    };
                    2
                ]
                .into(),
                start_frame: 4,
            },
        ))
        .add_node(NodeSpec::master(100))
        .route(10, 100, 1.0);
        let mut g = b.build().unwrap();
        assert_eq!(g.render_frame(3), StereoFrame::ZERO);
        assert_eq!(
            g.render_frame(4),
            StereoFrame {
                left: 0.5,
                right: -0.5
            }
        );
        assert_eq!(
            g.render_frame(5),
            StereoFrame {
                left: 0.5,
                right: -0.5
            }
        );
        assert_eq!(g.render_frame(6), StereoFrame::ZERO);
    }

    #[test]
    fn looped_samples_repeat_at_boundary_without_padding_allocations() {
        let frames: std::sync::Arc<[StereoFrame]> = vec![
            StereoFrame {
                left: 0.25,
                right: -0.25,
            },
            StereoFrame {
                left: 0.5,
                right: -0.5,
            },
        ]
        .into();
        let mut source = Source::LoopedSamples {
            frames,
            start_frame: 4,
            loop_frames: 3,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            play: ClipPlayback::NORMAL,
        };
        assert_eq!(source.sample(3, 48_000), StereoFrame::ZERO);
        assert_eq!(source.sample(4, 48_000).left, 0.25);
        assert_eq!(source.sample(5, 48_000).left, 0.5);
        assert_eq!(source.sample(6, 48_000), StereoFrame::ZERO);
        assert_eq!(source.sample(7, 48_000).left, 0.25);
    }

    #[test]
    fn split_audio_source_offset_preserves_both_halves() {
        let samples: std::sync::Arc<[StereoFrame]> = (0..20)
            .map(|i| StereoFrame {
                left: i as f32 / 20.0,
                right: 0.0,
            })
            .collect::<Vec<_>>()
            .into();
        let mut left = Source::TrimmedSamples {
            frames: std::sync::Arc::clone(&samples),
            start_frame: 10,
            end_frame: 15,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            play: ClipPlayback::NORMAL,
        };
        let mut right = Source::TrimmedSamples {
            frames: std::sync::Arc::clone(&samples),
            start_frame: 15,
            end_frame: 20,
            source_offset_frames: 5,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            play: ClipPlayback::NORMAL,
        };
        assert_eq!(left.sample(14, 48_000).left, 0.2);
        assert_eq!(left.sample(15, 48_000), StereoFrame::ZERO);
        assert_eq!(right.sample(15, 48_000).left, 0.25);
        assert_eq!(right.sample(19, 48_000).left, 0.45);
        let mut looped = Source::LoopedSamples {
            frames: samples,
            start_frame: 15,
            loop_frames: 5,
            source_offset_frames: 5,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            play: ClipPlayback::NORMAL,
        };
        assert_eq!(looped.sample(15, 48_000).left, 0.25);
        assert_eq!(looped.sample(20, 48_000).left, 0.25);
    }

    #[test]
    fn clip_gain_and_fades_are_sample_accurate() {
        let samples: std::sync::Arc<[StereoFrame]> = vec![
            StereoFrame {
                left: 1.0,
                right: -1.0
            };
            30
        ]
        .into();
        let mut src = Source::TrimmedSamples {
            frames: std::sync::Arc::clone(&samples),
            start_frame: 10,
            end_frame: 20,
            source_offset_frames: 0,
            gain: 0.5,
            fade_in_frames: 4,
            fade_out_frames: 4,
            play: ClipPlayback::NORMAL,
        };
        assert_eq!(src.sample(9, 48_000), StereoFrame::ZERO);
        assert_eq!(src.sample(10, 48_000), StereoFrame::ZERO);
        assert_eq!(src.sample(12, 48_000).left, 0.25);
        assert_eq!(src.sample(14, 48_000).left, 0.5);
        assert_eq!(src.sample(18, 48_000).left, 0.25);
        assert_eq!(src.sample(20, 48_000), StereoFrame::ZERO);
        let mut looped = Source::LoopedSamples {
            frames: samples,
            start_frame: 0,
            loop_frames: 10,
            source_offset_frames: 0,
            gain: 0.5,
            fade_in_frames: 4,
            fade_out_frames: 4,
            play: ClipPlayback::NORMAL,
        };
        assert_eq!(looped.sample(0, 48_000), StereoFrame::ZERO);
        assert_eq!(looped.sample(4, 48_000).left, 0.5);
        assert_eq!(looped.sample(10, 48_000), StereoFrame::ZERO);
    }

    #[test]
    fn plugin_latency_compensates_parallel_track_paths() {
        let mut b = GraphBuilder::new(48_000);
        let mut slow = NodeSpec::audio(1, Source::Silence);
        slow.latency_samples = 64;
        b.add_node(slow)
            .add_node(NodeSpec::audio(2, Source::Silence))
            .add_node(NodeSpec::master(99));
        b.route(1, 99, 1.0).route(2, 99, 1.0);
        let g = b.build().unwrap();
        assert_eq!(g.delay_for_route(1, 99), Some(0));
        assert_eq!(g.delay_for_route(2, 99), Some(64));
    }

    #[test]
    fn return_paths_are_compensated_against_direct_paths() {
        let mut b = GraphBuilder::new(48_000);
        let mut ret = NodeSpec::returns(2);
        ret.latency_samples = 32;
        b.add_node(NodeSpec::audio(1, Source::Silence))
            .add_node(ret)
            .add_node(NodeSpec::master(3));
        b.route(1, 2, 0.4).route(1, 3, 1.0).route(2, 3, 1.0);
        let g = b.build().unwrap();
        assert_eq!(g.delay_for_route(1, 3), Some(32));
        assert_eq!(g.delay_for_route(2, 3), Some(0));
        assert_eq!(g.delay_for_route(1, 2), Some(0));
    }

    #[test]
    fn senders_with_512_samples_of_latency_arrive_aligned_at_a_return() {
        let mut builder = GraphBuilder::new(48_000);
        let mut slow = NodeSpec::audio(1, Source::Silence);
        slow.latency_samples = 512;
        builder
            .add_node(slow)
            .add_node(NodeSpec::audio(2, Source::Silence))
            .add_node(NodeSpec::returns(3))
            .add_node(NodeSpec::master(4));
        builder.route(1, 3, 0.5).route(2, 3, 0.5).route(3, 4, 1.0);
        let graph = builder.build().unwrap();
        assert_eq!(graph.delay_for_route(1, 3), Some(0));
        assert_eq!(graph.delay_for_route(2, 3), Some(512));
    }

    /// A source that plays a constant 0.5 on both channels, fader `gain`,
    /// feeding return 2 only (not the master), so the master hears just the
    /// send. `pre` picks a pre-fader send.
    fn constant_send_graph(gain: f32, pre: bool) -> AudioGraph {
        let mut source = NodeSpec::audio(
            1,
            Source::Samples {
                frames: vec![
                    StereoFrame {
                        left: 0.5,
                        right: 0.5
                    };
                    16_384
                ]
                .into(),
                start_frame: 0,
            },
        );
        source.gain = gain;
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(source)
            .add_node(NodeSpec::returns(2))
            .add_node(NodeSpec::master(3));
        if pre {
            builder.route_pre_fader(1, 2, 0.5);
        } else {
            builder.route(1, 2, 0.5);
        }
        builder.route(2, 3, 1.0);
        builder.build().unwrap()
    }

    #[test]
    fn post_fader_sends_follow_the_fader_and_pre_fader_sends_ignore_it() {
        for (pre, fader, expected) in [
            (false, 1.0, 0.25),
            (false, 0.5, 0.125),
            (false, 0.0, 0.0),
            (true, 1.0, 0.25),
            (true, 0.5, 0.25),
            (true, 0.0, 0.25),
        ] {
            let mut graph = constant_send_graph(fader, pre);
            let frame = graph.render_frame(10);
            assert_eq!(frame.left, expected, "pre {pre} fader {fader}");
            assert_eq!(frame.right, expected, "pre {pre} fader {fader}");
        }
    }

    #[test]
    fn route_gain_changes_glide_at_most_one_db_per_sample() {
        for pre in [false, true] {
            let mut graph = constant_send_graph(1.0, pre);
            let mut previous = graph.render_frame(0).left;
            let mut frame = 1;
            // Up, down to silence, back up from silence, small nudges.
            for target in [1.0_f32, 0.0, 0.7, 0.69, 0.05, 1.0] {
                graph.set_route_gain(1, 2, target);
                for _ in 0..2_000 {
                    let now = graph.render_frame(frame).left;
                    frame += 1;
                    if previous > 1.0e-4 && now > 1.0e-4 {
                        let step_db = 20.0 * (now / previous).log10().abs();
                        assert!(step_db <= 1.0, "{step_db} dB step at frame {frame}");
                    }
                    previous = now;
                }
                assert!(
                    (previous - 0.5 * target).abs() < 1.0e-6,
                    "ramp to {target} ended at {previous}"
                );
            }
        }
    }

    #[test]
    fn pre_fader_sends_and_route_ramps_render_identically_in_blocks() {
        let build = || {
            let mut graph = constant_send_graph(0.3, true);
            graph.set_route_gain(1, 2, 1.0);
            graph
        };
        let (mut per_frame, mut blocked) = (build(), build());
        let expected: Vec<_> = (0..700)
            .map(|frame| per_frame.render_frame(frame))
            .collect();
        let mut got = Vec::new();
        let mut frame = 0;
        for len in [1, 63, MAX_BLOCK, 5].iter().cycle() {
            if frame >= 700 {
                break;
            }
            let len = (*len).min(700 - frame as usize);
            let mut out = [StereoFrame::ZERO; MAX_BLOCK];
            blocked.render_block(frame, &mut out[..len]);
            got.extend_from_slice(&out[..len]);
            frame += len as u64;
        }
        assert_eq!(got, expected);
        assert!(expected[699].left > expected[0].left, "the ramp ran");
    }

    fn tone(id: u32, frequency_hz: f32) -> NodeSpec {
        NodeSpec::audio(
            id,
            Source::Tone {
                frequency_hz,
                phase: 0.0,
            },
        )
    }

    /// Pad compressor that never compresses the 0.15-peak tone on its own,
    /// but ducks hard from a +18 dB key.
    fn pad_comp(keyed: bool) -> EffectRack {
        let mut comp = daw_core::BuiltinEffect::new(daw_core::BuiltinEffectKind::Compressor);
        comp.threshold_db = -10.0;
        comp.ratio = 8.0;
        comp.attack_ms = 1.0;
        comp.release_ms = 60.0;
        if keyed {
            let mut key = daw_core::SidechainConfig::new(1);
            key.key_gain_db = 18.0;
            comp.sidechain = Some(key);
        }
        let mut eq = daw_core::BuiltinEffect::new(daw_core::BuiltinEffectKind::Eq3);
        eq.gains_db[2] = 3.0;
        EffectRack::prepare(&[eq, comp], 48_000)
    }

    fn pad_graph(keyed: bool, key_route: bool) -> AudioGraph {
        let mut b = GraphBuilder::new(48_000);
        let mut pad = tone(2, 330.0);
        pad.effects = pad_comp(keyed);
        // Insert the pad first: the key must still render before it.
        let mut kick = tone(1, 50.0);
        kick.gain = 0.0; // muted ghost kick keys pre-fader
        b.add_node(pad)
            .add_node(kick)
            .add_node(NodeSpec::master(99));
        b.route(2, 99, 1.0).route(1, 99, 1.0);
        if key_route {
            b.sidechain_slot(1, 2, 1);
        }
        b.build().unwrap()
    }

    fn energy(graph: &mut AudioGraph, frames: u64) -> f32 {
        (0..frames)
            .map(|frame| graph.render_frame(frame))
            .skip(frames as usize / 2)
            .map(|s| s.left * s.left)
            .sum()
    }

    #[test]
    fn kick_keyed_compressor_ducks_the_pad_through_a_sidechain_route() {
        let mut keyed = pad_graph(true, true);
        assert!(keyed.has_sidechain(1, 2));
        assert!(!keyed.has_sidechain(2, 1));
        let mut open = pad_graph(true, false);
        let ducked = energy(&mut keyed, 24_000);
        let dry = energy(&mut open, 24_000);
        let reduction_db = 10.0 * (dry / ducked).log10();
        assert!(reduction_db > 6.0, "pad ducked by {reduction_db} dB");
        // The key itself never reaches the mix: the muted kick stays silent.
        let mut pad_muted = pad_graph(true, true);
        pad_muted.set_gain(2, 0.0);
        assert_eq!(energy(&mut pad_muted, 4_800), 0.0);
        // reset() clears pending key frames and detector state.
        keyed.reset();
        let first = keyed.render_frame(0);
        assert!(first.left.is_finite());
    }

    /// Pad keyed by a kick burst at frame 4,800. With `latency`, the kick
    /// track carries a plug-in that delays it by that much (simulated by
    /// shifting the burst and declaring the latency).
    fn latent_key_graph(latency: usize) -> AudioGraph {
        let burst: std::sync::Arc<[StereoFrame]> = (0..24_000 + latency)
            .map(|i| {
                let on = (4_800 + latency..7_200 + latency).contains(&i);
                let v = if on {
                    ((i - latency) as f32 * 0.2).sin() * 0.9
                } else {
                    0.0
                };
                StereoFrame { left: v, right: v }
            })
            .collect();
        let mut kick = NodeSpec::audio(
            1,
            Source::Samples {
                frames: burst,
                start_frame: 0,
            },
        );
        kick.latency_samples = latency;
        kick.gain = 0.0; // only the key is heard
        let mut pad = tone(2, 330.0);
        pad.effects = pad_comp(true);
        let mut b = GraphBuilder::new(48_000);
        b.add_node(pad)
            .add_node(kick)
            .add_node(NodeSpec::master(99));
        b.route(2, 99, 1.0)
            .route(1, 99, 1.0)
            .sidechain_slot(1, 2, 1);
        b.build().unwrap()
    }

    /// Owner check 280-0: the same pad alone, ducked, bypassed and with its
    /// key removed, from one start. Ducking must not add a sharper edge than
    /// the pad already has.
    #[test]
    fn ducking_a_pad_adds_no_sharper_edge_than_the_pad_itself() {
        let render = |graph: &mut AudioGraph| -> Vec<f32> {
            (0..20_000).map(|f| graph.render_frame(f).left).collect()
        };
        let largest_step = |out: &[f32]| {
            out.windows(2)
                .map(|w| (w[1] - w[0]).abs())
                .fold(0.0_f32, f32::max)
        };
        let ducked = render(&mut latent_key_graph(0));
        // Key removed: no sidechain route, so nothing drives the compressor.
        let open = render(&mut pad_graph(true, false));
        let mut bypassed_graph = pad_graph(false, false);
        let bypassed = render(&mut bypassed_graph);
        let level = |out: &[f32]| {
            out[5_200..7_000]
                .iter()
                .fold(0.0_f32, |m, s| m.max(s.abs()))
        };
        assert!(level(&ducked) < level(&open) * 0.6, "the key never ducked");
        // Before the key enters, the ducked pad is the open pad.
        assert_eq!(ducked[..4_800], open[..4_800]);
        let (ducked, open, bypassed) = (
            largest_step(&ducked),
            largest_step(&open),
            largest_step(&bypassed),
        );
        println!("largest sample step: ducked {ducked}, open {open}, unkeyed {bypassed}");
        assert!(ducked <= open * 1.01, "{ducked} against {open}");
        assert!(ducked <= bypassed * 1.01, "{ducked} against {bypassed}");
    }

    #[test]
    fn a_key_behind_plugin_latency_ducks_on_the_same_frame_of_the_mix() {
        let mut direct = latent_key_graph(0);
        let mut latent = latent_key_graph(512);
        // The whole mix is 512 frames later, so the pad waits for its key.
        assert_eq!(latent.delay_for_route(2, 99), Some(0));
        assert_eq!(latent.delay_for_route(1, 99), Some(0));
        let reference: Vec<StereoFrame> = (0..20_000).map(|f| direct.render_frame(f)).collect();
        let delayed: Vec<StereoFrame> = (0..20_512).map(|f| latent.render_frame(f)).collect();
        assert!(delayed[..512].iter().all(|s| *s == StereoFrame::ZERO));
        let first = delayed[512..]
            .iter()
            .zip(&reference)
            .position(|(a, b)| a != b);
        assert_eq!(
            first,
            None,
            "ducking lines up with the mix: {:?}",
            first.map(|i| (i, delayed[512 + i], reference[i]))
        );
        // Block rendering keeps it bit-identical.
        let mut blocks = latent_key_graph(512);
        let mut out = vec![StereoFrame::ZERO; 20_512];
        for (index, chunk) in out.chunks_mut(100).enumerate() {
            blocks.render_block(index as u64 * 100, chunk);
        }
        assert!(out == delayed, "block path differs");
    }

    #[test]
    fn a_fast_key_waits_for_a_slower_destination() {
        // The pad itself sits behind 256 frames of plug-in latency upstream
        // (a group with a slow child): the key from a plain track is delayed.
        let mut b = GraphBuilder::new(48_000);
        let mut slow_child = tone(3, 220.0);
        slow_child.latency_samples = 256;
        let mut group = NodeSpec::returns(2);
        group.effects = pad_comp(true);
        b.add_node(slow_child)
            .add_node(group)
            .add_node(tone(1, 50.0))
            .add_node(NodeSpec::master(99));
        b.route(3, 2, 1.0)
            .route(2, 99, 1.0)
            .route(1, 99, 0.0)
            .sidechain_slot(1, 2, 1);
        let g = b.build().unwrap();
        assert_eq!(g.key_delays[1][0].delay_samples(), 256);
        assert_eq!(g.source_delays[1].delay_samples(), 0);
    }

    #[test]
    fn graphs_without_a_key_route_are_bit_identical_to_plain_compression() {
        // Missing source track = key config without a route: self-key fallback.
        let mut reference = pad_graph(false, false);
        let mut missing = pad_graph(true, false);
        for frame in 0..9_600 {
            assert_eq!(reference.render_frame(frame), missing.render_frame(frame));
        }
    }

    #[test]
    fn sidechains_reject_self_keys_unknown_nodes_bad_slots_and_cycles() {
        let build = |keys: &[(u32, u32, usize)]| {
            let mut b = GraphBuilder::new(48_000);
            b.add_node(tone(1, 50.0))
                .add_node(tone(2, 330.0))
                .add_node(NodeSpec::returns(3))
                .add_node(NodeSpec::master(99));
            b.route(1, 3, 1.0).route(2, 99, 1.0).route(3, 99, 1.0);
            for &(from, to, slot) in keys {
                b.sidechain_slot(from, to, slot);
            }
            b.build().map(|_| ())
        };
        assert_eq!(build(&[(1, 2, 0)]), Ok(()));
        assert_eq!(
            build(&[(3, 2, 0), (3, 2, 0)]),
            Ok(()),
            "group bus as key, deduped"
        );
        assert_eq!(build(&[(2, 2, 0)]), Err(GraphError::InvalidSidechain));
        assert_eq!(build(&[(7, 2, 0)]), Err(GraphError::InvalidSidechain));
        assert_eq!(
            build(&[(1, 2, KEY_SLOTS)]),
            Err(GraphError::InvalidSidechain)
        );
        // Key loops between tracks, and a bus keying a track that feeds it.
        assert_eq!(
            build(&[(1, 2, 0), (2, 1, 0)]),
            Err(GraphError::RoutingCycle)
        );
        assert_eq!(build(&[(3, 1, 0)]), Err(GraphError::RoutingCycle));
        assert_eq!(build(&[(99, 2, 0)]), Err(GraphError::RoutingCycle));
    }

    #[test]
    fn rejects_cycles_invalid_topology_and_nan() {
        let mut b = GraphBuilder::new(48_000);
        b.add_node(NodeSpec::returns(1))
            .add_node(NodeSpec::returns(2))
            .add_node(NodeSpec::master(3));
        b.route(1, 2, 1.0).route(2, 1, 1.0);
        assert!(matches!(b.build(), Err(GraphError::RoutingCycle)));
        let mut b = GraphBuilder::new(48_000);
        b.add_node(NodeSpec::audio(1, Source::Silence))
            .add_node(NodeSpec::master(2));
        b.route(1, 2, f32::NAN);
        assert!(matches!(b.build(), Err(GraphError::NonFiniteParameter)));
    }

    #[test]
    fn fixed_voice_midi_note_on_and_off() {
        let mut b = GraphBuilder::new(48_000);
        b.add_node(NodeSpec::midi(1))
            .add_node(NodeSpec::master(2))
            .route(1, 2, 1.0);
        let mut g = b.build().unwrap();
        g.note_on(1, 69, 127);
        assert_eq!(g.render_frame(0), StereoFrame::ZERO);
        assert!(g.render_frame(1).left > 0.0);
        g.note_off(1, 69);
        assert_eq!(g.render_frame(2), StereoFrame::ZERO);
    }
}

#[cfg(test)]
mod metronome_tests {
    use super::*;

    #[test]
    fn metronome_respects_eighth_note_denominator_and_six_beat_bar() {
        let mut click = Source::Metronome {
            bpm: 120.0,
            beats_per_bar: 6,
            beat_denominator: 8,
        };
        let peak = |source: &mut Source, at: u64| {
            (at + 1..at + 200)
                .map(|frame| source.sample(frame, 48_000).left.abs())
                .fold(0.0_f32, f32::max)
        };
        let first = peak(&mut click, 0);
        let second = peak(&mut click, 12_000);
        let next_bar = peak(&mut click, 72_000);
        assert!(first > second * 1.5, "bar downbeat has stronger accent");
        assert!(
            (first - next_bar).abs() < 1e-5,
            "accent repeats after six eighths"
        );
        assert_eq!(click.sample(6_000, 48_000), StereoFrame::ZERO);
        assert!(second > 0.005, "second eighth clicks at frame 12k");
    }

    #[test]
    fn click_is_accented_on_bar_one_and_silent_between_beats() {
        let mut b = GraphBuilder::new(48_000);
        b.add_node(NodeSpec::audio(
            10,
            Source::Metronome {
                bpm: 120.0,
                beats_per_bar: 4,
                beat_denominator: 4,
            },
        ));
        b.add_node(NodeSpec::master(20));
        b.route(10, 20, 1.0);
        let mut graph = b.build().unwrap();
        let first = (1..150)
            .map(|frame| graph.render_frame(frame).left.abs())
            .fold(0f32, f32::max);
        let between = (6000..7000)
            .map(|frame| graph.render_frame(frame).left.abs())
            .fold(0f32, f32::max);
        let second = (24_001..24_150)
            .map(|frame| graph.render_frame(frame).left.abs())
            .fold(0f32, f32::max);
        assert!(first > second * 1.5, "first beat should be accented");
        assert_eq!(between, 0.0);
        assert!(second > 0.01);
        assert_eq!(
            graph.render_midi_frame(48_003),
            StereoFrame::ZERO,
            "click must not sound while the transport is stopped"
        );
    }
}

#[cfg(test)]
mod live_input_graph_regressions {
    use super::*;
    use crate::monitor::RecordingMonitor;
    use std::sync::Arc;

    #[test]
    fn capture_samples_route_to_master_and_do_not_replay_after_empty() {
        let monitor = Arc::new(RecordingMonitor::new());
        monitor.write(StereoFrame {
            left: 0.25,
            right: -0.125,
        });
        monitor.write(StereoFrame {
            left: 0.35,
            right: -0.225,
        });
        let mut builder = GraphBuilder::new(44_100);
        builder
            .add_node(NodeSpec::audio(
                5,
                Source::LiveInput {
                    monitor,
                    cursor: MonitorCursor::default(),
                },
            ))
            .add_node(NodeSpec::master(10));
        builder.route(5, 10, 1.0);
        let mut graph = builder.build().unwrap();
        assert_eq!(
            graph.render_frame(0),
            StereoFrame {
                left: 0.25,
                right: -0.125
            }
        );
        assert_eq!(
            graph.render_frame(1),
            StereoFrame {
                left: 0.35,
                right: -0.225
            }
        );
        assert_eq!(graph.render_frame(2), StereoFrame::ZERO);
    }
}

#[cfg(test)]
mod live_midi_graph_routing_tests {
    use super::*;
    use crate::live_plugin::{LIVE_BLOCK, live_plugin_pair};

    #[test]
    fn midi_graph_forwards_note_events_to_isolated_instrument_exactly() {
        let (instrument, mut worker) = live_plugin_pair();
        let mut node = NodeSpec::midi(7);
        node.source = Source::Silence;
        node.effects.add_live(instrument);
        node.latency_samples = crate::live_plugin::LIVE_DELAY;
        let mut builder = GraphBuilder::new(44_100);
        builder.add_node(node).add_node(NodeSpec::master(99));
        builder.route(7, 99, 1.0);
        let mut graph = builder.build().unwrap();

        graph.note_on(7, 60, 100);
        for frame in 0..LIVE_BLOCK as u64 {
            graph.render_frame(frame);
        }
        let first = worker.recv().unwrap();
        assert_eq!(first.midi_count, 1);
        assert_eq!(first.midi[0].kind, 1);
        assert_eq!(first.midi[0].note, 60);
        assert_eq!(first.midi[0].offset, 0);

        graph.note_off(7, 60);
        for frame in LIVE_BLOCK as u64..(LIVE_BLOCK * 2) as u64 {
            graph.render_frame(frame);
        }
        let second = worker.recv().unwrap();
        assert_eq!(second.midi_count, 1);
        assert_eq!(second.midi[0].kind, 0);
        assert_eq!(second.midi[0].note, 60);
        assert_eq!(second.midi[0].offset, 0);

        graph.all_notes_off(7);
        for frame in (LIVE_BLOCK * 2) as u64..(LIVE_BLOCK * 3) as u64 {
            graph.render_frame(frame);
        }
        let third = worker.recv().unwrap();
        assert_eq!(third.midi_count, 1);
        assert_eq!(third.midi[0].kind, 2);
    }
}

#[cfg(test)]
mod live_plugin_adoption_tests {
    use super::*;
    use crate::live_plugin::{
        LIVE_BLOCK, LIVE_DELAY, LivePluginWorker, PluginTiming, live_plugin_pair,
    };

    #[test]
    fn master_dry_tap_tracks_live_insert_latency_and_changes() {
        let (effect, mut worker) = live_plugin_pair();
        let frames: std::sync::Arc<[StereoFrame]> = (0..8192)
            .map(|n| StereoFrame {
                left: ((n % 251) as f32 - 125.0) / 1000.0,
                right: 0.0,
            })
            .collect::<Vec<_>>()
            .into();
        let mut master = NodeSpec::master(9);
        master.effects.add_live(effect);
        master.latency_samples = LIVE_DELAY;
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::audio(
            1,
            Source::Samples {
                frames,
                start_frame: 0,
            },
        ));
        builder.add_node(master).route(1, 9, 1.0);
        let mut graph = builder.build().unwrap();
        let mut history = [StereoFrame::ZERO; 256];
        let mut processed = 0;
        for frame in 0..6000_u64 {
            let wet = graph.render_frame(frame);
            let dry = graph.master_dry_frame();
            if frame >= 1024 {
                assert!(
                    (wet.left - dry.left).abs() < 1e-6,
                    "frame {frame}: wet {wet:?}, dry {dry:?}"
                );
            }
            while let Some(mut block) = worker.recv() {
                let latency = if processed >= 2048 { 256 } else { 0 };
                block.timing = Some(PluginTiming { latency, tail: 0 });
                for sample in &mut block.frames {
                    let old = std::mem::replace(&mut history[processed % 256], *sample);
                    if latency != 0 {
                        *sample = old;
                    }
                    processed += 1;
                }
                assert!(worker.send(block));
            }
        }
        assert_eq!(worker.missed_blocks(), 0);
    }

    #[test]
    fn adopted_master_worker_retains_dry_history_after_latency_change() {
        let frames: std::sync::Arc<[StereoFrame]> = (0..8192)
            .map(|n| StereoFrame {
                left: ((n % 251) as f32 - 125.0) / 1000.0,
                right: 0.0,
            })
            .collect::<Vec<_>>()
            .into();
        let graph = |mut effect: crate::live_plugin::LivePluginEffect,
                     frames: std::sync::Arc<[StereoFrame]>| {
            effect.set_runtime_key(77);
            let mut master = NodeSpec::master(9);
            master.effects.add_live(effect);
            master.latency_samples = LIVE_DELAY;
            let mut builder = GraphBuilder::new(48_000);
            builder.add_node(NodeSpec::audio(
                1,
                Source::Samples {
                    frames,
                    start_frame: 0,
                },
            ));
            builder.add_node(master).route(1, 9, 1.0);
            builder.build().unwrap()
        };
        let (effect, mut worker) = live_plugin_pair();
        let mut old = graph(effect, frames.clone());
        let mut history = [StereoFrame::ZERO; 256];
        let mut processed = 0;
        let mut service = |worker: &mut LivePluginWorker| {
            while let Some(mut block) = worker.recv() {
                block.timing = Some(PluginTiming {
                    latency: 256,
                    tail: 0,
                });
                for sample in &mut block.frames {
                    *sample = std::mem::replace(&mut history[processed % 256], *sample);
                    processed += 1;
                }
                assert!(worker.send(block));
            }
        };
        for frame in 0..4096_u64 {
            let wet = old.render_frame(frame);
            if frame > 2048 {
                assert!((wet.left - old.master_dry_frame().left).abs() < 1e-6);
            }
            service(&mut worker);
        }
        let (placeholder, _fresh_worker) = live_plugin_pair();
        let mut next = graph(placeholder, frames);
        assert_ne!(
            old.master_dry_delay.delay_samples(),
            next.master_dry_delay.delay_samples()
        );
        next.set_previous(&old.node_keys());
        next.adopt_state_from(&mut old);
        for frame in 4096..5120_u64 {
            let wet = next.render_frame(frame);
            let dry = next.master_dry_frame();
            assert!(
                (wet.left - dry.left).abs() < 1e-6,
                "frame {frame}: wet {wet:?}, dry {dry:?}"
            );
            service(&mut worker);
        }
        assert_eq!(worker.missed_blocks(), 0);
    }

    /// Return every queued block doubled, as the isolated worker bridge does,
    /// reporting the newest block sequence seen.
    fn service(worker: &mut LivePluginWorker) -> Option<u64> {
        let mut newest = None;
        while let Some(mut block) = worker.recv() {
            for frame in &mut block.frames {
                frame.left *= 2.0;
                frame.right *= 2.0;
            }
            assert!(worker.send(block));
            newest = Some(block.sequence);
        }
        newest
    }

    /// One node whose tone feeds a stamped isolated live bridge.
    fn plugin_parts(id: u32, frequency_hz: f32, key: u64) -> (NodeSpec, LivePluginWorker) {
        let (mut effect, worker) = live_plugin_pair();
        effect.set_runtime_key(key);
        let mut node = NodeSpec::audio(
            id,
            Source::Tone {
                frequency_hz,
                phase: 0.0,
            },
        );
        node.effects.add_live(effect);
        node.latency_samples = LIVE_DELAY;
        (node, worker)
    }

    fn plugin_graph(node: NodeSpec) -> AudioGraph {
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(node).add_node(NodeSpec::master(9));
        builder.route(7, 9, 1.0);
        builder.build().unwrap()
    }

    #[test]
    fn an_unchanged_plugin_worker_moves_graphs_and_keeps_its_epoch() {
        let (node, mut worker) = plugin_parts(7, 440.0, 77);
        let mut old = plugin_graph(node);
        let mut last_block_sequence = 0_u64;
        for frame in 0..(LIVE_DELAY + 2 * LIVE_BLOCK) as u64 {
            old.render_frame(frame);
            if frame % LIVE_BLOCK as u64 == LIVE_BLOCK as u64 - 1
                && let Some(sequence) = service(&mut worker)
            {
                last_block_sequence = sequence;
            }
        }
        assert!(last_block_sequence >= 1, "the worker was processing");

        // The rebuilt node changed its source (a clip edit): the state key
        // differs, yet the running worker must move into the new graph.
        let (node, _fresh_worker) = plugin_parts(7, 880.0, 77);
        let mut next = plugin_graph(node);
        next.set_previous(&old.node_keys());
        let mut old = old;
        next.adopt_state_from(&mut old);
        drop(old);
        assert!(
            !worker.stopped(),
            "adopting the worker must not stop its bridge"
        );

        // The first block the bridge receives afterwards continues the same
        // epoch: no fresh worker, no re-attack, no silent restart hole.
        let mut resumed = None;
        for frame in 0..(4 * LIVE_BLOCK) as u64 {
            next.render_frame(frame);
            if let Some(sequence) = service(&mut worker) {
                resumed = Some(sequence);
                break;
            }
        }
        assert_eq!(
            resumed,
            Some(last_block_sequence + 1),
            "the same worker continued across the swap"
        );
        drop(next);
        assert!(worker.stopped(), "the bridge still follows its effect");
    }

    #[test]
    fn a_changed_or_unstamped_plugin_does_not_adopt_and_starts_fresh() {
        let (node, _old_worker) = plugin_parts(7, 440.0, 77);
        let mut old = plugin_graph(node);
        for frame in 0..(LIVE_DELAY + LIVE_BLOCK) as u64 {
            old.render_frame(frame);
        }
        // Same node, but the insert identity changed (different bundle/class):
        // the UI stamps a different key, so the fresh worker stays fresh.
        let (node, mut fresh_worker) = plugin_parts(7, 440.0, 78);
        let mut next = plugin_graph(node);
        next.set_previous(&old.node_keys());
        let mut old = old;
        next.adopt_state_from(&mut old);
        drop(old);
        let first = 'first: {
            for frame in 0..(4 * LIVE_BLOCK) as u64 {
                next.render_frame(frame);
                if let Some(sequence) = service(&mut fresh_worker) {
                    break 'first sequence;
                }
            }
            panic!("the fresh worker never received a block");
        };
        assert_eq!(
            first, 0,
            "a changed insert restarts its worker epoch at zero"
        );
    }
}

#[cfg(test)]
mod soundfont_graph_routing_tests {
    use super::*;

    #[derive(Debug, Default)]
    struct RecordingInstrument {
        pub level: f32,
    }

    impl Instrument for RecordingInstrument {
        fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
            for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                *l = self.level;
                *r = self.level;
            }
        }
        fn note_on(&mut self, _note: u8, _velocity: u8) {
            self.level = 0.4;
        }
        fn note_off(&mut self, _note: u8) {
            self.level = 0.0;
        }
        fn pitch_bend(&mut self, _value: u16) {}
        fn control_change(&mut self, _controller: u8, _value: u8) {}
        fn program_change(&mut self, _program: u8) {}
        fn all_notes_off(&mut self) {
            self.level = 0.0;
        }
        fn reset(&mut self) {
            self.level = 0.0;
        }
    }

    #[test]
    fn reset_returns_pitch_bend_to_centre_and_sine_voice_bends() {
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::midi(3))
            .add_node(NodeSpec::master(99));
        builder.route(3, 99, 1.0);
        let mut graph = builder.build().unwrap();
        graph.live_midi(3, 0, LiveMidiMessage::PitchBend(16_383));
        let bend_of = |graph: &AudioGraph| match &graph.nodes[0].source {
            Source::MidiSine { bend, .. } => *bend,
            _ => panic!("sine node"),
        };
        assert!((bend_of(&graph) - 2.0_f32.powf(2.0 / 12.0)).abs() < 1e-3);
        // Stop / Seek reset: the wheel is centred, the range stays.
        graph.reset();
        assert_eq!(bend_of(&graph), 1.0);
    }

    #[test]
    fn reset_controllers_rests_member_channels_without_changing_channel_zero_cutoff() {
        use std::sync::{Arc, Mutex};
        type MidiLog = Arc<Mutex<Vec<(u8, u8, u8, u8)>>>;
        #[derive(Debug, Default)]
        struct MidiRecorder {
            messages: MidiLog,
        }
        impl Instrument for MidiRecorder {
            fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
            fn note_on(&mut self, _note: u8, _velocity: u8) {}
            fn note_off(&mut self, _note: u8) {}
            fn pitch_bend(&mut self, _value: u16) {}
            fn control_change(&mut self, _controller: u8, _value: u8) {}
            fn program_change(&mut self, _program: u8) {}
            fn all_notes_off(&mut self) {}
            fn reset(&mut self) {}
            fn midi_message(&mut self, channel: u8, command: u8, data1: u8, data2: u8) {
                self.messages
                    .lock()
                    .unwrap()
                    .push((channel, command, data1, data2));
            }
        }
        let messages = Arc::new(Mutex::new(Vec::new()));
        let mut builder = GraphBuilder::new(48_000);
        let mut node = NodeSpec::midi(7);
        node.source = Source::SoundFont {
            instrument: Box::new(MidiRecorder {
                messages: Arc::clone(&messages),
            }),
        };
        builder.add_node(node).add_node(NodeSpec::master(99));
        builder.route(7, 99, 1.0);
        let mut graph = builder.build().unwrap();
        graph.reset();
        let sent = messages.lock().unwrap().clone();
        assert!(sent.contains(&(0, 0xE0, 0, 64)));
        assert!(
            !sent.contains(&(0, 0xB0, 74, 64)),
            "channel 0 CC74 is filter cutoff"
        );
        for channel in 1..16u8 {
            assert!(sent.contains(&(channel, 0xE0, 0, 64)));
            assert!(sent.contains(&(channel, 0xB0, 1, 0)));
            assert!(sent.contains(&(channel, 0xB0, 74, 64)));
            assert!(sent.contains(&(channel, 0xD0, 0, 0)));
            assert!(sent.contains(&(channel, 0xB0, 64, 0)));
        }
    }

    #[test]
    fn full_zone_member_expression_seek_fits_worker_midi_packet() {
        use crate::arrangement_schedule::ArrangementSchedule;
        use crate::engine::{EngineCommand, create_engine};
        use crate::live_plugin::{LIVE_MIDI_CAPACITY, LiveMidiMessage, live_plugin_pair};
        use crate::sequencer::ArrangementSequencer;
        let (effect, mut worker) = live_plugin_pair();
        let mut builder = GraphBuilder::new(48_000);
        let mut node = NodeSpec::midi(1);
        node.source = Source::Silence;
        node.effects.set_input_instrument(effect, 0);
        builder.add_node(node).add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        let live = |channel, message| EngineCommand::LiveMidi {
            node: 1,
            channel,
            message,
        };
        let mut events = Vec::new();
        for channel in 1..16u8 {
            events.push((0, live(channel, LiveMidiMessage::NoteOn(60, 100))));
            events.push((0, live(channel, LiveMidiMessage::PitchBend(9000))));
            events.push((0, live(channel, LiveMidiMessage::PolyPressure(60, 70))));
            events.push((0, live(channel, LiveMidiMessage::ControlChange(74, 100))));
            events.push((240, live(channel, LiveMidiMessage::NoteOff(60))));
        }
        let mut setup = Vec::new();
        for channel in 0..16u8 {
            for (controller, value) in daw_core::pitch_bend_range_rpn(12) {
                setup.push(live(
                    channel,
                    LiveMidiMessage::ControlChange(controller, value),
                ));
            }
        }
        let schedule = ArrangementSchedule::new(events, Vec::new()).with_setup(setup);
        let mut graph = builder.build().unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = create_engine(graph);
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut block = [0.0_f32; 128 * 2];
        engine.process_interleaved(&mut block, 2);
        let sent = worker.recv().expect("worker received first block");
        assert_eq!(
            worker.missed_blocks(),
            0,
            "combined seek packet overflowed the worker block"
        );
        assert_eq!(
            usize::from(sent.midi_count),
            236,
            "combined seek packet event count"
        );
        assert!(
            usize::from(sent.midi_count) < LIVE_MIDI_CAPACITY,
            "combined seek packet should retain headroom"
        );
        let mut note_ons = 0;
        let mut panics = 0;
        for event in &sent.midi[..usize::from(sent.midi_count)] {
            match event.kind {
                1 => note_ons += 1,
                2 => panics += 1,
                _ => {}
            }
        }
        assert_eq!(note_ons, 15);
        assert_eq!(panics, 1);
    }

    #[test]
    fn full_zone_boundary_seek_bounds_chase_and_does_not_resurrect_ending_notes() {
        use crate::arrangement_schedule::ArrangementSchedule;
        use crate::engine::{EngineCommand, create_engine};
        use crate::live_plugin::{LIVE_MIDI_CAPACITY, LiveMidiMessage, live_plugin_pair};
        use crate::sequencer::ArrangementSequencer;
        let (effect, mut worker) = live_plugin_pair();
        let mut builder = GraphBuilder::new(48_000);
        let mut node = NodeSpec::midi(1);
        node.source = Source::Silence;
        node.effects.set_input_instrument(effect, 0);
        builder.add_node(node).add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        let live = |channel, message| EngineCommand::LiveMidi {
            node: 1,
            channel,
            message,
        };
        let mut events = Vec::new();
        for channel in 1..16u8 {
            events.push((0, live(channel, LiveMidiMessage::NoteOn(60, 100))));
            events.push((
                0,
                live(
                    channel,
                    LiveMidiMessage::PitchBend(9_000 + u16::from(channel)),
                ),
            ));
            events.push((0, live(channel, LiveMidiMessage::PolyPressure(60, 70))));
            events.push((0, live(channel, LiveMidiMessage::ControlChange(74, 100))));
            events.push((240, live(channel, LiveMidiMessage::NoteOff(60))));
            events.push((240, live(channel, LiveMidiMessage::NoteOn(67, 100))));
            events.push((
                240,
                live(
                    channel,
                    LiveMidiMessage::PitchBend(8_000 + u16::from(channel)),
                ),
            ));
            events.push((240, live(channel, LiveMidiMessage::PolyPressure(67, 60))));
            events.push((240, live(channel, LiveMidiMessage::ControlChange(74, 90))));
            events.push((480, live(channel, LiveMidiMessage::NoteOff(67))));
        }
        let mut setup = Vec::new();
        for channel in 0..16u8 {
            for (controller, value) in daw_core::pitch_bend_range_rpn(12) {
                setup.push(live(
                    channel,
                    LiveMidiMessage::ControlChange(controller, value),
                ));
            }
        }
        let schedule = ArrangementSchedule::new(events, Vec::new()).with_setup(setup);
        let mut graph = builder.build().unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = create_engine(graph);
        controller.seek_arrangement(240, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut block = [0.0_f32; 128 * 2];
        engine.process_interleaved(&mut block, 2);
        let sent = worker.recv().expect("worker received boundary seek block");
        assert_eq!(
            worker.missed_blocks(),
            0,
            "boundary seek overflowed the worker packet"
        );
        let count = usize::from(sent.midi_count);
        assert_eq!(
            count, 281,
            "boundary seek should drop resurrected ending notes and stay bounded: {count}"
        );
        let mut old_onsets = 0;
        let mut new_onsets = 0;
        for event in &sent.midi[..count] {
            if event.kind == 1 {
                if event.note == 60 {
                    old_onsets += 1;
                }
                if event.note == 67 {
                    new_onsets += 1;
                }
            }
        }
        assert_eq!(new_onsets, 15);
        assert_eq!(
            old_onsets, 0,
            "chase resurrected notes that ended at the seek frame"
        );
        assert!(count < LIVE_MIDI_CAPACITY);
    }

    #[test]
    fn session_graph_reset_preserves_configured_bend_range_before_first_member_bend() {
        use crate::engine::{EngineCommand, create_engine};
        use crate::live_plugin::{LiveMidiMessage, live_plugin_pair};
        let (effect, mut worker) = live_plugin_pair();
        let mut builder = GraphBuilder::new(48_000);
        let mut node = NodeSpec::midi(1);
        node.source = Source::Silence;
        node.effects.set_input_instrument(effect, 0);
        node.apply_pitch_bend_range_on_channel(1, 12);
        builder.add_node(node).add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        let graph = builder.build().unwrap();
        let (mut controller, mut engine) = create_engine(graph);
        controller
            .immediate(EngineCommand::Seek { project_frame: 0 })
            .unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        controller
            .immediate(EngineCommand::LiveMidi {
                node: 1,
                channel: 1,
                message: LiveMidiMessage::PitchBend(12_288),
            })
            .unwrap();
        controller
            .immediate(EngineCommand::LiveMidi {
                node: 1,
                channel: 1,
                message: LiveMidiMessage::NoteOn(60, 100),
            })
            .unwrap();
        let mut block = [0.0_f32; 128 * 2];
        engine.process_interleaved(&mut block, 2);
        let sent = worker.recv().expect("worker received seek/play block");
        assert_eq!(worker.missed_blocks(), 0);
        let events = &sent.midi[..usize::from(sent.midi_count)];
        let rpn = events
            .iter()
            .position(|event| {
                event.kind == 6 && event.channel == 1 && event.note == 6 && event.velocity == 12
            })
            .expect("configured RPN range 12 must survive the Session Seek graph reset");
        let bend = events
            .iter()
            .position(|event| {
                event.kind == 4 && event.channel == 1 && event.note == 0 && event.velocity == 96
            })
            .expect("first half-up member bend must be in the first packet");
        assert!(rpn < bend, "RPN setup must precede the first member bend");
        controller
            .immediate(EngineCommand::LiveMidi {
                node: 1,
                channel: 1,
                message: LiveMidiMessage::ChannelPanic,
            })
            .unwrap();
        controller
            .immediate(EngineCommand::LiveMidi {
                node: 1,
                channel: 1,
                message: LiveMidiMessage::PitchBend(12_288),
            })
            .unwrap();
        let mut next = [0.0_f32; 128 * 2];
        engine.process_interleaved(&mut next, 2);
        let second = worker.recv().expect("worker received clip-switch block");
        assert_eq!(worker.missed_blocks(), 0);
        assert!(
            second.midi[..usize::from(second.midi_count)]
                .iter()
                .any(|event| {
                    event.kind == 4 && event.channel == 1 && event.note == 0 && event.velocity == 96
                }),
            "second half-up bend after clip switch must reach the worker"
        );
    }

    #[test]
    fn production_arrangement_full_zone_onset_and_boundary_seeks_fit_worker() {
        use crate::arrangement_schedule::ArrangementSchedule;
        use crate::engine::{EngineCommand, create_engine};
        use crate::live_plugin::{LiveMidiMessage, live_plugin_pair};
        use crate::sequencer::ArrangementSequencer;
        for boundary in [false, true] {
            let (effect, mut worker) = live_plugin_pair();
            let mut builder = GraphBuilder::new(48_000);
            let mut node = NodeSpec::midi(1);
            node.source = Source::Silence;
            node.effects.set_input_instrument(effect, 0);
            for channel in 0..16u8 {
                node.apply_pitch_bend_range_on_channel(channel, 12);
            }
            builder.add_node(node).add_node(NodeSpec::master(2));
            builder.route(1, 2, 1.0);
            let live = |channel, message| EngineCommand::LiveMidi {
                node: 1,
                channel,
                message,
            };
            let mut events = Vec::new();
            for channel in 1..16u8 {
                events.push((0, live(channel, LiveMidiMessage::NoteOn(60, 100))));
                events.push((
                    0,
                    live(
                        channel,
                        LiveMidiMessage::PitchBend(9_000 + u16::from(channel)),
                    ),
                ));
                events.push((0, live(channel, LiveMidiMessage::PolyPressure(60, 70))));
                events.push((0, live(channel, LiveMidiMessage::ControlChange(74, 100))));
                events.push((240, live(channel, LiveMidiMessage::NoteOff(60))));
                if boundary {
                    events.push((240, live(channel, LiveMidiMessage::NoteOn(67, 100))));
                    events.push((
                        240,
                        live(
                            channel,
                            LiveMidiMessage::PitchBend(8_000 + u16::from(channel)),
                        ),
                    ));
                    events.push((240, live(channel, LiveMidiMessage::PolyPressure(67, 60))));
                    events.push((240, live(channel, LiveMidiMessage::ControlChange(74, 90))));
                    events.push((480, live(channel, LiveMidiMessage::NoteOff(67))));
                }
            }
            let mut setup = Vec::new();
            for channel in 0..16u8 {
                for (controller, value) in daw_core::pitch_bend_range_rpn(12) {
                    setup.push(live(
                        channel,
                        LiveMidiMessage::ControlChange(controller, value),
                    ));
                }
            }
            let schedule = ArrangementSchedule::new(events, Vec::new()).with_setup(setup);
            let mut graph = builder.build().unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&schedule));
            let (mut controller, mut engine) = create_engine(graph);
            controller
                .seek_arrangement(if boundary { 240 } else { 0 }, 1)
                .unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            let mut block = [0.0_f32; 128 * 2];
            engine.process_interleaved(&mut block, 2);
            let sent = worker
                .recv()
                .expect("worker received production seek block");
            assert_eq!(
                worker.missed_blocks(),
                0,
                "production seek overflowed worker (boundary={boundary})"
            );
            let count = usize::from(sent.midi_count);
            let expected = if boundary { 281 } else { 236 };
            assert_eq!(
                count, expected,
                "unexpected production packet count (boundary={boundary})"
            );
            let mut intended_onsets = 0;
            let mut old_onsets = 0;
            let mut panics = 0;
            for event in &sent.midi[..count] {
                if event.kind == 1 {
                    if (!boundary && event.note == 60) || (boundary && event.note == 67) {
                        intended_onsets += 1;
                    }
                    if boundary && event.note == 60 {
                        old_onsets += 1;
                    }
                }
                if event.kind == 2 {
                    panics += 1;
                }
            }
            assert_eq!(
                intended_onsets, 15,
                "missing intended onsets (boundary={boundary})"
            );
            if boundary {
                assert_eq!(old_onsets, 0);
            }
            assert_eq!(
                panics, 1,
                "expected only the graph-reset panic (boundary={boundary})"
            );
        }
    }

    #[test]
    fn production_arrangement_pre_boundary_seeks_stay_within_worker_capacity() {
        use crate::arrangement_schedule::ArrangementSchedule;
        use crate::engine::{EngineCommand, create_engine};
        use crate::live_plugin::{LIVE_MIDI_CAPACITY, LiveMidiMessage, live_plugin_pair};
        use crate::sequencer::ArrangementSequencer;
        for seek_frame in 113_u64..=239 {
            let (effect, mut worker) = live_plugin_pair();
            let mut builder = GraphBuilder::new(48_000);
            let mut node = NodeSpec::midi(1);
            node.source = Source::Silence;
            node.effects.set_input_instrument(effect, 0);
            for channel in 0..16u8 {
                node.apply_pitch_bend_range_on_channel(channel, 12);
            }
            builder.add_node(node).add_node(NodeSpec::master(2));
            builder.route(1, 2, 1.0);
            let live = |channel, message| EngineCommand::LiveMidi {
                node: 1,
                channel,
                message,
            };
            let mut events = Vec::new();
            for channel in 1..16u8 {
                events.push((0, live(channel, LiveMidiMessage::NoteOn(60, 100))));
                events.push((
                    0,
                    live(
                        channel,
                        LiveMidiMessage::PitchBend(9_000 + u16::from(channel)),
                    ),
                ));
                events.push((0, live(channel, LiveMidiMessage::PolyPressure(60, 70))));
                events.push((0, live(channel, LiveMidiMessage::ControlChange(74, 100))));
                events.push((240, live(channel, LiveMidiMessage::NoteOff(60))));
                events.push((240, live(channel, LiveMidiMessage::NoteOn(67, 100))));
                events.push((
                    240,
                    live(
                        channel,
                        LiveMidiMessage::PitchBend(8_000 + u16::from(channel)),
                    ),
                ));
                events.push((240, live(channel, LiveMidiMessage::PolyPressure(67, 60))));
                events.push((240, live(channel, LiveMidiMessage::ControlChange(74, 90))));
                events.push((480, live(channel, LiveMidiMessage::NoteOff(67))));
            }
            for (controller, value) in [(7, 100), (10, 64), (11, 127), (71, 0), (74, 0)] {
                events.push((
                    480,
                    live(0, LiveMidiMessage::ControlChange(controller, value)),
                ));
            }
            let mut setup = Vec::new();
            for channel in 0..16u8 {
                for (controller, value) in daw_core::pitch_bend_range_rpn(12) {
                    setup.push(live(
                        channel,
                        LiveMidiMessage::ControlChange(controller, value),
                    ));
                }
            }
            let schedule = ArrangementSchedule::new(events, Vec::new()).with_setup(setup);
            let mut graph = builder.build().unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&schedule));
            let (mut controller, mut engine) = create_engine(graph);
            controller.seek_arrangement(seek_frame, 1).unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            let mut block = [0.0_f32; 128 * 2];
            engine.process_interleaved(&mut block, 2);
            let sent = worker
                .recv()
                .expect("worker received pre-boundary seek block");
            assert_eq!(
                worker.missed_blocks(),
                0,
                "pre-boundary seek at {seek_frame} overflowed the worker"
            );
            let count = usize::from(sent.midi_count);
            assert!(
                count <= LIVE_MIDI_CAPACITY,
                "packet at {seek_frame} exceeded capacity: {count}"
            );
            let events = &sent.midi[..count];
            let panics = events.iter().filter(|event| event.kind == 2).count();
            assert_eq!(
                panics, 1,
                "overflow panic at pre-boundary seek {seek_frame}"
            );
            for channel in 0..16u8 {
                for (controller, value) in daw_core::pitch_bend_range_rpn(12) {
                    assert!(
                        events.iter().any(|event| {
                            event.kind == 6
                                && event.channel == channel
                                && event.note == controller
                                && event.velocity == value
                                && event.offset == 0
                        }),
                        "missing RPN {controller}={value} on channel {channel} at seek {seek_frame}"
                    );
                }
            }
            let new_offset = (240 - seek_frame) as u8;
            let old_onsets = events
                .iter()
                .filter(|event| event.kind == 1 && event.note == 60)
                .count();
            let new_onsets = events
                .iter()
                .filter(|event| event.kind == 1 && event.note == 67 && event.offset == new_offset)
                .count();
            assert_eq!(old_onsets, 15, "old onsets at seek {seek_frame}");
            assert_eq!(new_onsets, 15, "new onsets at seek {seek_frame}");
            for channel in 1..16u8 {
                let has = |kind: u8, note: u8, velocity: u8, offset: u8, wanted_channel: u8| {
                    events.iter().any(|event| {
                        event.kind == kind
                            && event.channel == wanted_channel
                            && event.note == note
                            && event.velocity == velocity
                            && event.offset == offset
                    })
                };
                let old_pitch = 9_000 + u16::from(channel);
                let new_pitch = 8_000 + u16::from(channel);
                assert!(has(
                    4,
                    (old_pitch & 0x7F) as u8,
                    (old_pitch >> 7) as u8,
                    0,
                    channel
                ));
                assert!(has(
                    4,
                    (new_pitch & 0x7F) as u8,
                    (new_pitch >> 7) as u8,
                    new_offset,
                    channel
                ));
                assert!(has(6, 74, 100, 0, channel));
                assert!(has(6, 74, 90, new_offset, channel));
                assert!(has(8, 60, 70, 0, channel));
                assert!(has(8, 67, 60, new_offset, channel));
                assert!(has(1, 60, 100, 0, channel));
                assert!(has(0, 60, 0, new_offset, channel));
                assert!(has(1, 67, 100, new_offset, channel));
            }
        }
    }

    #[test]
    fn reused_worker_full_zone_backward_seek_stays_bounded_after_controller_activity() {
        use crate::arrangement_schedule::ArrangementSchedule;
        use crate::engine::{EngineCommand, create_engine};
        use crate::live_plugin::{LIVE_MIDI_CAPACITY, LiveMidiMessage, live_plugin_pair};
        use crate::sequencer::ArrangementSequencer;
        let (effect, mut worker) = live_plugin_pair();
        let mut builder = GraphBuilder::new(48_000);
        let mut node = NodeSpec::midi(1);
        node.source = Source::Silence;
        node.effects.set_input_instrument(effect, 0);
        for channel in 0..16u8 {
            node.apply_pitch_bend_range_on_channel(channel, 12);
        }
        builder.add_node(node).add_node(NodeSpec::master(2));
        builder.route(1, 2, 1.0);
        let live = |channel, message| EngineCommand::LiveMidi {
            node: 1,
            channel,
            message,
        };
        let mut events = Vec::new();
        for channel in 1..16u8 {
            events.push((0, live(channel, LiveMidiMessage::NoteOn(60, 100))));
            events.push((
                0,
                live(
                    channel,
                    LiveMidiMessage::PitchBend(9_000 + u16::from(channel)),
                ),
            ));
            events.push((0, live(channel, LiveMidiMessage::PolyPressure(60, 70))));
            events.push((0, live(channel, LiveMidiMessage::ControlChange(74, 100))));
            events.push((240, live(channel, LiveMidiMessage::NoteOff(60))));
            events.push((240, live(channel, LiveMidiMessage::NoteOn(67, 100))));
            events.push((
                240,
                live(
                    channel,
                    LiveMidiMessage::PitchBend(8_000 + u16::from(channel)),
                ),
            ));
            events.push((240, live(channel, LiveMidiMessage::PolyPressure(67, 60))));
            events.push((240, live(channel, LiveMidiMessage::ControlChange(74, 90))));
            events.push((480, live(channel, LiveMidiMessage::NoteOff(67))));
        }
        for (controller, value) in [
            (2, 80),
            (4, 70),
            (5, 50),
            (7, 100),
            (10, 64),
            (11, 127),
            (71, 0),
            (74, 0),
        ] {
            events.push((
                480,
                live(0, LiveMidiMessage::ControlChange(controller, value)),
            ));
        }
        let mut setup = Vec::new();
        for channel in 0..16u8 {
            for (controller, value) in daw_core::pitch_bend_range_rpn(12) {
                setup.push(live(
                    channel,
                    LiveMidiMessage::ControlChange(controller, value),
                ));
            }
        }
        let schedule = ArrangementSchedule::new(events, Vec::new()).with_setup(setup);
        let mut graph = builder.build().unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = create_engine(graph);
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut block = [0.0_f32; 128 * 2];
        engine.process_interleaved(&mut block, 2);
        let opening = worker
            .recv()
            .expect("initial arrangement block reached worker");
        assert!(opening.midi_count > 0);
        // Play prior non-default controller activity while the worker is
        // already running; no later chase cleans it until the backward seek.
        for channel in 1..16u8 {
            controller
                .immediate(live(channel, LiveMidiMessage::ChannelPressure(90)))
                .unwrap();
        }
        for message in [
            LiveMidiMessage::PitchBend(12_000),
            LiveMidiMessage::ControlChange(1, 80),
            LiveMidiMessage::ChannelPressure(90),
            LiveMidiMessage::Sustain(127),
            LiveMidiMessage::ControlChange(2, 80),
            LiveMidiMessage::ControlChange(4, 70),
            LiveMidiMessage::ControlChange(5, 50),
            LiveMidiMessage::ControlChange(7, 80),
            LiveMidiMessage::ControlChange(10, 30),
            LiveMidiMessage::ControlChange(11, 90),
            LiveMidiMessage::ControlChange(71, 100),
            LiveMidiMessage::ControlChange(74, 50),
        ] {
            controller.immediate(live(0, message)).unwrap();
        }
        engine.process_interleaved(&mut block, 2);
        let first = worker.recv().expect("prior activity block reached worker");
        let first_master: Vec<_> = first.midi[..usize::from(first.midi_count)]
            .iter()
            .filter(|event| event.channel == 0)
            .map(|event| (event.kind, event.note, event.velocity))
            .collect();
        assert!(
            first.midi[..usize::from(first.midi_count)]
                .iter()
                .any(|event| {
                    event.kind == 6 && event.channel == 0 && event.note == 7 && event.velocity == 80
                }),
            "prior controller activity must reach the worker; master {first_master:?}"
        );
        controller.seek_arrangement(239, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut block, 2);
        let sent = worker
            .recv()
            .expect("reused worker received backward seek block");
        assert_eq!(
            worker.missed_blocks(),
            0,
            "reused worker overflows after prior controller activity"
        );
        let count = usize::from(sent.midi_count);
        assert!(
            count <= LIVE_MIDI_CAPACITY,
            "backward seek after activity exceeded capacity: {count}"
        );
        let events = &sent.midi[..count];
        assert_eq!(
            events.iter().filter(|event| event.kind == 2).count(),
            1,
            "overflow substituted a second panic"
        );
        for channel in 0..16u8 {
            for (controller, value) in daw_core::pitch_bend_range_rpn(12) {
                assert!(
                    events.iter().any(|event| {
                        event.kind == 6
                            && event.channel == channel
                            && event.note == controller
                            && event.velocity == value
                            && event.offset == 0
                    }),
                    "missing RPN {controller}={value} on channel {channel}"
                );
            }
        }
        for channel in 1..16u8 {
            assert!(
                events.iter().any(|event| {
                    event.kind == 7 && event.channel == channel && event.velocity == 0
                }),
                "missing member channel-pressure rest for channel {channel}"
            );
            assert!(events.iter().any(|event| {
                event.kind == 1 && event.channel == channel && event.note == 60 && event.offset == 0
            }));
            assert!(events.iter().any(|event| {
                event.kind == 1 && event.channel == channel && event.note == 67 && event.offset == 1
            }));
        }
        let master_events: Vec<_> = events
            .iter()
            .filter(|event| event.channel == 0)
            .map(|event| (event.offset, event.kind, event.note, event.velocity))
            .collect();
        for (controller, value) in [
            (2, 0),
            (4, 0),
            (5, 0),
            (7, 100),
            (10, 64),
            (11, 127),
            (71, 0),
            (74, 0),
        ] {
            assert!(
                events.iter().any(|event| {
                    event.kind == 6
                        && event.channel == 0
                        && event.note == controller
                        && event.velocity == value
                        && event.offset == 0
                }),
                "missing ordinary controller chase rest CC{controller}={value}; count {count}; master events {master_events:?}"
            );
        }
        let master_cc121 = events.iter().any(|event| {
            event.kind == 6
                && event.channel == 0
                && event.note == 121
                && event.velocity == 0
                && event.offset == 0
        });
        let explicit_master_rests = [(4, 0, 64), (6, 1, 0), (7, 0, 0), (3, 64, 0)]
            .into_iter()
            .all(|(kind, note, velocity)| {
                events.iter().any(|event| {
                    event.kind == kind
                        && event.channel == 0
                        && event.note == note
                        && event.velocity == velocity
                        && event.offset == 0
                })
            });
        assert!(
            !master_cc121,
            "master reset must use explicit backend-neutral controller rests, not CC121 compaction"
        );
        assert!(
            explicit_master_rests,
            "master controller reset was lost under capacity compaction"
        );
    }

    #[test]
    fn full_zone_seek_restores_many_ordinary_controllers_without_overflow() {
        use crate::arrangement_schedule::ArrangementSchedule;
        use crate::engine::{EngineCommand, create_engine};
        use crate::live_plugin::{LIVE_MIDI_CAPACITY, LiveMidiMessage, live_plugin_pair};
        use crate::sequencer::ArrangementSequencer;
        let controllers: Vec<(u8, u8, u8)> = (0..96_u8)
            .filter(|cc| {
                !matches!(
                    cc,
                    0 | 1 | 6 | 7 | 10 | 11 | 32 | 38 | 64 | 74 | 96..=101 | 120..=127
                )
            })
            .map(|cc| (cc, 8_u8 + cc % 100, 1_u8 + cc % 100))
            .take(64)
            .collect();
        for seek_frame in [0_u64, 113, 239] {
            let (effect, mut worker) = live_plugin_pair();
            let mut builder = GraphBuilder::new(48_000);
            let mut node = NodeSpec::midi(1);
            node.source = Source::Silence;
            node.effects.set_input_instrument(effect, 0);
            for channel in 0..16u8 {
                node.apply_pitch_bend_range_on_channel(channel, 12);
            }
            builder.add_node(node).add_node(NodeSpec::master(2));
            builder.route(1, 2, 1.0);
            let live = |channel, message| EngineCommand::LiveMidi {
                node: 1,
                channel,
                message,
            };
            let mut events = Vec::new();
            for channel in 1..16u8 {
                events.push((0, live(channel, LiveMidiMessage::NoteOn(60, 100))));
                events.push((
                    0,
                    live(
                        channel,
                        LiveMidiMessage::PitchBend(9_000 + u16::from(channel)),
                    ),
                ));
                events.push((0, live(channel, LiveMidiMessage::PolyPressure(60, 70))));
                events.push((0, live(channel, LiveMidiMessage::ControlChange(74, 100))));
                events.push((240, live(channel, LiveMidiMessage::NoteOff(60))));
                events.push((240, live(channel, LiveMidiMessage::NoteOn(67, 100))));
                events.push((
                    240,
                    live(
                        channel,
                        LiveMidiMessage::PitchBend(8_000 + u16::from(channel)),
                    ),
                ));
                events.push((240, live(channel, LiveMidiMessage::PolyPressure(67, 60))));
                events.push((240, live(channel, LiveMidiMessage::ControlChange(74, 90))));
                events.push((480, live(channel, LiveMidiMessage::NoteOff(67))));
            }
            for &(controller, future_value, _) in &controllers {
                events.push((
                    480,
                    live(0, LiveMidiMessage::ControlChange(controller, future_value)),
                ));
            }
            let mut setup = Vec::new();
            for channel in 0..16u8 {
                for (controller, value) in daw_core::pitch_bend_range_rpn(12) {
                    setup.push(live(
                        channel,
                        LiveMidiMessage::ControlChange(controller, value),
                    ));
                }
            }
            let schedule = ArrangementSchedule::new(events, Vec::new()).with_setup(setup);
            let mut graph = builder.build().unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&schedule));
            let (mut controller, mut engine) = create_engine(graph);
            controller.seek_arrangement(0, 1).unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            let mut block = [0.0_f32; 128 * 2];
            engine.process_interleaved(&mut block, 2);
            let _opening = worker.recv().expect("opening block");
            for &(cc, _, live_value) in &controllers {
                controller
                    .immediate(live(0, LiveMidiMessage::ControlChange(cc, live_value)))
                    .unwrap();
            }
            for message in [
                LiveMidiMessage::PitchBend(12_000),
                LiveMidiMessage::ControlChange(1, 80),
                LiveMidiMessage::ChannelPressure(90),
                LiveMidiMessage::Sustain(127),
            ] {
                controller.immediate(live(0, message)).unwrap();
            }
            engine.process_interleaved(&mut block, 2);
            let _ = worker.recv().expect("activity block");
            controller.seek_arrangement(seek_frame, 1).unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            engine.process_interleaved(&mut block, 2);
            let sent = worker.recv().expect("chase block");
            assert_eq!(
                worker.missed_blocks(),
                0,
                "many-controller chase overflowed at seek {seek_frame}"
            );
            let count = usize::from(sent.midi_count);
            assert!(count <= LIVE_MIDI_CAPACITY);
            let events = &sent.midi[..count];
            assert_eq!(events.iter().filter(|event| event.kind == 2).count(), 1);
            for &(controller, _, _) in &controllers {
                assert!(
                    events.iter().any(|event| {
                        event.kind == 6
                            && event.channel == 0
                            && event.note == controller
                            && event.velocity == 0
                            && event.offset == 0
                    }),
                    "missing rest CC{controller} at seek {seek_frame}; count {count}"
                );
            }
            assert!(
                !events
                    .iter()
                    .any(|event| { event.kind == 6 && event.channel == 0 && event.note == 121 }),
                "CC121 folding must not replace explicit rests"
            );
            for channel in 1..16u8 {
                assert!(events.iter().any(|event| {
                    event.kind == 1 && event.channel == channel && event.offset == 0
                }));
                assert!(events.iter().any(|event| {
                    event.kind == 7 && event.channel == channel && event.velocity == 0
                }));
            }
        }
    }

    #[test]
    fn sound_font_node_receives_midi_and_routes_audio_to_master() {
        let mut builder = GraphBuilder::new(48_000);
        let mut node = NodeSpec::midi(7);
        node.source = Source::SoundFont {
            instrument: Box::new(RecordingInstrument::default()),
        };
        builder.add_node(node).add_node(NodeSpec::master(99));
        builder.route(7, 99, 1.0);
        let mut graph = builder.build().unwrap();

        // note_on sets the mock instrument's output level to 0.4, which must
        // travel through the DAG to the master output.
        graph.note_on(7, 60, 100);
        assert_eq!(graph.render_frame(0).left, 0.4);
        graph.note_off(7, 60);
        assert_eq!(graph.render_frame(1), StereoFrame::ZERO);
        graph.note_on(7, 64, 127);
        graph.all_notes_off(7);
        assert_eq!(graph.render_frame(2), StereoFrame::ZERO);
    }

    /// Transport Stop/Seek goes through `Graph::reset`, which must restart the
    /// SAMPLER's round robin, not only silence its voices. Otherwise the next
    /// play continues the old cycle and the same saved passage renders
    /// differently.
    #[test]
    fn stop_and_seek_restart_the_sampler_round_robin() {
        use crate::sampler::{
            SamplerInstrument, SamplerParams, SamplerShared, SamplerZoneSample, SamplerZoneSet,
        };
        use std::sync::Arc;

        let pcm = |level: f32| -> Arc<[StereoFrame]> {
            (0..4_800)
                .map(|_| StereoFrame {
                    left: level,
                    right: level,
                })
                .collect::<Vec<_>>()
                .into()
        };
        let zones = || {
            let layer = |level: f32, position: u8| SamplerZoneSample {
                frames: pcm(level),
                key_low: 60,
                key_high: 60,
                vel_low: 0,
                vel_high: 127,
                root_note: 60,
                gain: 1.0,
                tune_st: 0.0,
                group: 1,
                seq_position: position,
                region: None,
                one_shot: false,
            };
            Arc::new(SamplerZoneSet::new(
                vec![layer(0.5, 1), layer(0.2, 2)],
                daw_core::RoundRobinMode::Cycle,
                0,
            ))
        };
        let build = || {
            let mut builder = GraphBuilder::new(48_000);
            let mut node = NodeSpec::midi(7);
            // Production wraps every native device in `AutomatedInstrument`,
            // so build the node exactly that way and let the test prove the
            // wrapper forwards the Stop/Seek hook to the sampler inside.
            let mut spec = daw_core::BuiltinInstrument::sampler(Default::default());
            spec.uid = 42;
            let sampler =
                SamplerInstrument::new(48_000, None, SamplerShared::new(SamplerParams::default()))
                    .with_zones(Some(zones()));
            node.source = Source::SoundFont {
                instrument: crate::instruments::AutomatedInstrument::wrap(&spec, Box::new(sampler)),
            };
            builder.add_node(node).add_node(NodeSpec::master(99));
            builder.route(7, 99, 1.0);
            builder.build().unwrap()
        };
        let play = |graph: &mut AudioGraph, frame: &mut u64| -> Vec<f32> {
            graph.note_on(7, 60, 127);
            let mut audio = Vec::new();
            for _ in 0..64 {
                audio.push(graph.render_frame(*frame).left);
                *frame += 1;
            }
            graph.all_notes_off(7);
            for _ in 0..640 {
                graph.render_frame(*frame);
                *frame += 1;
            }
            audio
        };
        let peak = |audio: &[f32]| audio.iter().fold(0.0_f32, |p, v| p.max(v.abs()));

        let mut graph = build();
        let mut frame = 0;
        let first_hit = play(&mut graph, &mut frame);
        graph.reset(); // Stop / Seek
        let after_reset = play(&mut graph, &mut frame);
        assert_eq!(
            after_reset, first_hit,
            "Stop/Seek restarts the round robin at position 1"
        );

        // The same two plays without the reset land on position 2, which
        // proves the assertion above is not trivially true.
        let mut unreset = build();
        let mut unreset_frame = 0;
        let unreset_first = play(&mut unreset, &mut unreset_frame);
        let unreset_second = play(&mut unreset, &mut unreset_frame);
        assert!(
            peak(&unreset_second) < peak(&unreset_first) * 0.75,
            "the uninterrupted cycle moved to round-robin position 2"
        );
    }
}

#[cfg(test)]
mod drum_pad_route_tests {
    use super::*;
    use crate::drum_rack::{DrumRackInstrument, DrumRackParams, DrumRackShared, PADS};

    fn test_graph(routed: bool) -> AudioGraph {
        let one_shot = |gain| -> std::sync::Arc<[StereoFrame]> {
            (0..256)
                .map(|index| {
                    let sample = gain * (index as f32 * 0.1).sin();
                    StereoFrame {
                        left: sample,
                        right: -sample,
                    }
                })
                .collect::<Vec<_>>()
                .into()
        };
        let rack_node = |id, kick, snare| {
            let mut node = NodeSpec::midi(id);
            let mut samples = std::array::from_fn::<_, PADS, _>(|_| None);
            if kick {
                samples[0] = Some(one_shot(0.25));
            }
            if snare {
                samples[1] = Some(one_shot(0.6));
            }
            node.source = Source::SoundFont {
                instrument: Box::new(DrumRackInstrument::new(
                    48_000,
                    samples,
                    DrumRackShared::new(DrumRackParams::default()),
                )),
            };
            node
        };
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(rack_node(1, true, routed));
        let mut bus = NodeSpec::returns(3);
        bus.gain = 0.4;
        bus.pan = -0.3;
        builder.add_node(bus);
        builder.add_node(NodeSpec::master(4));
        builder.route(1, 4, 1.0).route(3, 4, 1.0);
        if routed {
            builder.route_drum_pad(1, 1, 3, 1.0);
        } else {
            builder.add_node(rack_node(2, false, true));
            builder.route(2, 3, 1.0);
        }
        let mut graph = builder.build().unwrap();
        graph.note_on(1, 36, 81);
        graph.note_on(if routed { 1 } else { 2 }, 37, 112);
        graph
    }

    #[test]
    fn routed_drum_pad_matches_a_separate_track_in_frame_and_block_paths() {
        let mut separate = test_graph(false);
        let mut routed = test_graph(true);
        let mut routed_block = test_graph(true);
        let mut buffer = [StereoFrame::ZERO; 128];
        for start in [0_u64, 128, 256] {
            routed_block.render_block(start, &mut buffer);
            for (offset, sample) in buffer.iter().enumerate() {
                let frame = start + offset as u64;
                let expected = separate.render_frame(frame);
                let actual = routed.render_frame(frame);
                assert_eq!(
                    expected.left.to_bits(),
                    actual.left.to_bits(),
                    "frame {frame}"
                );
                assert_eq!(
                    expected.right.to_bits(),
                    actual.right.to_bits(),
                    "frame {frame}"
                );
                assert_eq!(
                    expected.left.to_bits(),
                    sample.left.to_bits(),
                    "block {frame}"
                );
                assert_eq!(
                    expected.right.to_bits(),
                    sample.right.to_bits(),
                    "block {frame}"
                );
            }
        }
        let strip = routed_block
            .nodes
            .iter()
            .position(|node| node.id == 3)
            .unwrap();
        assert!(routed_block.node_peaks[strip] > 0.0);
    }
}
