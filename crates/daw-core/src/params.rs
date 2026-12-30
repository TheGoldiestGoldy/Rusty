// SPDX-License-Identifier: GPL-3.0-or-later
//! Addressable parameters (live edits, later automation).
//!
//! Every value a knob can change while the song plays has a [`ParamId`]:
//! the track, the device on that track (an effect's stable `uid`, the
//! instrument, or the mixer) and an index within that device. Built-in
//! effects use one fixed layout for every kind ([`EffectParam`]), so the
//! engine's lock-free parameter bank and this list agree on indices.

use crate::model::{
    AutomationTarget, BuiltinEffect, BuiltinEffectKind, MidiEffect, MidiEffectKind, Project, Track,
    TrackKind,
};

/// Device number of a track's instrument in a [`ParamId`].
pub const INSTRUMENT_DEVICE: u64 = 0;
/// Device number of a track's mixer strip (volume, pan) in a [`ParamId`].
pub const MIXER_DEVICE: u64 = u64::MAX;

/// One automatable parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ParamId {
    pub track: u64,
    /// Effect uid, [`INSTRUMENT_DEVICE`] or [`MIXER_DEVICE`].
    pub device: u64,
    pub index: u16,
}

/// Name, range and default of one parameter, for automation and display.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamInfo {
    pub id: ParamId,
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
}

/// Display unit of a parameter's stored value.
///
/// `Percent` parameters are stored as fractions (0.0..=1.0); the unit only
/// describes presentation and does not change the value used by the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamUnit {
    Unitless,
    Percent,
    /// Percent stored directly as 0..=100 (or another percentage range).
    PercentPoints,
    Decibels,
    Seconds,
    Milliseconds,
    Hertz,
    Ratio,
    Choice,
    Boolean,
    Bits,
    Multiplier,
    Cents,
    Semitones,
}

/// Mapping between a parameter's stored range and normalized 0.0..=1.0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamTaper {
    Linear,
    /// Equal knob travel covers equal ratios. Both range endpoints are
    /// positive for every parameter using this taper.
    Logarithmic,
    /// Whole-number choices or an off/on flag.
    Stepped,
}

/// Stable metadata for one parameter exposed by a built-in device kind.
///
/// `index` is the durable identity within that device kind; effect indices
/// match the existing [`EffectParam`] bank. Values and defaults remain in the
/// engine's native units; normalization is only an interchange/display view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeviceParamInfo {
    pub index: u16,
    pub name: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unit: ParamUnit,
    pub taper: ParamTaper,
}

/// Backward-compatible name for built-in effect metadata.
pub type EffectParamInfo = DeviceParamInfo;

impl DeviceParamInfo {
    /// Convert a stored value to normalized 0.0..=1.0, clamping values that
    /// are outside the contract. Non-finite input uses this parameter's
    /// default so malformed automation cannot propagate NaNs.
    pub fn normalize(self, value: f32) -> f32 {
        let value = if value.is_finite() {
            value.clamp(self.min, self.max)
        } else {
            self.default
        };
        let value = if self.taper == ParamTaper::Stepped {
            value.round().clamp(self.min, self.max)
        } else {
            value
        };
        match self.taper {
            ParamTaper::Linear | ParamTaper::Stepped => (value - self.min) / (self.max - self.min),
            ParamTaper::Logarithmic => (value / self.min).ln() / (self.max / self.min).ln(),
        }
        .clamp(0.0, 1.0)
    }

    /// Convert normalized 0.0..=1.0 to the stored value. Choice and boolean
    /// parameters land on a whole-number bank value.
    pub fn denormalize(self, normalized: f32) -> f32 {
        let normalized = if normalized.is_finite() {
            normalized.clamp(0.0, 1.0)
        } else {
            self.normalize(self.default)
        };
        let value = match self.taper {
            ParamTaper::Linear | ParamTaper::Stepped => {
                self.min + normalized * (self.max - self.min)
            }
            ParamTaper::Logarithmic => self.min * (normalized * (self.max / self.min).ln()).exp(),
        };
        if self.taper == ParamTaper::Stepped {
            value.round().clamp(self.min, self.max)
        } else {
            value.clamp(self.min, self.max)
        }
    }
}

/// Mixer parameter indices.
pub const MIXER_VOLUME: u16 = 0;
pub const MIXER_PAN: u16 = 1;

/// Cells in an effect's parameter bank. Indices 0..8 are the EQ band gains.
pub const EFFECT_PARAM_COUNT: usize = 98;

/// Fixed slots of a built-in effect's parameters (shared by every kind; a
/// kind uses the slots [`effect_params`] lists for it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum EffectParam {
    /// Band gain in dB; band `n` is index `n` (0..8).
    Gain0 = 0,
    Wet = 8,
    Decay = 9,
    Tone = 10,
    Threshold = 11,
    Ratio = 12,
    Attack = 13,
    Release = 14,
    Makeup = 15,
    KeyGain = 16,
    KeyHpf = 17,
    /// 1.0 monitors the filtered key.
    KeyListen = 18,
    /// DELAY: index into `DelaySync::ALL`.
    DelaySync = 19,
    DelayMs = 20,
    Feedback = 21,
    /// 1.0 bounces echoes between the channels.
    PingPong = 22,
    DelayHp = 23,
    DelayLp = 24,
    /// FILTER: index into `FilterMode::ALL`.
    FilterMode = 25,
    /// 1.0 is 24 dB/oct.
    Slope24 = 26,
    Cutoff = 27,
    Resonance = 28,
    FilterDrive = 29,
    /// Index into `LfoSync::ALL`.
    LfoSync = 30,
    LfoHz = 31,
    LfoDepth = 32,
    /// Index into `LfoShape::ALL`.
    LfoShape = 33,
    /// SATURATOR.
    SatDrive = 34,
    /// Index into `SatCurve::ALL`.
    SatCurve = 35,
    SatTone = 36,
    SatOutput = 37,
    /// LIMITER (release shares [`EffectParam::Release`]).
    Ceiling = 38,
    LimiterGain = 39,
    /// BITCRUSH.
    Bits = 40,
    Downsample = 41,
    ChorusDelay = 42,
    ChorusSpread = 43,
    ChorusFeedback = 44,
    ChorusVoices = 45,
    ChorusEnsemble = 46,
    /// UTILITY.
    UtilityGain = 47,
    UtilityPan = 48,
    UtilityWidth = 49,
    UtilityMono = 50,
    /// 0 is off; otherwise the bass-mono cutoff in Hz.
    UtilityBassMono = 51,
    /// Index into [`crate::UtilityPhase::ALL`].
    UtilityPhase = 52,
    UtilitySwap = 53,
    UtilityDc = 54,
    SpatialPredelay = 55,
    SpatialWidth = 56,
    GateRange = 57,
    GateHold = 58,
    GateHysteresis = 59,
    GateLookahead = 60,
    TransientAttack = 61,
    TransientSustain = 62,
    GlueRange = 63,
    GlueClip = 64,
    MbCross1 = 65,
    MbCross2 = 66,
    MbLowAbove = 67,
    MbLowAboveRatio = 68,
    MbLowBelow = 69,
    MbLowBelowRatio = 70,
    MbLowGain = 71,
    MbLowSolo = 72,
    MbMidAbove = 73,
    MbMidAboveRatio = 74,
    MbMidBelow = 75,
    MbMidBelowRatio = 76,
    MbMidGain = 77,
    MbMidSolo = 78,
    MbHighAbove = 79,
    MbHighAboveRatio = 80,
    MbHighBelow = 81,
    MbHighBelowRatio = 82,
    MbHighGain = 83,
    MbHighSolo = 84,
    MbOutput = 85,
    DeEssFreq = 86,
    DeEssRange = 87,
    /// FLANGER (rate, sync and depth share the LFO slots).
    FlangerDelay = 88,
    FlangerFeedback = 89,
    /// 1.0 delays the dry path so the sweep passes through it. Structural:
    /// it changes the reported latency, so it rebuilds the graph and is
    /// not automatable.
    FlangerThroughZero = 90,
    /// PHASER (rate, sync and depth share the LFO slots).
    PhaserStages = 91,
    PhaserCentre = 92,
    PhaserFeedback = 93,
    /// Right-channel modulation offset in degrees.
    PhaserStereo = 94,
    /// AUTO PAN: index into [`crate::ModShape::ALL`].
    ModShape = 95,
    /// AUTO PAN cycle offset in degrees.
    ModPhase = 96,
    /// AUTO PAN: index into [`crate::AutoPanMode::ALL`].
    AutoPanMode = 97,
}

