// SPDX-License-Identifier: GPL-3.0-or-later
//! Settings of the UTILITY channel device: gain, balance, stereo width,
//! mono fold, bass mono, phase, L/R swap and a DC filter.
//!
//! Every value is live: the engine reads it from the effect's lock-free
//! parameter bank ([`crate::EffectParam`]); the fields here are what the
//! project file stores and what the UI edits.

use serde::{Deserialize, Serialize};

/// Channel polarity of the UTILITY device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UtilityPhase {
    #[default]
    Normal,
    InvertLeft,
    InvertRight,
    Both,
}

impl UtilityPhase {
    pub const ALL: [Self; 4] = [
        Self::Normal,
        Self::InvertLeft,
        Self::InvertRight,
        Self::Both,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::InvertLeft => "INVERT L",
            Self::InvertRight => "INVERT R",
            Self::Both => "INVERT L+R",
        }
    }

    pub const fn inverts_left(self) -> bool {
        matches!(self, Self::InvertLeft | Self::Both)
    }

    pub const fn inverts_right(self) -> bool {
        matches!(self, Self::InvertRight | Self::Both)
    }
}

/// Knobs of the UTILITY device. The whole block is omitted from effect
/// stores while it is at its defaults, so older projects and non-UTILITY
/// devices do not grow.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UtilityParams {
    /// Channel gain, -60..=24 dB. -60 is presented as -INF (silence).
    pub gain_db: f32,
    /// Balance, -1 (left) ..= 1 (right); 0 is centre.
    pub pan: f32,
    /// Stereo width multiplier, 0 = mono sum ..= 2 (200 %).
    pub width: f32,
    /// Fold the whole channel to mono.
    pub mono: bool,
    /// Bass mono cutoff in Hz; 0 is off.
    pub bass_mono_hz: f32,
    pub phase: UtilityPhase,
    pub swap: bool,
    /// Removes DC and sub-audio rumble (one-pole high-pass at 10 Hz).
    pub dc_filter: bool,
}

impl Default for UtilityParams {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            pan: 0.0,
            width: 1.0,
            mono: false,
            bass_mono_hz: 0.0,
            phase: UtilityPhase::Normal,
            swap: false,
            dc_filter: false,
        }
    }
}

impl UtilityParams {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Clamp values loaded from a hand-edited or older file.
    pub fn sanitized(mut self) -> Self {
        self.gain_db = clamp_finite(self.gain_db, -60.0, 24.0);
        self.pan = clamp_finite(self.pan, -1.0, 1.0);
        self.width = clamp_finite(self.width, 0.0, 2.0);
        self.bass_mono_hz = bass_cutoff_from_hz(self.bass_mono_hz);
        self
    }

    /// Gain as a linear amplitude. The bottom of the knob is silence.
    pub fn gain_amplitude(&self) -> f32 {
        gain_amplitude_from_db(self.gain_db)
    }
}

/// Shared dB-to-amplitude mapping for UTILITY gain. -60 dB and below is
/// silence; every other value is a normal amplitude.
pub fn gain_amplitude_from_db(db: f32) -> f32 {
    let db = if db.is_finite() { db } else { -60.0 };
    if db <= -59.5 {
        0.0
    } else {
        10_f32.powf(db.clamp(-60.0, 24.0) / 20.0)
    }
}

/// The one bass-mono mapping used by the UI, saved data, manual DSP and
/// automation: 0 or below is off; everything else is 50-500 Hz.
pub fn bass_cutoff_from_hz(hz: f32) -> f32 {
    if !hz.is_finite() || hz <= 1.0 {
        0.0
    } else {
        hz.clamp(50.0, 500.0)
    }
}

fn clamp_finite(value: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_unity_and_store_as_absent() {
        let params = UtilityParams::default();
        assert!(params.is_default());
        assert_eq!(params.gain_amplitude(), 1.0);
        assert_eq!(params.width, 1.0);
        assert!(!params.phase.inverts_left() && !params.phase.inverts_right());
        let json = serde_json::to_string(&params).unwrap();
        assert!(json.contains("\"gain_db\":0.0"));
    }

    #[test]
    fn gain_floor_is_silence_and_phase_labels_cover_the_choices() {
        let mut params = UtilityParams {
            gain_db: -60.0,
            ..Default::default()
        };
        assert_eq!(params.gain_amplitude(), 0.0);
        params.gain_db = 6.0;
        assert!((params.gain_amplitude() - 1.995_262).abs() < 1e-4);
        for (phase, left, right) in [
            (UtilityPhase::Normal, false, false),
            (UtilityPhase::InvertLeft, true, false),
            (UtilityPhase::InvertRight, false, true),
            (UtilityPhase::Both, true, true),
        ] {
            assert_eq!(phase.inverts_left(), left);
            assert_eq!(phase.inverts_right(), right);
        }
        assert_eq!(UtilityPhase::ALL.len(), 4);
    }
}
