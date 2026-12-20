// SPDX-License-Identifier: GPL-3.0-or-later
//! Settings of the beat effects pack (marathon 06): DELAY, FILTER,
//! SATURATOR, LIMITER and BITCRUSH.
//!
//! They live in one nested [`BeatFxParams`] on every [`crate::BuiltinEffect`]
//! (written only when it differs from the defaults, so EQ/COMP/reverb files
//! do not grow). Every value is live: the engine reads it from the
//! effect's lock-free parameter bank ([`crate::EffectParam`]); discrete
//! choices travel there as their index in `ALL`.

use serde::{Deserialize, Serialize};

/// Tempo-synced or free delay time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DelaySync {
    /// The DELAY's `delay_ms` knob.
    Free,
    D32,
    D16,
    D16Dotted,
    D8Triplet,
    D8,
    #[default]
    D8Dotted,
    D4,
    D4Dotted,
    D2,
    Bar,
}

impl DelaySync {
    pub const ALL: [Self; 11] = [
        Self::Free,
        Self::D32,
        Self::D16,
        Self::D16Dotted,
        Self::D8Triplet,
        Self::D8,
        Self::D8Dotted,
        Self::D4,
        Self::D4Dotted,
        Self::D2,
        Self::Bar,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Free => "FREE",
            Self::D32 => "1/32",
            Self::D16 => "1/16",
            Self::D16Dotted => "1/16D",
            Self::D8Triplet => "1/8T",
            Self::D8 => "1/8",
            Self::D8Dotted => "1/8D",
            Self::D4 => "1/4",
            Self::D4Dotted => "1/4D",
            Self::D2 => "1/2",
            Self::Bar => "1 BAR",
        }
    }

    /// Length in quarter notes; `None` for free time. A bar is
    /// `quarters_per_bar` long (4 in 4/4).
    pub fn quarters(self, quarters_per_bar: f32) -> Option<f32> {
        Some(match self {
            Self::Free => return None,
            Self::D32 => 0.125,
            Self::D16 => 0.25,
            Self::D16Dotted => 0.375,
            Self::D8Triplet => 1.0 / 3.0,
            Self::D8 => 0.5,
            Self::D8Dotted => 0.75,
            Self::D4 => 1.0,
            Self::D4Dotted => 1.5,
            Self::D2 => 2.0,
            Self::Bar => quarters_per_bar,
        })
    }
}

/// FILTER response.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilterMode {
    #[default]
    LowPass,
    HighPass,
    BandPass,
    Notch,
}

impl FilterMode {
    pub const ALL: [Self; 4] = [Self::LowPass, Self::HighPass, Self::BandPass, Self::Notch];

    pub fn label(self) -> &'static str {
        match self {
            Self::LowPass => "LP",
            Self::HighPass => "HP",
            Self::BandPass => "BP",
            Self::Notch => "NOTCH",
        }
    }
}

/// FILTER LFO rate: synced to the song position, or free in Hz.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LfoSync {
    /// The FILTER's `lfo_hz` knob.
    Free,
    L16,
    L8,
    L4,
    L2,
    #[default]
    Bar,
    Bars2,
    Bars4,
}

impl LfoSync {
    pub const ALL: [Self; 8] = [
        Self::Free,
        Self::L16,
        Self::L8,
        Self::L4,
        Self::L2,
        Self::Bar,
        Self::Bars2,
        Self::Bars4,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Free => "FREE",
            Self::L16 => "1/16",
            Self::L8 => "1/8",
            Self::L4 => "1/4",
            Self::L2 => "1/2",
            Self::Bar => "1 BAR",
            Self::Bars2 => "2 BARS",
            Self::Bars4 => "4 BARS",
        }
    }

    /// Period in quarter notes; `None` for free rate.
    pub fn quarters(self, quarters_per_bar: f32) -> Option<f32> {
        Some(match self {
            Self::Free => return None,
            Self::L16 => 0.25,
            Self::L8 => 0.5,
            Self::L4 => 1.0,
            Self::L2 => 2.0,
            Self::Bar => quarters_per_bar,
            Self::Bars2 => 2.0 * quarters_per_bar,
            Self::Bars4 => 4.0 * quarters_per_bar,
        })
    }
}

/// FILTER LFO waveform.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LfoShape {
    #[default]
    Sine,
    Triangle,
    Square,
}

impl LfoShape {
    pub const ALL: [Self; 3] = [Self::Sine, Self::Triangle, Self::Square];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sine => "SINE",
            Self::Triangle => "TRI",
            Self::Square => "SQR",
        }
    }
}

/// SATURATOR transfer curve.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SatCurve {
    /// tanh.
    #[default]
    Soft,
    /// Hard clip at full scale.
    Hard,
    /// Asymmetric, gentle.
    Tape,
}

impl SatCurve {
    pub const ALL: [Self; 3] = [Self::Soft, Self::Hard, Self::Tape];

    pub fn label(self) -> &'static str {
        match self {
            Self::Soft => "SOFT",
            Self::Hard => "HARD",
            Self::Tape => "TAPE",
        }
    }
}