impl EffectParam {
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// `(index, name, min, max)` of each parameter a kind exposes.
pub fn effect_params(kind: BuiltinEffectKind) -> &'static [(u16, &'static str, f32, f32)] {
    match kind {
        BuiltinEffectKind::Eq3 => &[
            (0, "Low", -24.0, 24.0),
            (1, "Mid", -24.0, 24.0),
            (2, "High", -24.0, 24.0),
        ],
        BuiltinEffectKind::Eq8 => &[
            (0, "45 Hz", -24.0, 24.0),
            (1, "90 Hz", -24.0, 24.0),
            (2, "180 Hz", -24.0, 24.0),
            (3, "350 Hz", -24.0, 24.0),
            (4, "700 Hz", -24.0, 24.0),
            (5, "1.4 kHz", -24.0, 24.0),
            (6, "3.2 kHz", -24.0, 24.0),
            (7, "9.5 kHz", -24.0, 24.0),
        ],
        BuiltinEffectKind::VocalReverb | BuiltinEffectKind::GuitarReverb => &[
            (8, "Mix", 0.0, 1.0),
            (9, "Decay", 0.2, 8.0),
            (10, "Damp", 0.0, 1.0),
        ],
        BuiltinEffectKind::Convolution => &[
            (8, "Mix", 0.0, 1.0),
            (10, "Damp", 0.0, 1.0),
            (55, "Predelay", 0.0, 500.0),
            (56, "Width", 0.0, 2.0),
        ],
        BuiltinEffectKind::PlateHall => &[
            (8, "Mix", 0.0, 1.0),
            (9, "Decay", 0.2, 8.0),
            (10, "Damp", 0.0, 1.0),
            (56, "Width", 0.0, 2.0),
        ],
        BuiltinEffectKind::Spectrum | BuiltinEffectKind::Tuner => &[],
        BuiltinEffectKind::Gate => &[
            (11, "Threshold", -80.0, 0.0),
            (57, "Range", -80.0, 0.0),
            (13, "Attack", 0.05, 100.0),
            (58, "Hold", 0.0, 500.0),
            (14, "Release", 25.0, 2000.0),
            (59, "Hysteresis", 0.0, 20.0),
            (60, "Lookahead", 0.0, 5.0),
            (8, "Mix", 0.0, 1.0),
            (16, "Key gain", -24.0, 24.0),
            (17, "Key HPF", 0.0, 500.0),
            (18, "Listen", 0.0, 1.0),
        ],
        BuiltinEffectKind::Transient => &[(61, "Attack", -1.0, 1.0), (62, "Sustain", -1.0, 1.0)],
        BuiltinEffectKind::Glue => &[
            (11, "Threshold", -40.0, 0.0),
            (12, "Ratio", 2.0, 10.0),
            (13, "Attack", 0.1, 30.0),
            (14, "Release", 50.0, 1200.0),
            (15, "Makeup", 0.0, 24.0),
            (63, "Range", 0.0, 24.0),
            (64, "Clip", 0.0, 1.0),
            (8, "Mix", 0.0, 1.0),
        ],
        BuiltinEffectKind::Multiband => &[
            (65, "Low split", 40.0, 1000.0),
            (66, "High split", 400.0, 16000.0),
            (13, "Attack", 0.1, 200.0),
            (14, "Release", 5.0, 2000.0),
            (67, "Low above", -60.0, 0.0),
            (68, "Low upper ratio", 0.5, 20.0),
            (69, "Low below", -80.0, 0.0),
            (70, "Low lower ratio", 0.25, 8.0),
            (71, "Low gain", -24.0, 24.0),
            (72, "Low solo", 0.0, 1.0),
            (73, "Mid above", -60.0, 0.0),
            (74, "Mid upper ratio", 0.5, 20.0),
            (75, "Mid below", -80.0, 0.0),
            (76, "Mid lower ratio", 0.25, 8.0),
            (77, "Mid gain", -24.0, 24.0),
            (78, "Mid solo", 0.0, 1.0),
            (79, "High above", -60.0, 0.0),
            (80, "High upper ratio", 0.5, 20.0),
            (81, "High below", -80.0, 0.0),
            (82, "High lower ratio", 0.25, 8.0),
            (83, "High gain", -24.0, 24.0),
            (84, "High solo", 0.0, 1.0),
            (85, "Output", -24.0, 24.0),
        ],
        BuiltinEffectKind::DeEss => &[
            (86, "Frequency", 2000.0, 12000.0),
            (11, "Threshold", -60.0, 0.0),
            (87, "Range", 0.0, 24.0),
            (18, "Listen", 0.0, 1.0),
        ],
        BuiltinEffectKind::Compressor => &[
            (11, "Threshold", -60.0, 0.0),
            (12, "Ratio", 1.0, 20.0),
            (13, "Attack", 0.1, 200.0),
            (14, "Release", 5.0, 2000.0),
            (15, "Makeup", 0.0, 24.0),
            (16, "Key gain", -24.0, 24.0),
            (17, "Key HPF", 0.0, 500.0),
            (18, "Listen", 0.0, 1.0),
        ],
        BuiltinEffectKind::Delay => &[
            (19, "Sync", 0.0, 10.0),
            (20, "Time", 1.0, 2000.0),
            (21, "Feedback", 0.0, 0.95),
            (22, "Ping-pong", 0.0, 1.0),
            (23, "HP", 20.0, 2000.0),
            (24, "LP", 500.0, 20000.0),
            (8, "Wet", 0.0, 1.0),
        ],
        BuiltinEffectKind::Filter => &[
            (25, "Mode", 0.0, 3.0),
            (26, "24 dB", 0.0, 1.0),
            (27, "Cutoff", 20.0, 20000.0),
            (28, "Resonance", 0.0, 1.0),
            (29, "Drive", 0.0, 24.0),
            (30, "LFO sync", 0.0, 7.0),
            (31, "LFO rate", 0.05, 20.0),
            (32, "LFO depth", 0.0, 1.0),
            (33, "LFO shape", 0.0, 2.0),
        ],
        BuiltinEffectKind::Saturator => &[
            (34, "Drive", 0.0, 36.0),
            (35, "Curve", 0.0, 2.0),
            (36, "Tone", -6.0, 6.0),
            (37, "Output", -24.0, 6.0),
            (8, "Wet", 0.0, 1.0),
        ],
        BuiltinEffectKind::Limiter => &[
            (39, "Gain", 0.0, 24.0),
            (38, "Ceiling", -12.0, 0.0),
            (14, "Release", 10.0, 1000.0),
        ],
        BuiltinEffectKind::Chorus => &[
            (31, "Rate", 0.05, 20.0),
            (30, "Sync", 0.0, 7.0),
            (32, "Depth", 0.0, 1.0),
            (42, "Delay", 2.0, 30.0),
            (43, "Spread", 0.0, 1.0),
            (44, "Feedback", -0.75, 0.75),
            (45, "Voices", 2.0, 4.0),
            (46, "Ensemble", 0.0, 1.0),
            (8, "Mix", 0.0, 1.0),
        ],
        BuiltinEffectKind::Flanger => &[
            (31, "Rate", 0.05, 20.0),
            (30, "Sync", 0.0, 7.0),
            (32, "Depth", 0.0, 1.0),
            (88, "Delay", 0.1, 10.0),
            (89, "Feedback", -0.95, 0.95),
            (90, "Through zero", 0.0, 1.0),
            (8, "Mix", 0.0, 1.0),
        ],
        BuiltinEffectKind::Phaser => &[
            (31, "Rate", 0.05, 20.0),
            (30, "Sync", 0.0, 7.0),
            (32, "Depth", 0.0, 1.0),
            (92, "Centre", 100.0, 8000.0),
            (93, "Feedback", -0.95, 0.95),
            (91, "Stages", 2.0, 12.0),
            (94, "Stereo", 0.0, 180.0),
            (8, "Mix", 0.0, 1.0),
        ],
        BuiltinEffectKind::AutoPan => &[
            (31, "Rate", 0.05, 20.0),
            (30, "Sync", 0.0, 7.0),
            (32, "Depth", 0.0, 1.0),
            (95, "Shape", 0.0, 3.0),
            (96, "Phase", 0.0, 360.0),
            (97, "Mode", 0.0, 1.0),
        ],
        BuiltinEffectKind::Bitcrusher => &[
            (40, "Bits", 1.0, 16.0),
            (41, "Downsample", 1.0, 50.0),
            (8, "Wet", 0.0, 1.0),
        ],
        BuiltinEffectKind::Utility => &[
            (47, "Gain", -60.0, 24.0),
            (48, "Pan", -1.0, 1.0),
            (49, "Width", 0.0, 2.0),
            (50, "Mono", 0.0, 1.0),
            (51, "Bass mono", 0.0, 500.0),
            (52, "Phase", 0.0, 3.0),
            (53, "Swap L/R", 0.0, 1.0),
            (54, "DC filter", 0.0, 1.0),
        ],
    }
}

/// Static metadata for the seven MIDI-FX devices. Values are physical units;
/// the engine keeps a fixed-capacity copy and never reads the project model on
/// the audio thread.
pub const MIDI_FX_DIVISION_NAMES: [&str; 18] = [
    "1 bar",
    "1/2",
    "1/4",
    "1/8",
    "1/16",
    "1/32",
    "1/8T",
    "1/16T",
    "1 bar dotted",
    "1/2 dotted",
    "1/4 dotted",
    "1/8 dotted",
    "1/16 dotted",
    "1/32 dotted",
    "1 bar T",
    "1/2T",
    "1/4T",
    "1/32T",
];

pub const MIDI_FX_DIVISION_QUARTERS: [f32; 18] = [
    4.0,
    2.0,
    1.0,
    0.5,
    0.25,
    0.125,
    1.0 / 3.0,
    1.0 / 6.0,
    6.0,
    3.0,
    1.5,
    0.75,
    0.375,
    0.1875,
    8.0 / 3.0,
    4.0 / 3.0,
    2.0 / 3.0,
    1.0 / 12.0,
];

