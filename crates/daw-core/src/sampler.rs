// SPDX-License-Identifier: GPL-3.0-or-later
//! Saved state for the native SAMPLER device: one sample played across the
//! keyboard with start/end, loop, ADSR, a low-pass filter and glide.
//!
//! Data only; `daw-engine` turns it into realtime voices. Every field has a
//! serde default so the format can grow without breaking saved projects.

use serde::{Deserialize, Serialize};

use crate::drum_rack::SampleRef;

fn root() -> u8 {
    60
}
fn one() -> f32 {
    1.0
}
fn attack() -> f32 {
    0.002
}
fn decay() -> f32 {
    0.3
}
fn release() -> f32 {
    0.25
}
fn cutoff() -> f32 {
    20_000.0
}
fn velocity() -> f32 {
    0.8
}
fn loop_start() -> f32 {
    0.25
}

/// Saved SAMPLER parameters. Fractions (`start`, `end`, `loop_*`) are of the
/// decoded sample's length, so they survive a project sample-rate change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SamplerState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample: Option<SampleRef>,
    /// MIDI note that plays the sample at its recorded pitch.
    #[serde(default = "root")]
    pub root_note: u8,
    /// Coarse tune in semitones, -24..=24.
    #[serde(default)]
    pub tune_st: f32,
    /// Fine tune in cents, -100..=100.
    #[serde(default)]
    pub fine_ct: f32,
    /// Play region start, 0..1 of the sample.
    #[serde(default)]
    pub start: f32,
    /// Play region end, 0..1 of the sample (greater than `start`).
    #[serde(default = "one")]
    pub end: f32,
    #[serde(default)]
    pub loop_on: bool,
    #[serde(default = "loop_start")]
    pub loop_start: f32,
    #[serde(default = "one")]
    pub loop_end: f32,
    /// Envelope attack, decay and release in seconds; sustain is 0..=1.
    #[serde(default = "attack")]
    pub attack_s: f32,
    #[serde(default = "decay")]
    pub decay_s: f32,
    #[serde(default = "one")]
    pub sustain: f32,
    #[serde(default = "release")]
    pub release_s: f32,
    /// Low-pass cutoff in Hz, 20..=20000 (20000 is fully open).
    #[serde(default = "cutoff")]
    pub cutoff_hz: f32,
    /// Filter resonance, 0..=1.
    #[serde(default)]
    pub resonance: f32,
    /// How much velocity changes level, 0 (none) ..= 1 (full).
    #[serde(default = "velocity")]
    pub velocity_sens: f32,
    /// One voice with legato and glide instead of 16-voice polyphony.
    #[serde(default)]
    pub mono: bool,
    /// Glide time in seconds (mono only).
    #[serde(default)]
    pub glide_s: f32,
    /// Output gain, linear 0..=2.
    #[serde(default = "one")]
    pub gain: f32,
}

impl Default for SamplerState {
    fn default() -> Self {
        Self {
            sample: None,
            root_note: root(),
            tune_st: 0.0,
            fine_ct: 0.0,
            start: 0.0,
            end: 1.0,
            loop_on: false,
            loop_start: loop_start(),
            loop_end: 1.0,
            attack_s: attack(),
            decay_s: decay(),
            sustain: 1.0,
            release_s: release(),
            cutoff_hz: cutoff(),
            resonance: 0.0,
            velocity_sens: velocity(),
            mono: false,
            glide_s: 0.0,
            gain: 1.0,
        }
    }
}

impl SamplerState {
    /// A sampler that plays `sample` with default settings.
    pub fn with_sample(sample: SampleRef) -> Self {
        Self {
            sample: Some(sample),
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampler_round_trips_and_missing_fields_use_defaults() {
        let mut state = SamplerState::with_sample(SampleRef::File {
            path: "pad.wav".into(),
        });
        state.loop_on = true;
        state.mono = true;
        state.cutoff_hz = 1_200.0;
        let text = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<SamplerState>(&text).unwrap(), state);
        assert_eq!(
            serde_json::from_str::<SamplerState>("{}").unwrap(),
            SamplerState::default()
        );
        assert!(
            !serde_json::to_string(&SamplerState::default())
                .unwrap()
                .contains("sample\"")
        );
    }
}