/// Index of a discrete choice as stored in the parameter bank.
pub fn choice_index<T: PartialEq + Copy>(all: &[T], value: T) -> f32 {
    all.iter().position(|v| *v == value).unwrap_or(0) as f32
}

/// The choice a bank value names (rounded, clamped to the list).
pub fn choice_at<T: Copy>(all: &[T], value: f32) -> T {
    let index = if value.is_finite() {
        value.round().clamp(0.0, (all.len() - 1) as f32) as usize
    } else {
        0
    };
    all[index]
}

/// Knobs of the five beat devices. Each device uses its own fields; WET
/// is the shared `BuiltinEffect::wet` and the LIMITER's release is the
/// shared `BuiltinEffect::release_ms`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BeatFxParams {
    // DELAY
    pub delay_sync: DelaySync,
    /// Free delay time in ms (1..=2000).
    pub delay_ms: f32,
    /// 0..=0.95.
    pub feedback: f32,
    pub ping_pong: bool,
    /// Feedback-path high-pass (20..=2000 Hz).
    pub delay_hp_hz: f32,
    /// Feedback-path low-pass (500..=20000 Hz).
    pub delay_lp_hz: f32,
    // FILTER
    pub filter_mode: FilterMode,
    /// 24 dB/oct (two cascaded stages) instead of 12.
    pub slope_24: bool,
    /// 20..=20000 Hz.
    pub cutoff_hz: f32,
    /// 0..=1.
    pub resonance: f32,
    /// Pre-filter tanh drive, 0..=24 dB.
    pub filter_drive_db: f32,
    pub lfo_sync: LfoSync,
    /// Free LFO rate, 0.05..=20 Hz.
    pub lfo_hz: f32,
    /// 0..=1 of ±4 octaves.
    pub lfo_depth: f32,
    pub lfo_shape: LfoShape,
    // SATURATOR
    /// 0..=36 dB.
    pub sat_drive_db: f32,
    pub sat_curve: SatCurve,
    /// Tilt, -6..=6 dB (positive is brighter).
    pub sat_tone_db: f32,
    /// -24..=6 dB.
    pub sat_output_db: f32,
    // LIMITER
    /// -12..=0 dBFS.
    pub ceiling_db: f32,
    /// Input gain, 0..=24 dB.
    pub limiter_gain_db: f32,
    // BITCRUSH
    /// 1..=16, continuous.
    pub bits: f32,
    /// Sample-and-hold factor, 1..=50.
    pub downsample: f32,
    #[serde(skip_serializing_if = "ChorusParams::is_default")]
    pub chorus: ChorusParams,
    #[serde(skip_serializing_if = "FlangerParams::is_default")]
    pub flanger: FlangerParams,
    #[serde(skip_serializing_if = "PhaserParams::is_default")]
    pub phaser: PhaserParams,
    #[serde(skip_serializing_if = "AutoPanParams::is_default")]
    pub auto_pan: AutoPanParams,
}

impl Default for BeatFxParams {
    fn default() -> Self {
        Self {
            delay_sync: DelaySync::D8Dotted,
            delay_ms: 375.0,
            feedback: 0.35,
            ping_pong: false,
            delay_hp_hz: 20.0,
            delay_lp_hz: 20_000.0,
            filter_mode: FilterMode::LowPass,
            slope_24: true,
            cutoff_hz: 20_000.0,
            resonance: 0.0,
            filter_drive_db: 0.0,
            lfo_sync: LfoSync::Bar,
            lfo_hz: 1.0,
            lfo_depth: 0.0,
            lfo_shape: LfoShape::Sine,
            sat_drive_db: 6.0,
            sat_curve: SatCurve::Soft,
            sat_tone_db: 0.0,
            sat_output_db: 0.0,
            ceiling_db: -0.3,
            limiter_gain_db: 0.0,
            bits: 8.0,
            downsample: 1.0,
            chorus: ChorusParams::default(),
            flanger: FlangerParams::default(),
            phaser: PhaserParams::default(),
            auto_pan: AutoPanParams::default(),
        }
    }
}