pub fn midi_effect_params(kind: MidiEffectKind) -> &'static [(u16, &'static str, f32, f32)] {
    match kind {
        MidiEffectKind::Arp => &[
            (0, "Rate", 0.0, 17.0),
            (1, "Mode", 0.0, 8.0),
            (2, "Gate", 0.01, 2.0),
            (3, "Octaves", 1.0, 4.0),
            (4, "Steps", 1.0, 8.0),
            (5, "Transpose", -24.0, 24.0),
            (6, "Swing", 0.5, 0.75),
            (7, "Hold", 0.0, 1.0),
            (8, "Latch", 0.0, 1.0),
            (9, "Velocity mode", 0.0, 2.0),
            (10, "Clock", 0.0, 1.0),
            (11, "Free rate ms", 1.0, 2000.0),
            (12, "Retrigger", 0.0, 2.0),
            (13, "Fixed velocity", 1.0, 127.0),
            (14, "Velocity decay", 0.0, 1.0),
            (15, "Octave transpose", -24.0, 24.0),
        ],
        MidiEffectKind::Chord => &[
            (0, "Interval 1", -36.0, 36.0),
            (1, "Interval 2", -36.0, 36.0),
            (2, "Interval 3", -36.0, 36.0),
            (3, "Interval 4", -36.0, 36.0),
            (4, "Interval 5", -36.0, 36.0),
            (5, "Interval 6", -36.0, 36.0),
            (6, "In key", 0.0, 1.0),
            (7, "Strum ms", 0.0, 200.0),
            (8, "Velocity 1", 0.0, 2.0),
            (9, "Velocity 2", 0.0, 2.0),
            (10, "Velocity 3", 0.0, 2.0),
            (11, "Velocity 4", 0.0, 2.0),
            (12, "Velocity 5", 0.0, 2.0),
            (13, "Velocity 6", 0.0, 2.0),
        ],
        MidiEffectKind::Scale => &[
            (0, "Root", 0.0, 11.0),
            (1, "Scale", 0.0, 12.0),
            (2, "Fold", 0.0, 1.0),
            (3, "Project scale", 0.0, 1.0),
        ],
        MidiEffectKind::NoteLength => &[
            (0, "Length ms", 1.0, 2000.0),
            (1, "Sync", 0.0, 17.0),
            (2, "Note-off", 0.0, 1.0),
            (3, "Gate", 0.01, 1.0),
            (4, "Clock", 0.0, 1.0),
        ],
        MidiEffectKind::Random => &[
            (0, "Chance", 0.0, 1.0),
            (1, "Choices", 1.0, 12.0),
            (2, "Interval", -12.0, 12.0),
            (3, "Mode", 0.0, 1.0),
            (4, "Scale aware", 0.0, 1.0),
        ],
        MidiEffectKind::Velocity => &[
            (0, "Drive", -1.0, 1.0),
            (1, "Compand", -1.0, 1.0),
            (2, "Out low", 0.0, 127.0),
            (3, "Out high", 0.0, 127.0),
            (4, "Random", 0.0, 1.0),
            (5, "Curve", -1.0, 1.0),
        ],
        MidiEffectKind::Pitch => &[
            (0, "Transpose", -48.0, 48.0),
            (1, "Range low", 0.0, 127.0),
            (2, "Range high", 0.0, 127.0),
        ],
    }
}

/// Pure metadata lookup: no temporary device, heap allocation or UID generation.
pub fn midi_effect_param_info(kind: MidiEffectKind, index: u16) -> Option<DeviceParamInfo> {
    use MidiEffectKind::*;
    let &(index, name, min, max) = midi_effect_params(kind)
        .iter()
        .find(|&&(candidate, ..)| candidate == index)?;
    let unit = match (kind, index) {
        (Arp, 0 | 1 | 3 | 4 | 9 | 10 | 12 | 13)
        | (Chord, 0..=5)
        | (Scale, 0 | 1)
        | (NoteLength, 1 | 4)
        | (Random, 1..=3)
        | (Velocity, 2 | 3)
        | (Pitch, 0..=2) => ParamUnit::Choice,
        (Arp, 7 | 8) | (Chord, 6) | (Scale, 2 | 3) | (NoteLength, 2) | (Random, 4) => {
            ParamUnit::Boolean
        }
        (Arp, 11) | (Chord, 7) | (NoteLength, 0) => ParamUnit::Milliseconds,
        (Arp, 2 | 6 | 14) | (Chord, 8..=13) | (NoteLength, 3) | (Random, 0) | (Velocity, 4) => {
            ParamUnit::Percent
        }
        (Arp, 5 | 15) => ParamUnit::Semitones,
        _ => ParamUnit::Unitless,
    };
    let taper = if matches!(
        unit,
        ParamUnit::Choice | ParamUnit::Boolean | ParamUnit::Semitones
    ) {
        ParamTaper::Stepped
    } else {
        ParamTaper::Linear
    };
    Some(DeviceParamInfo {
        index,
        name,
        min,
        max,
        default: *MidiEffect::default_params(kind).get(usize::from(index))?,
        unit,
        taper,
    })
}

/// Rich metadata view of [`effect_params`]. Names and ranges come from that
/// existing table and defaults come from the same constructor used by
/// [`BuiltinEffect::new`], keeping one
/// authoritative mapping rather than a second automation-only table.
pub fn effect_param_infos(
    kind: BuiltinEffectKind,
) -> impl ExactSizeIterator<Item = EffectParamInfo> {
    let defaults = BuiltinEffect::defaults_for_metadata(kind).param_values();
    effect_params(kind)
        .iter()
        .map(move |&(index, name, min, max)| EffectParamInfo {
            index,
            name,
            min,
            max,
            default: defaults[index as usize],
            unit: effect_param_unit(index),
            taper: match (kind, index) {
                (BuiltinEffectKind::Glue, 12) => ParamTaper::Stepped,
                (
                    BuiltinEffectKind::Gate
                    | BuiltinEffectKind::Glue
                    | BuiltinEffectKind::Multiband,
                    13 | 14,
                ) => ParamTaper::Logarithmic,
                _ => effect_param_taper(index),
            },
        })
}

/// Look up one stable bank index in a built-in effect kind.
pub fn effect_param_info(kind: BuiltinEffectKind, index: u16) -> Option<EffectParamInfo> {
    effect_param_infos(kind).find(|info| info.index == index)
}

/// Whether a built-in effect parameter has a graph-local automation path.
/// Structural parameters that change latency or rebuild the graph are
/// excluded here so lane pickers, macro validation and the engine agree.
pub fn effect_param_supports_automation(kind: BuiltinEffectKind, index: u16) -> bool {
    index != EffectParam::GateLookahead as u16
        && index != EffectParam::FlangerThroughZero as u16
        && effect_params(kind).iter().any(|entry| entry.0 == index)
}

pub fn rack_control_info(index: u16) -> Option<DeviceParamInfo> {
    const NAMES: [&str; crate::device_rack::MACRO_COUNT] = [
        "Macro 1", "Macro 2", "Macro 3", "Macro 4", "Macro 5", "Macro 6", "Macro 7", "Macro 8",
    ];
    if index == crate::device_rack::SELECTOR_PARAM {
        Some(DeviceParamInfo {
            index,
            name: "Chain selector",
            min: 0.0,
            max: 127.0,
            default: 0.0,
            unit: ParamUnit::Choice,
            taper: ParamTaper::Stepped,
        })
    } else {
        Some(DeviceParamInfo {
            index,
            name: NAMES.get(usize::from(index))?,
            min: 0.0,
            max: 1.0,
            default: 0.0,
            unit: ParamUnit::Percent,
            taper: ParamTaper::Linear,
        })
    }
}

/// Resolve a saved native parameter relative to its lane owner. `None`
/// denotes the master channel. Orphans remain in the project for undo/save.
pub fn automation_device_param_info(
    project: &Project,
    track_id: Option<u64>,
    target: AutomationTarget,
) -> Option<DeviceParamInfo> {
    if let (Some(id), AutomationTarget::DeviceParam { device_uid, param }) = (track_id, target)
        && let Some(track) = project.tracks.iter().find(|track| track.id == id)
        && track
            .racks
            .iter()
            .any(|rack| rack.rack(device_uid).is_some())
    {
        return rack_control_info(param);
    }
    if let (Some(id), AutomationTarget::DeviceParam { device_uid, param }) = (track_id, target)
        && let Some(effect) = project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .and_then(|track| {
                track
                    .midi_effects
                    .iter()
                    .find(|effect| effect.uid == device_uid)
            })
    {
        if device_uid == 0 || !project.has_unique_native_device_uid(device_uid) {
            return None;
        }
        return midi_effect_param_info(effect.kind, param);
    }
    let (effects, instrument, uid, param) = match (track_id, target) {
        (Some(id), AutomationTarget::DeviceParam { device_uid, param }) => {
            let track = project.tracks.iter().find(|track| track.id == id)?;
            let instrument = track.instrument.as_ref().filter(|instrument| {
                track.kind == TrackKind::Midi && instrument.native_device().is_some()
            });
            (&track.effects, instrument, device_uid, param)
        }
        (None, AutomationTarget::MasterDevice { device_uid, param }) => {
            (&project.master.effects, None, device_uid, param)
        }
        _ => return None,
    };
    if uid == 0 || !project.has_unique_native_device_uid(uid) {
        return None;
    }
    if let Some(instrument) = instrument.filter(|instrument| instrument.uid == uid) {
        return instrument_param_info(instrument, param);
    }
    let effect = effects.iter().find(|effect| effect.uid == uid)?;
    effect_param_info(effect.kind, param)
}

pub fn instrument_param_info(
    instrument: &crate::BuiltinInstrument,
    param: u16,
) -> Option<DeviceParamInfo> {
    let index = usize::from(param);
    match instrument.bank.as_str() {
        crate::LNF1_BANK => {
            let spec = *crate::lnf1_params::PARAM_SPECS.get(index)?;
            Some(DeviceParamInfo {
                index: param,
                name: spec.name,
                min: spec.min,
                max: spec.max,
                default: spec.default,
                unit: spec.unit(),
                taper: spec.taper(),
            })
        }
        crate::SAMPLER_BANK => Some(crate::sampler_params::SamplerParam::ALL.get(index)?.info()),
        crate::DRUM_RACK_BANK => {
            use crate::rack_params::DrumField;
            DrumField::ALL[index % DrumField::COUNT].info(index / DrumField::COUNT)
        }
        crate::MULTISAMPLER_BANK => Some(
            crate::rack_params::MultiSamplerParam::ALL
                .get(index)?
                .info(),
        ),
        bank => crate::native_params::param_info(bank, &instrument.preset, index),
    }
}

