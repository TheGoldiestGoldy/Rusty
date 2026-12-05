// SPDX-License-Identifier: GPL-3.0-or-later
//! Stable LNF-1 parameter identities and physical-value contracts.

/// Number of stable LNF-1 parameters.
pub const PARAM_COUNT: usize = 20;

/// Stable IDs intentionally match the documented LNF import names.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Lnf1ParamId {
    Instrument,
    FineTuning,
    RandomDetuning,
    StretchTuning,
    EnvDecay,
    EnvRelease,
    VelocitySensitivity,
    Hardness,
    VelocityToHardness,
    MufflingFilter,
    VelocityToMuffling,
    Modulation,
    LfoRate,
    TrebleBoost,
    Overdrive,
    StereoWidth,
    ReverbSize,
    ReverbDamp,
    ReverbMix,
    OutputLevel,
}

impl Lnf1ParamId {
    pub const ALL: [Self; PARAM_COUNT] = [
        Self::Instrument,
        Self::FineTuning,
        Self::RandomDetuning,
        Self::StretchTuning,
        Self::EnvDecay,
        Self::EnvRelease,
        Self::VelocitySensitivity,
        Self::Hardness,
        Self::VelocityToHardness,
        Self::MufflingFilter,
        Self::VelocityToMuffling,
        Self::Modulation,
        Self::LfoRate,
        Self::TrebleBoost,
        Self::Overdrive,
        Self::StereoWidth,
        Self::ReverbSize,
        Self::ReverbDamp,
        Self::ReverbMix,
        Self::OutputLevel,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Instrument => "instrument",
            Self::FineTuning => "fineTuning",
            Self::RandomDetuning => "randomDetuning",
            Self::StretchTuning => "stretchTuning",
            Self::EnvDecay => "envDecay",
            Self::EnvRelease => "envRelease",
            Self::VelocitySensitivity => "velocitySensitivity",
            Self::Hardness => "hardness",
            Self::VelocityToHardness => "velocityToHardness",
            Self::MufflingFilter => "mufflingFilter",
            Self::VelocityToMuffling => "velocityToMuffling",
            Self::Modulation => "modulation",
            Self::LfoRate => "lfoRate",
            Self::TrebleBoost => "trebleBoost",
            Self::Overdrive => "overdrive",
            Self::StereoWidth => "stereoWidth",
            Self::ReverbSize => "reverbSize",
            Self::ReverbDamp => "reverbDamp",
            Self::ReverbMix => "reverbMix",
            Self::OutputLevel => "outputLevel",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lnf1ParamSpec {
    pub id: Lnf1ParamId,
    pub name: &'static str,
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub default: f32,
}

impl Lnf1ParamSpec {
    /// Unit of the value stored in the project and sent to the engine.
    pub const fn unit(self) -> crate::params::ParamUnit {
        use crate::params::ParamUnit as U;
        match self.id {
            Lnf1ParamId::Instrument => U::Choice,
            Lnf1ParamId::FineTuning | Lnf1ParamId::StretchTuning => U::Cents,
            Lnf1ParamId::RandomDetuning => U::Percent,
            Lnf1ParamId::EnvDecay
            | Lnf1ParamId::EnvRelease
            | Lnf1ParamId::VelocitySensitivity
            | Lnf1ParamId::VelocityToHardness
            | Lnf1ParamId::MufflingFilter
            | Lnf1ParamId::VelocityToMuffling
            | Lnf1ParamId::Overdrive
            | Lnf1ParamId::StereoWidth
            | Lnf1ParamId::ReverbDamp
            | Lnf1ParamId::ReverbMix => U::PercentPoints,
            Lnf1ParamId::OutputLevel => U::Decibels,
            _ => U::Unitless,
        }
    }

    /// Encoders use linear travel; the instrument selector is a choice.
    pub const fn taper(self) -> crate::params::ParamTaper {
        match self.id {
            Lnf1ParamId::Instrument => crate::params::ParamTaper::Stepped,
            _ => crate::params::ParamTaper::Linear,
        }
    }

    pub fn normalize(self, value: f32) -> f32 {
        let value = if value.is_finite() {
            value
        } else {
            self.default
        };
        ((value.clamp(self.min, self.max) - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
    }

    pub fn denormalize(self, value: f32) -> f32 {
        let value = if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            self.normalize(self.default)
        };
        let result = self.min + value * (self.max - self.min);
        if self.taper() == crate::params::ParamTaper::Stepped {
            result.round()
        } else {
            result
        }
    }
}

macro_rules! spec {
    ($id:ident, $name:literal, $min:expr, $max:expr, $step:expr, $default:expr) => {
        Lnf1ParamSpec {
            id: Lnf1ParamId::$id,
            name: $name,
            min: $min,
            max: $max,
            step: $step,
            default: $default,
        }
    };
}

pub const PARAM_SPECS: [Lnf1ParamSpec; PARAM_COUNT] = [
    spec!(Instrument, "instrument", 0.0, 1.0, 1.0, 0.0),
    spec!(FineTuning, "fine", -50.0, 50.0, 0.1, 0.0),
    spec!(RandomDetuning, "random", 0.0, 1.0, 0.001, 0.0),
    spec!(StretchTuning, "stretch", -50.0, 50.0, 0.1, 0.0),
    spec!(EnvDecay, "decay", 0.0, 100.0, 1.0, 50.0),
    spec!(EnvRelease, "release", 0.0, 100.0, 1.0, 50.0),
    spec!(VelocitySensitivity, "vel sens", 0.0, 100.0, 1.0, 33.0),
    spec!(Hardness, "hardness", -50.0, 50.0, 0.1, 0.0),
    spec!(VelocityToHardness, "vel→hard", 0.0, 100.0, 1.0, 50.0),
    spec!(MufflingFilter, "muffle", 0.0, 100.0, 1.0, 0.0),
    spec!(VelocityToMuffling, "vel→muffle", 0.0, 100.0, 1.0, 50.0),
    spec!(Modulation, "mod", 0.0, 1.0, 0.001, 0.5),
    spec!(LfoRate, "rate", 0.0, 1.0, 0.001, 0.0),
    spec!(TrebleBoost, "eq", -50.0, 50.0, 1.0, 0.0),
    spec!(Overdrive, "drive", 0.0, 100.0, 0.1, 0.0),
    spec!(StereoWidth, "width", 0.0, 200.0, 1.0, 100.0),
    spec!(ReverbSize, "size", 0.0, 10.0, 0.01, 7.0),
    spec!(ReverbDamp, "hf damp", 0.0, 100.0, 0.01, 70.0),
    spec!(ReverbMix, "mix", 0.0, 100.0, 0.01, 90.0),
    spec!(OutputLevel, "level", -24.0, 0.0, 0.01, -12.0),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_specs_and_physical_defaults_remain_stable() {
        for (index, (id, spec)) in Lnf1ParamId::ALL.into_iter().zip(PARAM_SPECS).enumerate() {
            assert_eq!(id.index(), index);
            assert_eq!(spec.id, id);
            assert!(!id.key().is_empty());
            assert!(spec.min < spec.max);
            assert!((spec.min..=spec.max).contains(&spec.default));
            assert_eq!(spec.denormalize(0.0), spec.min);
            assert_eq!(spec.denormalize(1.0), spec.max);
            assert!((spec.denormalize(spec.normalize(spec.default)) - spec.default).abs() < 0.0001);
            assert_eq!(spec.normalize(f32::NAN), spec.normalize(spec.default));
        }
        assert_eq!(Lnf1ParamId::FineTuning as u8, 1);
        assert_eq!(Lnf1ParamId::OutputLevel as u8, 19);
        assert_eq!(PARAM_SPECS[1].unit(), crate::params::ParamUnit::Cents);
        assert_eq!(PARAM_SPECS[19].unit(), crate::params::ParamUnit::Decibels);
        assert_eq!(PARAM_SPECS[0].denormalize(0.49), 0.0);
        assert_eq!(PARAM_SPECS[0].denormalize(0.5), 1.0);
    }
}