impl BeatFxParams {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Native chorus controls. Beat-effect stores omit the default block.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChorusParams {
    pub voices: u8,
    pub sync: LfoSync,
    pub rate_hz: f32,
    pub depth: f32,
    pub delay_ms: f32,
    pub spread: f32,
    pub feedback: f32,
    pub ensemble: bool,
}

impl Default for ChorusParams {
    fn default() -> Self {
        Self {
            voices: 2,
            sync: LfoSync::Free,
            rate_hz: 0.45,
            depth: 0.35,
            delay_ms: 15.0,
            spread: 0.7,
            feedback: 0.1,
            ensemble: false,
        }
    }
}

impl ChorusParams {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Saved controls for the native flanger. Missing settings load as defaults.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FlangerParams {
    pub sync: LfoSync,
    pub rate_hz: f32,
    /// How far the sweep moves, 0..=1.
    pub depth: f32,
    /// Longest delay of the sweep, in milliseconds (0.1..=10). In
    /// through-zero mode it is the full width of the sweep around the
    /// delayed dry reference.
    pub delay_ms: f32,
    /// Bipolar feedback (-0.95..=0.95).
    pub feedback: f32,
    /// Delay the dry path by a fixed reference so the wet sweep can pass
    /// through it. Adds reported, compensated latency; changing it
    /// rebuilds the graph.
    pub through_zero: bool,
}

impl Default for FlangerParams {
    fn default() -> Self {
        Self {
            sync: LfoSync::Free,
            rate_hz: 0.25,
            depth: 0.5,
            delay_ms: 5.05,
            feedback: 0.5,
            through_zero: false,
        }
    }
}

impl FlangerParams {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Saved controls for the native phaser. Missing settings load as defaults.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhaserParams {
    /// First-order all-pass stages, 2..=12.
    pub stages: u8,
    pub sync: LfoSync,
    pub rate_hz: f32,
    /// Sweep width, 0..=1 of ±3 octaves around the centre.
    pub depth: f32,
    /// Centre of the sweep, 100..=8000 Hz.
    pub centre_hz: f32,
    /// Bipolar feedback (-0.95..=0.95).
    pub feedback: f32,
    /// Right-channel modulation offset, 0..=180 degrees.
    pub stereo_deg: f32,
}

impl Default for PhaserParams {
    fn default() -> Self {
        Self {
            stages: 4,
            sync: LfoSync::Free,
            rate_hz: 0.5,
            depth: 0.6,
            centre_hz: 800.0,
            feedback: 0.3,
            stereo_deg: 90.0,
        }
    }
}

impl PhaserParams {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// AUTO PAN / TREMOLO modulation waveform.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModShape {
    #[default]
    Sine,
    Triangle,
    Square,
    Saw,
}

impl ModShape {
    pub const ALL: [Self; 4] = [Self::Sine, Self::Triangle, Self::Square, Self::Saw];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sine => "SINE",
            Self::Triangle => "TRI",
            Self::Square => "SQR",
            Self::Saw => "SAW",
        }
    }
}

/// AUTO PAN / TREMOLO: move the level of both channels, or the balance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutoPanMode {
    Tremolo,
    #[default]
    Pan,
}

impl AutoPanMode {
    pub const ALL: [Self; 2] = [Self::Tremolo, Self::Pan];

    pub fn label(self) -> &'static str {
        match self {
            Self::Tremolo => "TREMOLO",
            Self::Pan => "PAN",
        }
    }
}

/// Saved controls for AUTO PAN / TREMOLO. Missing settings load as defaults.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoPanParams {
    pub mode: AutoPanMode,
    pub shape: ModShape,
    pub sync: LfoSync,
    pub rate_hz: f32,
    /// 0..=1. Zero leaves the signal untouched.
    pub depth: f32,
    /// Offset of the cycle against the beat, 0..=360 degrees.
    pub phase_deg: f32,
}

impl Default for AutoPanParams {
    fn default() -> Self {
        Self {
            mode: AutoPanMode::Pan,
            shape: ModShape::Sine,
            sync: LfoSync::L4,
            rate_hz: 1.0,
            depth: 0.5,
            phase_deg: 0.0,
        }
    }
}

impl AutoPanParams {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[cfg(test)]
mod modulation_settings_tests {
    use super::*;

    #[test]
    fn flanger_settings_default_omission_and_round_trip() {
        let legacy = serde_json::to_value(BeatFxParams::default()).unwrap();
        assert!(legacy.get("flanger").is_none());
        let mut settings: BeatFxParams = serde_json::from_value(legacy).unwrap();
        assert_eq!(settings.flanger, FlangerParams::default());
        settings.flanger.delay_ms = 0.1;
        settings.flanger.feedback = -0.95;
        settings.flanger.through_zero = true;
        let serialized = serde_json::to_string(&settings).unwrap();
        let restored: BeatFxParams = serde_json::from_str(&serialized).unwrap();
        assert_eq!(restored, settings);
    }

    #[test]
    fn phaser_and_auto_pan_settings_default_omission_and_round_trip() {
        let legacy = serde_json::to_value(BeatFxParams::default()).unwrap();
        assert!(legacy.get("phaser").is_none());
        assert!(legacy.get("auto_pan").is_none());
        let mut settings: BeatFxParams = serde_json::from_value(legacy).unwrap();
        assert_eq!(settings.phaser, PhaserParams::default());
        assert_eq!(settings.auto_pan, AutoPanParams::default());
        settings.phaser.stages = 12;
        settings.phaser.stereo_deg = 180.0;
        settings.auto_pan.mode = AutoPanMode::Tremolo;
        settings.auto_pan.shape = ModShape::Saw;
        let serialized = serde_json::to_string(&settings).unwrap();
        let restored: BeatFxParams = serde_json::from_str(&serialized).unwrap();
        assert_eq!(restored, settings);
        // A partial block (an older or hand-edited file) fills the rest.
        let partial: PhaserParams = serde_json::from_str(r#"{"stages":6}"#).unwrap();
        assert_eq!(partial.stages, 6);
        assert_eq!(partial.centre_hz, PhaserParams::default().centre_hz);
    }
}