/// Read the model's manual instrument setting in the same units as its
/// live parameter table. Used by lane authoring, never by the render callback.
pub fn instrument_param_value(instrument: &crate::BuiltinInstrument, param: u16) -> Option<f32> {
    let info = instrument_param_info(instrument, param)?;
    let index = usize::from(param);
    let value = match instrument.bank.as_str() {
        crate::LNF1_BANK => instrument
            .lnf1_params
            .as_ref()
            .and_then(|values| values.get(index))
            .copied(),
        crate::SAMPLER_BANK => {
            use crate::sampler_params::SamplerParam as P;
            instrument
                .sampler
                .as_ref()
                .map(|state| match P::ALL[index] {
                    P::RootNote => f32::from(state.root_note),
                    P::Tune => state.tune_st,
                    P::Fine => state.fine_ct,
                    P::Start => state.start,
                    P::End => state.end,
                    P::LoopOn => f32::from(state.loop_on),
                    P::LoopStart => state.loop_start,
                    P::LoopEnd => state.loop_end,
                    P::Attack => state.attack_s,
                    P::Decay => state.decay_s,
                    P::Sustain => state.sustain,
                    P::Release => state.release_s,
                    P::Cutoff => state.cutoff_hz,
                    P::Resonance => state.resonance,
                    P::Velocity => state.velocity_sens,
                    P::Mono => f32::from(state.mono),
                    P::Glide => state.glide_s,
                    P::Gain => state.gain,
                    P::FilterType => f32::from(state.filter_type as u8),
                    P::FilterSlope => f32::from(state.filter_slope as u8),
                    P::FilterEnvAmount => state.filter_env_amount,
                    P::FilterEnvAttack => state.filter_env_attack_s,
                    P::FilterEnvDecay => state.filter_env_decay_s,
                    P::FilterEnvSustain => state.filter_env_sustain,
                    P::FilterEnvRelease => state.filter_env_release_s,
                    P::LfoTarget => f32::from(state.lfo_target as u8),
                    P::LfoRate => state.lfo_rate_hz,
                    P::LfoDepth => state.lfo_depth,
                })
        }
        crate::DRUM_RACK_BANK => {
            use crate::rack_params::DrumField as P;
            instrument
                .drum_rack
                .as_ref()
                .and_then(|state| state.pads.get(index / P::COUNT))
                .map(|pad| match P::ALL[index % P::COUNT] {
                    P::Note => f32::from(pad.note),
                    P::Gain => pad.gain,
                    P::Pan => pad.pan,
                    P::Tune => pad.tune_st,
                    P::Decay => pad.decay_s,
                    P::Choke => f32::from(pad.choke.unwrap_or(0)),
                    P::Muted => f32::from(pad.muted),
                })
        }
        crate::MULTISAMPLER_BANK => {
            use crate::rack_params::MultiSamplerParam as P;
            instrument
                .multisampler
                .as_ref()
                .map(|state| match P::ALL[index] {
                    P::Gain => state.gain,
                    P::Tune => state.tune_st,
                    P::ReleaseScale => state.release_scale,
                    P::Velocity => state.velocity_sens,
                })
        }
        _ => instrument
            .native_params
            .as_ref()
            .and_then(|values| values.get(index))
            .copied(),
    };
    Some(
        value
            .filter(|v| v.is_finite())
            .unwrap_or(info.default)
            .clamp(info.min, info.max),
    )
}

const fn effect_param_unit(index: u16) -> ParamUnit {
    match index {
        0..=7
        | 11
        | 15
        | 16
        | 29
        | 34
        | 36..=39
        | 47
        | 57
        | 59
        | 63
        | 67
        | 69
        | 71
        | 73
        | 75
        | 77
        | 79
        | 81
        | 83
        | 85
        | 87 => ParamUnit::Decibels,
        8 | 10 | 21 | 28 | 32 | 43 | 44 | 61 | 62 | 89 | 93 => ParamUnit::Percent,
        9 => ParamUnit::Seconds,
        12 | 68 | 70 | 74 | 76 | 80 | 82 => ParamUnit::Ratio,
        13 | 14 | 20 | 42 | 55 | 58 | 60 | 88 => ParamUnit::Milliseconds,
        17 | 23 | 24 | 27 | 31 | 51 | 65 | 66 | 86 | 92 => ParamUnit::Hertz,
        18 | 22 | 26 | 46 | 50 | 53 | 54 | 64 | 72 | 78 | 84 | 90 => ParamUnit::Boolean,
        19 | 25 | 30 | 33 | 35 | 52 | 95 | 97 => ParamUnit::Choice,
        40 => ParamUnit::Bits,
        41 | 49 | 56 => ParamUnit::Multiplier,
        _ => ParamUnit::Unitless,
    }
}

const fn effect_param_taper(index: u16) -> ParamTaper {
    match index {
        // These are the parameters currently presented by the source's
        // logarithmic frequency knob (`eg_hz_knob`). Key HPF deliberately
        // remains linear because its UI has a special 0 = OFF region.
        23 | 24 | 27 | 31 | 65 | 66 | 68 | 70 | 74 | 76 | 80 | 82 | 86 | 92 => {
            ParamTaper::Logarithmic
        }
        18 | 19 | 22 | 25 | 26 | 30 | 33 | 35 | 45 | 46 | 50 | 52 | 53 | 54 | 64 | 72 | 78 | 84
        | 90 | 91 | 95 | 97 => ParamTaper::Stepped,
        _ => ParamTaper::Linear,
    }
}

