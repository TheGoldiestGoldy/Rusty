// SPDX-License-Identifier: GPL-3.0-or-later
use crate::MusicalTime;
use serde::{Deserialize, Serialize};
use std::num::{NonZeroU32, NonZeroU64};

/// Timing of a performed Session clip, whose independent contents travel in
/// the enclosing Arrangement clip. Its Arrangement duration marks the end
/// of the performance segment; the original clip loop has its own length.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapturedSessionClip {
    pub loop_ticks: NonZeroU64,
    pub phase_ticks: u64,
    /// Tick phase of an independent envelope measured at the cue.
    pub launch_age_ticks: u64,
    pub start_offset_ns: i64,
    pub end_offset_ns: i64,
    pub cue: CapturedSessionCue,
    /// A linked follow stop processes due MIDI at the boundary before
    /// releasing its voice, unlike an explicit track stop.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub follow_stop: bool,
    /// Equal for successive cues of the same original clip. A real relaunch
    /// of that clip cancels its own outgoing crossfade.
    pub source_clip: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_audio: Option<CapturedAudioState>,
}

/// Audio loop and gain state immediately before the first captured sample.
/// Keep positions in source-clock frames so same-rate replay is exact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CapturedAudioState {
    pub sample_rate: NonZeroU32,
    pub position: u64,
    pub frames_to_wrap: u64,
    pub loop_frames: NonZeroU64,
    pub voice_gain: u8,
    pub track_gate: u8,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub falling: bool,
}

impl CapturedAudioState {
    pub fn playback_position(self, rate: u32) -> (u64, u64) {
        let length = self.rescale(self.loop_frames.get(), rate).max(1);
        (self.rescale(self.position, rate).min(length - 1), length)
    }

    pub fn rescale(self, frames: u64, rate: u32) -> u64 {
        let saved_rate = u128::from(self.sample_rate.get());
        let scaled = (u128::from(frames) * u128::from(rate) + saved_rate / 2) / saved_rate;
        u64::try_from(scaled).unwrap_or(u64::MAX)
    }
}

/// Gates, audio crossfades and repeat retriggers differ in the Session lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapturedSessionCue {
    Initial,
    OpeningTail,
    Launch,
    Follow,
    Repeat,
}

/// A control move with its realized sample position and channel identity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CapturedSessionMixerEvent {
    pub tick: MusicalTime,
    pub offset_ns: i64,
    pub channel: CapturedMixerChannel,
    pub action: CapturedMixerAction,
}

impl CapturedSessionMixerEvent {
    pub(crate) fn is_valid(&self) -> bool {
        self.tick.ticks() >= 0
            && self.offset_ns.unsigned_abs() <= 1_000_000_000
            && match self.action {
                CapturedMixerAction::Volume { gain, .. } => (0.0..=4.0).contains(&gain),
                CapturedMixerAction::Pan(pan) => (-1.0..=1.0).contains(&pan),
                CapturedMixerAction::Route { gain, .. } => (0.0..=4.0).contains(&gain),
                CapturedMixerAction::Audible(_) | CapturedMixerAction::RouteAudible { .. } => true,
            }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapturedMixerChannel {
    Master,
    Track(u64),
    SessionMidi(u64),
    Monitor(u64),
    AudioInsert(u64),
    Group(u64),
    Return(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapturedMixerAction {
    Volume {
        gain: f32,
        ramp_ns: u64,
    },
    Pan(f32),
    Audible(bool),
    Route {
        return_id: Option<u64>,
        gain: f32,
        instant: bool,
    },
    RouteAudible {
        return_id: u64,
        audible: bool,
    },
}

/// Owned by one take. Hosts ignore this pass when its recorded Arrangement
/// clips have all been removed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CapturedSessionMix {
    pub clips: Vec<u64>,
    pub events: Vec<CapturedSessionMixerEvent>,
}

pub const MAX_MIXER_EVENTS: usize = 131_072;

impl CapturedSessionClip {
    pub(crate) fn is_valid(&self) -> bool {
        let valid_opening = self.opening_audio.is_none_or(|audio| {
            matches!(
                self.cue,
                CapturedSessionCue::Initial | CapturedSessionCue::OpeningTail
            ) && audio.position < audio.loop_frames.get()
                && audio.track_gate <= 128
                && audio.voice_gain <= 128
        }) && (self.cue != CapturedSessionCue::OpeningTail
            || self.opening_audio.is_some());
        valid_opening
            && self.source_clip > 0
            && self.loop_ticks.get() <= i64::MAX as u64
            && self.phase_ticks <= self.loop_ticks.get()
            && self.launch_age_ticks <= i64::MAX as u64
            && self.start_offset_ns.unsigned_abs() <= 1_000_000_000
            && self.end_offset_ns.unsigned_abs() <= 1_000_000_000
    }

    pub fn loop_duration(&self) -> i64 {
        i64::try_from(self.loop_ticks.get()).unwrap_or(i64::MAX)
    }

    pub fn phase(&self) -> i64 {
        i64::try_from(self.phase_ticks).unwrap_or(i64::MAX)
    }

    pub fn launch_age(&self) -> i64 {
        i64::try_from(self.launch_age_ticks).unwrap_or(i64::MAX)
    }
}