impl BuiltinEffect {
    /// Every live parameter in the fixed [`EffectParam`] layout.
    pub fn param_values(&self) -> [f32; EFFECT_PARAM_COUNT] {
        let mut values = [0.0; EFFECT_PARAM_COUNT];
        values[..8].copy_from_slice(&self.gains_db);
        values[EffectParam::Wet.index()] = self.wet;
        values[EffectParam::Decay.index()] = self.decay_s;
        values[EffectParam::Tone.index()] = self.tone;
        values[EffectParam::Threshold.index()] = self.threshold_db;
        values[EffectParam::Ratio.index()] = self.ratio;
        values[EffectParam::Attack.index()] = self.attack_ms;
        values[EffectParam::Release.index()] = self.release_ms;
        values[EffectParam::Makeup.index()] = self.makeup_db;
        if let Some(key) = &self.sidechain {
            values[EffectParam::KeyGain.index()] = key.key_gain_db;
            values[EffectParam::KeyHpf.index()] = key.hpf_hz;
            values[EffectParam::KeyListen.index()] = if key.listen { 1.0 } else { 0.0 };
        }
        let beat = &self.beat;
        let flag = |on: bool| if on { 1.0 } else { 0.0 };
        values[EffectParam::DelaySync.index()] =
            crate::choice_index(&crate::DelaySync::ALL, beat.delay_sync);
        values[EffectParam::DelayMs.index()] = beat.delay_ms;
        values[EffectParam::Feedback.index()] = beat.feedback;
        values[EffectParam::PingPong.index()] = flag(beat.ping_pong);
        values[EffectParam::DelayHp.index()] = beat.delay_hp_hz;
        values[EffectParam::DelayLp.index()] = beat.delay_lp_hz;
        values[EffectParam::FilterMode.index()] =
            crate::choice_index(&crate::FilterMode::ALL, beat.filter_mode);
        values[EffectParam::Slope24.index()] = flag(beat.slope_24);
        values[EffectParam::Cutoff.index()] = beat.cutoff_hz;
        values[EffectParam::Resonance.index()] = beat.resonance;
        values[EffectParam::FilterDrive.index()] = beat.filter_drive_db;
        values[EffectParam::LfoSync.index()] =
            crate::choice_index(&crate::LfoSync::ALL, beat.lfo_sync);
        values[EffectParam::LfoHz.index()] = beat.lfo_hz;
        values[EffectParam::LfoDepth.index()] = beat.lfo_depth;
        values[EffectParam::LfoShape.index()] =
            crate::choice_index(&crate::LfoShape::ALL, beat.lfo_shape);
        values[EffectParam::SatDrive.index()] = beat.sat_drive_db;
        values[EffectParam::SatCurve.index()] =
            crate::choice_index(&crate::SatCurve::ALL, beat.sat_curve);
        values[EffectParam::SatTone.index()] = beat.sat_tone_db;
        values[EffectParam::SatOutput.index()] = beat.sat_output_db;
        values[EffectParam::Ceiling.index()] = beat.ceiling_db;
        values[EffectParam::LimiterGain.index()] = beat.limiter_gain_db;
        values[EffectParam::Bits.index()] = beat.bits;
        values[EffectParam::Downsample.index()] = beat.downsample;
        if self.kind == BuiltinEffectKind::Chorus {
            let chorus = &beat.chorus;
            values[EffectParam::LfoSync.index()] =
                crate::choice_index(&crate::LfoSync::ALL, chorus.sync);
            values[EffectParam::LfoHz.index()] = chorus.rate_hz;
            values[EffectParam::LfoDepth.index()] = chorus.depth;
            values[EffectParam::ChorusDelay.index()] = chorus.delay_ms;
            values[EffectParam::ChorusSpread.index()] = chorus.spread;
            values[EffectParam::ChorusFeedback.index()] = chorus.feedback;
            values[EffectParam::ChorusVoices.index()] = f32::from(chorus.voices);
            values[EffectParam::ChorusEnsemble.index()] = flag(chorus.ensemble);
        }
        let flanger = &beat.flanger;
        values[EffectParam::FlangerDelay.index()] = flanger.delay_ms;
        values[EffectParam::FlangerFeedback.index()] = flanger.feedback;
        values[EffectParam::FlangerThroughZero.index()] = flag(flanger.through_zero);
        let phaser = &beat.phaser;
        values[EffectParam::PhaserStages.index()] = f32::from(phaser.stages);
        values[EffectParam::PhaserCentre.index()] = phaser.centre_hz;
        values[EffectParam::PhaserFeedback.index()] = phaser.feedback;
        values[EffectParam::PhaserStereo.index()] = phaser.stereo_deg;
        let auto_pan = &beat.auto_pan;
        values[EffectParam::ModShape.index()] =
            crate::choice_index(&crate::ModShape::ALL, auto_pan.shape);
        values[EffectParam::ModPhase.index()] = auto_pan.phase_deg;
        values[EffectParam::AutoPanMode.index()] =
            crate::choice_index(&crate::AutoPanMode::ALL, auto_pan.mode);
        // The modulation devices share the LFO rate, sync and depth slots.
        let lfo = match self.kind {
            BuiltinEffectKind::Flanger => Some((flanger.sync, flanger.rate_hz, flanger.depth)),
            BuiltinEffectKind::Phaser => Some((phaser.sync, phaser.rate_hz, phaser.depth)),
            BuiltinEffectKind::AutoPan => Some((auto_pan.sync, auto_pan.rate_hz, auto_pan.depth)),
            _ => None,
        };
        if let Some((sync, rate_hz, depth)) = lfo {
            values[EffectParam::LfoSync.index()] = crate::choice_index(&crate::LfoSync::ALL, sync);
            values[EffectParam::LfoHz.index()] = rate_hz;
            values[EffectParam::LfoDepth.index()] = depth;
        }
        let utility = &self.utility;
        values[EffectParam::UtilityGain.index()] = utility.gain_db;
        values[EffectParam::UtilityPan.index()] = utility.pan;
        values[EffectParam::UtilityWidth.index()] = utility.width;
        values[EffectParam::UtilityMono.index()] = flag(utility.mono);
        values[EffectParam::UtilityBassMono.index()] = utility.bass_mono_hz;
        values[EffectParam::UtilityPhase.index()] =
            crate::choice_index(&crate::UtilityPhase::ALL, utility.phase);
        values[EffectParam::UtilitySwap.index()] = flag(utility.swap);
        values[EffectParam::UtilityDc.index()] = flag(utility.dc_filter);
        values[EffectParam::SpatialPredelay.index()] = self.spatial.predelay_ms;
        values[EffectParam::SpatialWidth.index()] = self.spatial.width;
        values[EffectParam::GateRange.index()] = self.dynamics.gate_range;
        values[EffectParam::GateHold.index()] = self.dynamics.gate_hold;
        values[EffectParam::GateHysteresis.index()] = self.dynamics.gate_hysteresis;
        values[EffectParam::GateLookahead.index()] = self.dynamics.gate_lookahead;
        values[EffectParam::TransientAttack.index()] = self.dynamics.transient_attack;
        values[EffectParam::TransientSustain.index()] = self.dynamics.transient_sustain;
        values[EffectParam::GlueRange.index()] = self.dynamics.glue_range;
        values[EffectParam::GlueClip.index()] = self.dynamics.glue_clip;
        values[EffectParam::MbCross1.index()] = self.dynamics.mb_cross1;
        values[EffectParam::MbCross2.index()] = self.dynamics.mb_cross2;
        values[EffectParam::MbLowAbove.index()] = self.dynamics.mb_low_above;
        values[EffectParam::MbLowAboveRatio.index()] = self.dynamics.mb_low_above_ratio;
        values[EffectParam::MbLowBelow.index()] = self.dynamics.mb_low_below;
        values[EffectParam::MbLowBelowRatio.index()] = self.dynamics.mb_low_below_ratio;
        values[EffectParam::MbLowGain.index()] = self.dynamics.mb_low_gain;
        values[EffectParam::MbLowSolo.index()] = self.dynamics.mb_low_solo;
        values[EffectParam::MbMidAbove.index()] = self.dynamics.mb_mid_above;
        values[EffectParam::MbMidAboveRatio.index()] = self.dynamics.mb_mid_above_ratio;
        values[EffectParam::MbMidBelow.index()] = self.dynamics.mb_mid_below;
        values[EffectParam::MbMidBelowRatio.index()] = self.dynamics.mb_mid_below_ratio;
        values[EffectParam::MbMidGain.index()] = self.dynamics.mb_mid_gain;
        values[EffectParam::MbMidSolo.index()] = self.dynamics.mb_mid_solo;
        values[EffectParam::MbHighAbove.index()] = self.dynamics.mb_high_above;
        values[EffectParam::MbHighAboveRatio.index()] = self.dynamics.mb_high_above_ratio;
        values[EffectParam::MbHighBelow.index()] = self.dynamics.mb_high_below;
        values[EffectParam::MbHighBelowRatio.index()] = self.dynamics.mb_high_below_ratio;
        values[EffectParam::MbHighGain.index()] = self.dynamics.mb_high_gain;
        values[EffectParam::MbHighSolo.index()] = self.dynamics.mb_high_solo;
        values[EffectParam::MbOutput.index()] = self.dynamics.mb_output;
        values[EffectParam::DeEssFreq.index()] = self.dynamics.de_ess_freq;
        values[EffectParam::DeEssRange.index()] = self.dynamics.de_ess_range;
        if self.kind == BuiltinEffectKind::DeEss {
            values[EffectParam::KeyListen.index()] = flag(self.dynamics.de_ess_listen);
        }
        values
    }

    /// Write one live parameter by its stable bank index. `value` uses the
    /// effect's stored unit (dB, Hz, seconds…), the inverse of
    /// [`Self::param_values`]. Returns false for an index this kind does not
    /// expose. Used by MIDI learn so one mapped knob needs no second path.
    pub fn set_param_value(&mut self, index: u16, value: f32) -> bool {
        let Some(info) = effect_param_info(self.kind, index) else {
            return false;
        };
        let value = if value.is_finite() {
            value.clamp(info.min, info.max)
        } else {
            info.default
        };
        match index as usize {
            57 => self.dynamics.gate_range = value,
            58 => self.dynamics.gate_hold = value,
            59 => self.dynamics.gate_hysteresis = value,
            60 => self.dynamics.gate_lookahead = value,
            61 => self.dynamics.transient_attack = value,
            62 => self.dynamics.transient_sustain = value,
            63 => self.dynamics.glue_range = value,
            64 => self.dynamics.glue_clip = value,
            65 => self.dynamics.mb_cross1 = value,
            66 => self.dynamics.mb_cross2 = value,
            67 => self.dynamics.mb_low_above = value,
            68 => self.dynamics.mb_low_above_ratio = value,
            69 => self.dynamics.mb_low_below = value,
            70 => self.dynamics.mb_low_below_ratio = value,
            71 => self.dynamics.mb_low_gain = value,
            72 => self.dynamics.mb_low_solo = value,
            73 => self.dynamics.mb_mid_above = value,
            74 => self.dynamics.mb_mid_above_ratio = value,
            75 => self.dynamics.mb_mid_below = value,
            76 => self.dynamics.mb_mid_below_ratio = value,
            77 => self.dynamics.mb_mid_gain = value,
            78 => self.dynamics.mb_mid_solo = value,
            79 => self.dynamics.mb_high_above = value,
            80 => self.dynamics.mb_high_above_ratio = value,
            81 => self.dynamics.mb_high_below = value,
            82 => self.dynamics.mb_high_below_ratio = value,
            83 => self.dynamics.mb_high_gain = value,
            84 => self.dynamics.mb_high_solo = value,
            85 => self.dynamics.mb_output = value,
            86 => self.dynamics.de_ess_freq = value,
            87 => self.dynamics.de_ess_range = value,
            18 if self.kind == BuiltinEffectKind::DeEss => {
                self.dynamics.de_ess_listen = value >= 0.5
            }
            12 if self.kind == BuiltinEffectKind::Glue => {
                self.ratio = if value <= 3. {
                    2.
                } else if value <= 7. {
                    4.
                } else {
                    10.
                }
            }
            0..=7 => self.gains_db[index as usize] = value,
            i if i == EffectParam::Wet.index() => self.wet = value,
            i if i == EffectParam::Decay.index() => self.decay_s = value,
            i if i == EffectParam::Tone.index() => self.tone = value,
            i if i == EffectParam::Threshold.index() => self.threshold_db = value,
            i if i == EffectParam::Ratio.index() => self.ratio = value,
            i if i == EffectParam::Attack.index() => self.attack_ms = value,
            i if i == EffectParam::Release.index() => self.release_ms = value,
            i if i == EffectParam::Makeup.index() => self.makeup_db = value,
            i if i == EffectParam::KeyGain.index() => {
                if let Some(key) = &mut self.sidechain {
                    key.key_gain_db = value;
                }
            }
            i if i == EffectParam::KeyHpf.index() => {
                if let Some(key) = &mut self.sidechain {
                    key.hpf_hz = value;
                }
            }
            i if i == EffectParam::KeyListen.index() => {
                if let Some(key) = &mut self.sidechain {
                    key.listen = value >= 0.5;
                }
            }
            i if i == EffectParam::DelaySync.index() => {
                self.beat.delay_sync = crate::choice_at(&crate::DelaySync::ALL, value);
            }
            i if i == EffectParam::DelayMs.index() => self.beat.delay_ms = value,
            i if i == EffectParam::Feedback.index() => self.beat.feedback = value,
            i if i == EffectParam::PingPong.index() => self.beat.ping_pong = value >= 0.5,
            i if i == EffectParam::DelayHp.index() => self.beat.delay_hp_hz = value,
            i if i == EffectParam::DelayLp.index() => self.beat.delay_lp_hz = value,
            i if i == EffectParam::FilterMode.index() => {
                self.beat.filter_mode = crate::choice_at(&crate::FilterMode::ALL, value);
            }
            i if i == EffectParam::Slope24.index() => self.beat.slope_24 = value >= 0.5,
            i if i == EffectParam::Cutoff.index() => self.beat.cutoff_hz = value,
            i if i == EffectParam::Resonance.index() => self.beat.resonance = value,
            i if i == EffectParam::FilterDrive.index() => self.beat.filter_drive_db = value,
            i if i == EffectParam::LfoSync.index() => {
                let sync = crate::choice_at(&crate::LfoSync::ALL, value);
                match self.kind {
                    BuiltinEffectKind::Chorus => self.beat.chorus.sync = sync,
                    BuiltinEffectKind::Flanger => self.beat.flanger.sync = sync,
                    BuiltinEffectKind::Phaser => self.beat.phaser.sync = sync,
                    BuiltinEffectKind::AutoPan => self.beat.auto_pan.sync = sync,
                    _ => self.beat.lfo_sync = sync,
                }
            }
            i if i == EffectParam::LfoHz.index() => match self.kind {
                BuiltinEffectKind::Chorus => self.beat.chorus.rate_hz = value,
                BuiltinEffectKind::Flanger => self.beat.flanger.rate_hz = value,
                BuiltinEffectKind::Phaser => self.beat.phaser.rate_hz = value,
                BuiltinEffectKind::AutoPan => self.beat.auto_pan.rate_hz = value,
                _ => self.beat.lfo_hz = value,
            },
            i if i == EffectParam::LfoDepth.index() => match self.kind {
                BuiltinEffectKind::Chorus => self.beat.chorus.depth = value,
                BuiltinEffectKind::Flanger => self.beat.flanger.depth = value,
                BuiltinEffectKind::Phaser => self.beat.phaser.depth = value,
                BuiltinEffectKind::AutoPan => self.beat.auto_pan.depth = value,
                _ => self.beat.lfo_depth = value,
            },
            i if i == EffectParam::LfoShape.index() => {
                self.beat.lfo_shape = crate::choice_at(&crate::LfoShape::ALL, value);
            }
            i if i == EffectParam::SatDrive.index() => self.beat.sat_drive_db = value,
            i if i == EffectParam::SatCurve.index() => {
                self.beat.sat_curve = crate::choice_at(&crate::SatCurve::ALL, value);
            }
            i if i == EffectParam::SatTone.index() => self.beat.sat_tone_db = value,
            i if i == EffectParam::SatOutput.index() => self.beat.sat_output_db = value,
            i if i == EffectParam::Ceiling.index() => self.beat.ceiling_db = value,
            i if i == EffectParam::LimiterGain.index() => self.beat.limiter_gain_db = value,
            i if i == EffectParam::Bits.index() => self.beat.bits = value,
            i if i == EffectParam::Downsample.index() => self.beat.downsample = value,
            i if i == EffectParam::ChorusDelay.index() => self.beat.chorus.delay_ms = value,
            i if i == EffectParam::ChorusSpread.index() => self.beat.chorus.spread = value,
            i if i == EffectParam::ChorusFeedback.index() => self.beat.chorus.feedback = value,
            i if i == EffectParam::ChorusVoices.index() => {
                self.beat.chorus.voices = value.round().clamp(1.0, 4.0) as u8;
            }
            i if i == EffectParam::ChorusEnsemble.index() => {
                self.beat.chorus.ensemble = value >= 0.5;
            }
            i if i == EffectParam::FlangerDelay.index() => self.beat.flanger.delay_ms = value,
            i if i == EffectParam::FlangerFeedback.index() => self.beat.flanger.feedback = value,
            i if i == EffectParam::FlangerThroughZero.index() => {
                self.beat.flanger.through_zero = value >= 0.5;
            }
            i if i == EffectParam::PhaserStages.index() => {
                self.beat.phaser.stages = value.round().clamp(2.0, 12.0) as u8;
            }
            i if i == EffectParam::PhaserCentre.index() => self.beat.phaser.centre_hz = value,
            i if i == EffectParam::PhaserFeedback.index() => self.beat.phaser.feedback = value,
            i if i == EffectParam::PhaserStereo.index() => self.beat.phaser.stereo_deg = value,
            i if i == EffectParam::ModShape.index() => {
                self.beat.auto_pan.shape = crate::choice_at(&crate::ModShape::ALL, value);
            }
            i if i == EffectParam::ModPhase.index() => self.beat.auto_pan.phase_deg = value,
            i if i == EffectParam::AutoPanMode.index() => {
                self.beat.auto_pan.mode = crate::choice_at(&crate::AutoPanMode::ALL, value);
            }
            i if i == EffectParam::UtilityGain.index() => self.utility.gain_db = value,
            i if i == EffectParam::UtilityPan.index() => self.utility.pan = value,
            i if i == EffectParam::UtilityWidth.index() => self.utility.width = value,
            i if i == EffectParam::UtilityMono.index() => self.utility.mono = value >= 0.5,
            i if i == EffectParam::UtilityBassMono.index() => {
                self.utility.bass_mono_hz = value;
            }
            i if i == EffectParam::UtilityPhase.index() => {
                self.utility.phase = crate::choice_at(&crate::UtilityPhase::ALL, value);
            }
            i if i == EffectParam::UtilitySwap.index() => self.utility.swap = value >= 0.5,
            i if i == EffectParam::UtilityDc.index() => self.utility.dc_filter = value >= 0.5,
            i if i == EffectParam::SpatialPredelay.index() => self.spatial.predelay_ms = value,
            i if i == EffectParam::SpatialWidth.index() => self.spatial.width = value,
            _ => return false,
        }
        true
    }

    /// What about this effect needs a graph rebuild when it changes: kind,
    /// identity, bypass and the sidechain source. Everything else is live.
    pub fn structure(&self) -> (u64, BuiltinEffectKind, bool, Option<u64>) {
        (
            self.uid,
            self.kind,
            self.enabled,
            self.sidechain.as_ref().map(|key| key.source_track),
        )
    }

    /// A copy with every live parameter at its default: two effects whose
    /// `without_live_params` are equal differ only in knob positions.
    pub fn without_live_params(&self) -> Self {
        let mut defaults = Self::defaults_for_metadata(self.kind);
        match self.kind {
            BuiltinEffectKind::Gate => {
                defaults.dynamics.gate_lookahead = self.dynamics.gate_lookahead
            }
            // Through-zero changes the flanger's reported latency.
            BuiltinEffectKind::Flanger => {
                defaults.beat.flanger.through_zero = self.beat.flanger.through_zero
            }
            BuiltinEffectKind::Convolution => {
                defaults.spatial.response = self.spatial.response.clone();
                defaults.spatial.size = self.spatial.size;
                defaults.spatial.trim = self.spatial.trim;
            }
            BuiltinEffectKind::PlateHall => defaults.spatial.voice = self.spatial.voice,
            BuiltinEffectKind::Eq8 => defaults.spatial.eq_overlay = self.spatial.eq_overlay,
            _ => {}
        }
        Self {
            uid: self.uid,
            kind: self.kind,
            enabled: self.enabled,
            sidechain: self
                .sidechain
                .as_ref()
                .map(|key| crate::SidechainConfig::new(key.source_track)),
            ..defaults
        }
    }
}

/// Every automatable parameter of `track`, mixer first, then the
/// instrument, then each effect in chain order.
pub fn track_params(track: &Track) -> Vec<ParamInfo> {
    let id = |device, index| ParamId {
        track: track.id,
        device,
        index,
    };
    let mut params = vec![
        ParamInfo {
            id: id(MIXER_DEVICE, MIXER_VOLUME),
            name: "Volume".into(),
            min: 0.0,
            max: 2.0,
            default: 1.0,
        },
        ParamInfo {
            id: id(MIXER_DEVICE, MIXER_PAN),
            name: "Pan".into(),
            min: -1.0,
            max: 1.0,
            default: 0.0,
        },
    ];
    if track.kind == TrackKind::Midi
        && let Some(instrument) = &track.instrument
    {
        if instrument.bank == crate::LNF1_BANK {
            params.extend(
                crate::lnf1_params::PARAM_SPECS
                    .iter()
                    .map(|spec| ParamInfo {
                        id: id(INSTRUMENT_DEVICE, spec.id as u16),
                        name: format!("LNF-1 {}", spec.name),
                        min: spec.min,
                        max: spec.max,
                        default: spec.default,
                    }),
            );
        } else if let Some((specs, _)) = crate::native_params::for_bank(&instrument.bank) {
            let device = instrument
                .native_device()
                .map_or(instrument.bank.as_str(), |info| info.name);
            params.extend((0..specs.len()).filter_map(|index| {
                let info =
                    crate::native_params::param_info(&instrument.bank, &instrument.preset, index)?;
                Some(ParamInfo {
                    id: id(INSTRUMENT_DEVICE, info.index),
                    name: format!("{device} {}", info.name),
                    min: info.min,
                    max: info.max,
                    default: info.default,
                })
            }));
        } else if let Some(values) = &instrument.native_params {
            // Retain the generic fallback for older or unrecognized banks.
            params.extend((0..values.len()).map(|index| ParamInfo {
                id: id(INSTRUMENT_DEVICE, index as u16),
                name: format!("{} {}", instrument.bank, index + 1),
                min: 0.0,
                max: 1.0,
                default: 0.5,
            }));
        }
    }
    for effect in &track.midi_effects {
        params.extend(
            midi_effect_params(effect.kind)
                .iter()
                .map(|&(index, name, min, max)| ParamInfo {
                    id: id(effect.uid, index),
                    name: format!("{} {}", effect.kind.label(), name),
                    min,
                    max,
                    default: effect.value(usize::from(index)),
                }),
        );
    }
    for effect in &track.effects {
        params.extend(
            effect_param_infos(effect.kind)
                .filter(|info| effect_param_supports_automation(effect.kind, info.index))
                .map(|info| ParamInfo {
                    id: id(effect.uid, info.index),
                    name: format!("{} {}", effect.kind.label(), info.name),
                    min: info.min,
                    max: info.max,
                    default: info.default,
                }),
        );
    }
    params
}

#[cfg(test)]
mod tests {
    use super::*;

    const EFFECT_KINDS: [BuiltinEffectKind; 24] = [
        BuiltinEffectKind::Eq3,
        BuiltinEffectKind::Eq8,
        BuiltinEffectKind::VocalReverb,
        BuiltinEffectKind::GuitarReverb,
        BuiltinEffectKind::Compressor,
        BuiltinEffectKind::Delay,
        BuiltinEffectKind::Filter,
        BuiltinEffectKind::Saturator,
        BuiltinEffectKind::Limiter,
        BuiltinEffectKind::Bitcrusher,
        BuiltinEffectKind::Chorus,
        BuiltinEffectKind::Utility,
        BuiltinEffectKind::Convolution,
        BuiltinEffectKind::PlateHall,
        BuiltinEffectKind::Spectrum,
        BuiltinEffectKind::Tuner,
        BuiltinEffectKind::Gate,
        BuiltinEffectKind::Transient,
        BuiltinEffectKind::Glue,
        BuiltinEffectKind::Multiband,
        BuiltinEffectKind::DeEss,
        BuiltinEffectKind::Flanger,
        BuiltinEffectKind::Phaser,
        BuiltinEffectKind::AutoPan,
    ];

    #[test]
    fn every_effect_param_reads_its_own_field_and_defaults_are_in_range() {
        for kind in EFFECT_KINDS {
            let effect = BuiltinEffect::new(kind);
            let values = effect.param_values();
            for &(index, _, min, max) in effect_params(kind) {
                let value = values[index as usize];
                assert!(
                    (min..=max).contains(&value),
                    "{kind:?} parameter {index} outside [{min}, {max}]"
                );
            }
        }
        let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
        comp.makeup_db = 7.0;
        comp.sidechain = Some(crate::SidechainConfig {
            source_track: 4,
            hpf_hz: 120.0,
            listen: true,
            key_gain_db: -3.0,
        });
        let values = comp.param_values();
        assert_eq!(values[EffectParam::Makeup.index()], 7.0);
        assert_eq!(values[EffectParam::KeyHpf.index()], 120.0);
        assert_eq!(values[EffectParam::KeyListen.index()], 1.0);
        assert_eq!(values[EffectParam::KeyGain.index()], -3.0);
    }

    #[test]
    fn effect_parameter_ids_keep_the_existing_stable_mapping() {
        for kind in EFFECT_KINDS {
            let expected: &[u16] = match kind {
                BuiltinEffectKind::Gate => &[11, 57, 13, 58, 14, 59, 60, 8, 16, 17, 18],
                BuiltinEffectKind::Transient => &[61, 62],
                BuiltinEffectKind::Glue => &[11, 12, 13, 14, 15, 63, 64, 8],
                BuiltinEffectKind::Multiband => &[
                    65, 66, 13, 14, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82,
                    83, 84, 85,
                ],
                BuiltinEffectKind::DeEss => &[86, 11, 87, 18],
                BuiltinEffectKind::Eq3 => &[0, 1, 2],
                BuiltinEffectKind::Eq8 => &[0, 1, 2, 3, 4, 5, 6, 7],
                BuiltinEffectKind::VocalReverb | BuiltinEffectKind::GuitarReverb => &[8, 9, 10],
                BuiltinEffectKind::Compressor => &[11, 12, 13, 14, 15, 16, 17, 18],
                BuiltinEffectKind::Delay => &[19, 20, 21, 22, 23, 24, 8],
                BuiltinEffectKind::Filter => &[25, 26, 27, 28, 29, 30, 31, 32, 33],
                BuiltinEffectKind::Saturator => &[34, 35, 36, 37, 8],
                BuiltinEffectKind::Limiter => &[39, 38, 14],
                BuiltinEffectKind::Bitcrusher => &[40, 41, 8],
                BuiltinEffectKind::Chorus => &[31, 30, 32, 42, 43, 44, 45, 46, 8],
                BuiltinEffectKind::Flanger => &[31, 30, 32, 88, 89, 90, 8],
                BuiltinEffectKind::Phaser => &[31, 30, 32, 92, 93, 91, 94, 8],
                BuiltinEffectKind::AutoPan => &[31, 30, 32, 95, 96, 97],
                BuiltinEffectKind::Utility => &[47, 48, 49, 50, 51, 52, 53, 54],
                BuiltinEffectKind::Convolution => &[8, 10, 55, 56],
                BuiltinEffectKind::PlateHall => &[8, 9, 10, 56],
                BuiltinEffectKind::Spectrum | BuiltinEffectKind::Tuner => &[],
            };
            let actual: Vec<u16> = effect_param_infos(kind).map(|info| info.index).collect();
            assert_eq!(actual, expected, "{kind:?}");
            let mut unique = actual.clone();
            unique.sort_unstable();
            unique.dedup();
            assert_eq!(
                unique.len(),
                actual.len(),
                "duplicate {kind:?} parameter id"
            );
        }
    }

    #[test]
    fn flanger_through_zero_is_structural_and_other_modulation_knobs_are_live() {
        let base = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        let mut live = base.clone();
        live.beat.flanger.delay_ms = 1.0;
        live.beat.flanger.feedback = -0.9;
        live.beat.flanger.rate_hz = 3.0;
        assert_eq!(base.without_live_params(), live.without_live_params());
        let mut through_zero = base.clone();
        through_zero.beat.flanger.through_zero = true;
        assert_ne!(
            base.without_live_params(),
            through_zero.without_live_params()
        );
        for kind in [BuiltinEffectKind::Phaser, BuiltinEffectKind::AutoPan] {
            let base = BuiltinEffect::new(kind);
            let mut edited = base.clone();
            edited.beat.phaser.stages = 12;
            edited.beat.auto_pan.mode = crate::AutoPanMode::Tremolo;
            assert_eq!(base.without_live_params(), edited.without_live_params());
        }
    }

    #[test]
    fn modulation_devices_keep_their_lfo_slots_apart() {
        let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        assert!(flanger.set_param_value(EffectParam::LfoHz as u16, 7.0));
        assert!(flanger.set_param_value(EffectParam::LfoDepth as u16, 0.25));
        assert_eq!(flanger.beat.flanger.rate_hz, 7.0);
        assert_eq!(flanger.beat.flanger.depth, 0.25);
        assert_eq!(flanger.beat.lfo_hz, crate::BeatFxParams::default().lfo_hz);
        assert_eq!(flanger.beat.phaser, crate::PhaserParams::default());
        let mut pan = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
        assert!(pan.set_param_value(EffectParam::ModShape as u16, 3.0));
        assert!(pan.set_param_value(EffectParam::AutoPanMode as u16, 0.0));
        assert_eq!(pan.beat.auto_pan.shape, crate::ModShape::Saw);
        assert_eq!(pan.beat.auto_pan.mode, crate::AutoPanMode::Tremolo);
        assert!(
            !pan.set_param_value(EffectParam::Wet as u16, 0.5),
            "auto pan has no mix"
        );
    }

    #[test]
    fn effect_metadata_defaults_ranges_and_normalized_round_trips_are_valid() {
        for kind in EFFECT_KINDS {
            for info in effect_param_infos(kind) {
                assert!(
                    info.min.is_finite() && info.max.is_finite(),
                    "{kind:?} {info:?}"
                );
                assert!(info.min < info.max, "{kind:?} {info:?}");
                assert!(
                    (info.min..=info.max).contains(&info.default),
                    "{kind:?} {info:?}"
                );
                if info.taper == ParamTaper::Logarithmic {
                    assert!(info.min > 0.0, "{kind:?} {info:?}");
                }
                assert_eq!(info.denormalize(0.0), info.min, "{kind:?} {info:?}");
                assert_eq!(info.denormalize(1.0), info.max, "{kind:?} {info:?}");
                let restored = info.denormalize(info.normalize(info.default));
                let tolerance = 1e-4 * info.max.abs().max(1.0);
                assert!(
                    (restored - info.default).abs() <= tolerance,
                    "{kind:?} {info:?}: restored {restored}"
                );
                assert_eq!(effect_param_info(kind, info.index), Some(info));
            }
        }
    }

    #[test]
    fn midi_map_set_param_value_round_trips_every_live_parameter() {
        for kind in [
            BuiltinEffectKind::Eq8,
            BuiltinEffectKind::VocalReverb,
            BuiltinEffectKind::Compressor,
            BuiltinEffectKind::Filter,
            BuiltinEffectKind::Delay,
            BuiltinEffectKind::Chorus,
            BuiltinEffectKind::Flanger,
            BuiltinEffectKind::Phaser,
            BuiltinEffectKind::AutoPan,
        ] {
            let mut effect = BuiltinEffect::new(kind);
            effect.sidechain = Some(crate::SidechainConfig::new(2));
            let values = effect.param_values();
            for info in effect_param_infos(kind) {
                let (lo, hi) = (info.normalize(info.min), info.normalize(info.max));
                let middle = info.denormalize((lo + hi) * 0.5);
                assert!(
                    effect.set_param_value(info.index, middle),
                    "{kind:?} {info:?}"
                );
                assert!(
                    (effect.param_values()[info.index as usize] - middle).abs() < 1e-3,
                    "{kind:?} {}",
                    info.name
                );
            }
            // Restoring every original value brings the whole bank back.
            for info in effect_param_infos(kind) {
                effect.set_param_value(info.index, values[info.index as usize]);
            }
            assert_eq!(effect.param_values(), values, "{kind:?}");
            // An index this kind does not expose is rejected.
            assert!(!effect.set_param_value(200, 0.5));
        }
    }

    #[test]
    fn normalized_conversion_matches_log_and_discrete_source_controls() {
        let cutoff =
            effect_param_info(BuiltinEffectKind::Filter, EffectParam::Cutoff as u16).unwrap();
        assert_eq!(cutoff.unit, ParamUnit::Hertz);
        assert_eq!(cutoff.taper, ParamTaper::Logarithmic);
        assert!((cutoff.denormalize(0.5) - 632.4555).abs() < 0.001);
        assert!((cutoff.normalize(632.4555) - 0.5).abs() < 1e-6);

        let sync =
            effect_param_info(BuiltinEffectKind::Delay, EffectParam::DelaySync as u16).unwrap();
        assert_eq!(sync.unit, ParamUnit::Choice);
        assert_eq!(sync.taper, ParamTaper::Stepped);
        assert_eq!(sync.denormalize(0.56), 6.0);
        assert_eq!(sync.normalize(5.6), 0.6);

        let ping_pong =
            effect_param_info(BuiltinEffectKind::Delay, EffectParam::PingPong as u16).unwrap();
        assert_eq!(ping_pong.unit, ParamUnit::Boolean);
        assert_eq!(ping_pong.denormalize(0.49), 0.0);
        assert_eq!(ping_pong.denormalize(0.51), 1.0);
        assert_eq!(cutoff.normalize(f32::NAN), cutoff.normalize(cutoff.default));
    }

    #[test]
    fn structure_ignores_knobs_but_not_identity_bypass_or_key_source() {
        let mut a = BuiltinEffect::new(BuiltinEffectKind::Compressor);
        a.sidechain = Some(crate::SidechainConfig::new(3));
        let mut b = a.clone();
        b.threshold_db = -40.0;
        b.sidechain.as_mut().unwrap().hpf_hz = 200.0;
        assert_eq!(a.structure(), b.structure());
        assert_eq!(a.without_live_params(), b.without_live_params());
        b.sidechain = Some(crate::SidechainConfig::new(5));
        assert_ne!(a.structure(), b.structure());
        b = a.clone();
        b.enabled = false;
        assert_ne!(a.without_live_params(), b.without_live_params());
    }

    #[test]
    fn track_params_lists_mixer_and_each_effect_by_uid() {
        let mut track = Track::new(9, "Pad", TrackKind::Midi);
        track
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
        track
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::VocalReverb));
        let params = track_params(&track);
        assert_eq!(params.len(), 2 + 3 + 3);
        assert_eq!(params[0].id.device, MIXER_DEVICE);
        assert_eq!(params[2].id.device, track.effects[0].uid);
        assert_eq!(params[5].id.device, track.effects[1].uid);
        assert_eq!(params[5].id.index, EffectParam::Wet as u16);
        assert!(
            params
                .iter()
                .all(|p| p.min <= p.default && p.default <= p.max)
        );
    }

    #[test]
    fn track_params_omit_structural_native_effect_parameters() {
        let mut track = Track::new(9, "Mod", TrackKind::Audio);
        track
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Flanger));
        track
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Gate));
        let listed: Vec<(u64, u16)> = track_params(&track)
            .into_iter()
            .map(|param| (param.id.device, param.id.index))
            .collect();
        let flanger = track.effects[0].uid;
        let gate = track.effects[1].uid;
        assert!(
            !listed.contains(&(flanger, EffectParam::FlangerThroughZero as u16)),
            "through-zero changes latency and is not automatable"
        );
        assert!(
            !listed.contains(&(gate, EffectParam::GateLookahead as u16)),
            "gate lookahead is structural and not automatable"
        );
        assert!(listed.contains(&(flanger, EffectParam::FlangerDelay as u16)));
    }

    #[test]
    fn lnf1_track_params_use_the_same_physical_contract_as_the_engine() {
        let mut track = Track::new(9, "Piano", TrackKind::Midi);
        track.instrument = Some(crate::BuiltinInstrument::lnf1(
            crate::lnf1_params::PARAM_SPECS.map(|spec| spec.default),
        ));
        let params = track_params(&track);
        assert_eq!(params.len(), 2 + crate::lnf1_params::PARAM_COUNT);
        for (actual, spec) in params[2..].iter().zip(crate::lnf1_params::PARAM_SPECS) {
            assert_eq!(actual.id.device, INSTRUMENT_DEVICE);
            assert_eq!(actual.id.index, spec.id as u16);
            assert_eq!(
                (actual.min, actual.max, actual.default),
                (spec.min, spec.max, spec.default)
            );
        }
    }

    #[test]
    fn native_track_params_use_named_first_preset_contract_even_for_short_values() {
        for bank in [
            crate::PNO1_BANK,
            crate::EPN1_BANK,
            crate::SYN1_BANK,
            crate::JUNE6_BANK,
            crate::FM1_BANK,
            crate::LDR3_BANK,
        ] {
            let mut track = Track::new(9, "Native", TrackKind::Midi);
            track.instrument = Some(crate::BuiltinInstrument::native(bank, "old", vec![0.4]));
            let (specs, defaults) = crate::native_params::for_bank(bank).unwrap();
            let params = track_params(&track);
            assert_eq!(params.len(), 2 + specs.len());
            for (index, ((actual, spec), default)) in
                params[2..].iter().zip(specs).zip(defaults).enumerate()
            {
                assert_eq!(actual.id.index as usize, index);
                assert!(actual.name.ends_with(spec.name));
                assert_eq!(
                    (actual.min, actual.max, actual.default),
                    (0.0, 1.0, *default)
                );
            }
        }
    }

    #[test]
    fn legacy_instruments_without_payload_expose_parameters_and_preset_resets() {
        let mut track = Track::new(9, "Legacy", TrackKind::Midi);
        track.instrument = Some(crate::BuiltinInstrument::new(crate::LNF1_BANK, "LNF-1"));
        assert_eq!(
            track_params(&track).len(),
            2 + crate::lnf1_params::PARAM_COUNT
        );
        for bank in [
            crate::PNO1_BANK,
            crate::EPN1_BANK,
            crate::SYN1_BANK,
            crate::JUNE6_BANK,
            crate::FM1_BANK,
            crate::LDR3_BANK,
        ] {
            track.instrument = Some(crate::BuiltinInstrument::new(bank, "unknown"));
            let (specs, defaults) = crate::native_params::for_bank(bank).unwrap();
            let actual = track_params(&track);
            assert_eq!(actual.len(), 2 + specs.len());
            assert_eq!(actual[2].default, defaults[0]);
        }
        track.instrument = Some(crate::BuiltinInstrument::new(crate::EPN1_BANK, " bRiGhT "));
        let actual = track_params(&track);
        assert_eq!(actual[2 + 2].default, 1.0, "Bright's hardness reset");
    }

    #[test]
    fn fresh_uids_are_unique_and_load_repairs_missing_and_duplicate_ids() {
        let a = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        let b = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        assert_ne!(a.uid, 0);
        assert_ne!(a.uid, b.uid);
        let mut project = crate::Project::new("Uids", crate::Tempo::default());
        let mut track = Track::new(1, "A", TrackKind::Audio);
        let mut old = BuiltinEffect::new(BuiltinEffectKind::Eq8);
        old.uid = 0;
        track.effects = vec![old, a.clone(), a.clone(), b.clone()];
        project.tracks.push(track);
        assert!(project.ensure_effect_uids());
        let uids: Vec<u64> = project.tracks[0].effects.iter().map(|e| e.uid).collect();
        assert!(uids.iter().all(|&uid| uid != 0));
        assert_ne!(uids[1], a.uid, "the ambiguous id is retired");
        assert_ne!(uids[2], a.uid, "the ambiguous id is retired");
        assert_eq!(uids[3], b.uid, "a unique id is kept");
        assert_ne!(uids[2], uids[1]);
        assert!(!project.ensure_effect_uids(), "idempotent");

        // An old file without uids loads with fresh ones.
        let mut json = serde_json::to_value(&project).unwrap();
        for effect in json["tracks"][0]["effects"].as_array_mut().unwrap() {
            effect.as_object_mut().unwrap().remove("uid");
        }
        let loaded =
            crate::load_project_bytes(serde_json::to_string(&json).unwrap().as_bytes()).unwrap();
        let uids: Vec<u64> = loaded.project.tracks[0]
            .effects
            .iter()
            .map(|e| e.uid)
            .collect();
        assert!(uids.iter().all(|&uid| uid != 0));
        assert_ne!(uids[0], uids[1]);
    }
}

#[cfg(test)]
mod midi_fx_assembly_contract_tests {
    use super::*;

    #[test]
    fn seven_device_tables_match_default_payloads_and_stable_indices() {
        for kind in MidiEffectKind::ALL {
            let defaults = MidiEffect::default_params(kind);
            let table = midi_effect_params(kind);
            assert_eq!(defaults.len(), table.len(), "{kind:?}");
            if kind == MidiEffectKind::Random {
                assert_eq!(table.len(), 5);
                assert!(midi_effect_param_info(kind, 5).is_none());
            }
            for (slot, &(id, _, min, max)) in table.iter().enumerate() {
                assert_eq!(usize::from(id), slot);
                let info = midi_effect_param_info(kind, id).unwrap();
                assert!(info.default.is_finite() && info.default >= min && info.default <= max);
                let roundtrip = info.denormalize(info.normalize(info.default));
                assert!((roundtrip - info.default).abs() <= 1e-4 * info.default.abs().max(1.0));
            }
        }
    }
}
