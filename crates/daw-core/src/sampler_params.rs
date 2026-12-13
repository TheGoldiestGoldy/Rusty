// SPDX-License-Identifier: GPL-3.0-or-later
//! Stable identities for the sampler's existing atomic parameter cells.

use crate::params::{DeviceParamInfo, ParamTaper, ParamUnit};

/// The discriminants match the sampler engine's existing cell order.
#[repr(u16)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SamplerParam {
    RootNote,
    Tune,
    Fine,
    Start,
    End,
    LoopOn,
    LoopStart,
    LoopEnd,
    Attack,
    Decay,
    Sustain,
    Release,
    Cutoff,
    Resonance,
    Velocity,
    Mono,
    Glide,
    Gain,
    FilterType,
    FilterSlope,
    FilterEnvAmount,
    FilterEnvAttack,
    FilterEnvDecay,
    FilterEnvSustain,
    FilterEnvRelease,
    LfoTarget,
    LfoRate,
    LfoDepth,
}

impl SamplerParam {
    pub const ALL: [Self; 28] = [
        Self::RootNote,
        Self::Tune,
        Self::Fine,
        Self::Start,
        Self::End,
        Self::LoopOn,
        Self::LoopStart,
        Self::LoopEnd,
        Self::Attack,
        Self::Decay,
        Self::Sustain,
        Self::Release,
        Self::Cutoff,
        Self::Resonance,
        Self::Velocity,
        Self::Mono,
        Self::Glide,
        Self::Gain,
        Self::FilterType,
        Self::FilterSlope,
        Self::FilterEnvAmount,
        Self::FilterEnvAttack,
        Self::FilterEnvDecay,
        Self::FilterEnvSustain,
        Self::FilterEnvRelease,
        Self::LfoTarget,
        Self::LfoRate,
        Self::LfoDepth,
    ];

    /// Engine limits for a single value; start/end require additional paired
    /// validation, which remains in the engine's existing from-state path.
    pub const fn range(self) -> (f32, f32) {
        match self {
            Self::RootNote => (0.0, 127.0),
            Self::Tune => (-24.0, 24.0),
            Self::Fine => (-100.0, 100.0),
            Self::Start => (0.0, 0.999),
            Self::End => (0.001, 1.0),
            Self::Attack
            | Self::Decay
            | Self::Release
            | Self::FilterEnvAttack
            | Self::FilterEnvDecay
            | Self::FilterEnvRelease => (0.0, 10.0),
            Self::Cutoff => (20.0, 20_000.0),
            Self::Glide => (0.0, 5.0),
            Self::Gain => (0.0, 2.0),
            Self::FilterType => (0.0, 3.0),
            Self::FilterSlope => (0.0, 1.0),
            Self::LfoTarget => (0.0, 3.0),
            Self::LfoRate => (0.01, 20.0),
            _ => (0.0, 1.0),
        }
    }

    pub fn info(self) -> DeviceParamInfo {
        use SamplerParam as P;
        let d = crate::SamplerState::default();
        let (name, default, unit, taper) = match self {
            P::RootNote => (
                "Root note",
                f32::from(d.root_note),
                ParamUnit::Choice,
                ParamTaper::Stepped,
            ),
            P::Tune => ("Tune", d.tune_st, ParamUnit::Semitones, ParamTaper::Linear),
            P::Fine => ("Fine", d.fine_ct, ParamUnit::Cents, ParamTaper::Linear),
            P::Start => ("Start", d.start, ParamUnit::Percent, ParamTaper::Linear),
            P::End => ("End", d.end, ParamUnit::Percent, ParamTaper::Linear),
            P::LoopOn => (
                "Loop",
                f32::from(d.loop_on),
                ParamUnit::Boolean,
                ParamTaper::Stepped,
            ),
            P::LoopStart => (
                "Loop start",
                d.loop_start,
                ParamUnit::Percent,
                ParamTaper::Linear,
            ),
            P::LoopEnd => (
                "Loop end",
                d.loop_end,
                ParamUnit::Percent,
                ParamTaper::Linear,
            ),
            P::Attack => ("Attack", d.attack_s, ParamUnit::Seconds, ParamTaper::Linear),
            P::Decay => ("Decay", d.decay_s, ParamUnit::Seconds, ParamTaper::Linear),
            P::Sustain => ("Sustain", d.sustain, ParamUnit::Percent, ParamTaper::Linear),
            P::Release => (
                "Release",
                d.release_s,
                ParamUnit::Seconds,
                ParamTaper::Linear,
            ),
            P::Cutoff => (
                "Cutoff",
                d.cutoff_hz,
                ParamUnit::Hertz,
                ParamTaper::Logarithmic,
            ),
            P::Resonance => (
                "Resonance",
                d.resonance,
                ParamUnit::Percent,
                ParamTaper::Linear,
            ),
            P::Velocity => (
                "Velocity",
                d.velocity_sens,
                ParamUnit::Percent,
                ParamTaper::Linear,
            ),
            P::Mono => (
                "Mono",
                f32::from(d.mono),
                ParamUnit::Boolean,
                ParamTaper::Stepped,
            ),
            P::Glide => ("Glide", d.glide_s, ParamUnit::Seconds, ParamTaper::Linear),
            P::Gain => ("Gain", d.gain, ParamUnit::Multiplier, ParamTaper::Linear),
            P::FilterType => (
                "Filter type",
                f32::from(d.filter_type as u8),
                ParamUnit::Choice,
                ParamTaper::Stepped,
            ),
            P::FilterSlope => (
                "Slope",
                f32::from(d.filter_slope as u8),
                ParamUnit::Choice,
                ParamTaper::Stepped,
            ),
            P::FilterEnvAmount => (
                "Env amount",
                d.filter_env_amount,
                ParamUnit::Percent,
                ParamTaper::Linear,
            ),
            P::FilterEnvAttack => (
                "Filter attack",
                d.filter_env_attack_s,
                ParamUnit::Seconds,
                ParamTaper::Linear,
            ),
            P::FilterEnvDecay => (
                "Filter decay",
                d.filter_env_decay_s,
                ParamUnit::Seconds,
                ParamTaper::Linear,
            ),
            P::FilterEnvSustain => (
                "Filter sustain",
                d.filter_env_sustain,
                ParamUnit::Percent,
                ParamTaper::Linear,
            ),
            P::FilterEnvRelease => (
                "Filter release",
                d.filter_env_release_s,
                ParamUnit::Seconds,
                ParamTaper::Linear,
            ),
            P::LfoTarget => (
                "LFO target",
                f32::from(d.lfo_target as u8),
                ParamUnit::Choice,
                ParamTaper::Stepped,
            ),
            P::LfoRate => (
                "LFO rate",
                d.lfo_rate_hz,
                ParamUnit::Hertz,
                ParamTaper::Logarithmic,
            ),
            P::LfoDepth => (
                "LFO depth",
                d.lfo_depth,
                ParamUnit::Percent,
                ParamTaper::Linear,
            ),
        };
        let (min, max) = self.range();
        DeviceParamInfo {
            index: self as u16,
            name,
            min,
            max,
            default,
            unit,
            taper,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampler_cell_indices_and_defaults_are_stable() {
        for (index, param) in SamplerParam::ALL.into_iter().enumerate() {
            let info = param.info();
            assert_eq!(info.index as usize, index);
            assert!((info.min..=info.max).contains(&info.default));
            assert!((info.denormalize(info.normalize(info.default)) - info.default).abs() < 0.001);
        }
        assert_eq!(SamplerParam::Cutoff as u16, 12);
        assert_eq!(SamplerParam::Gain as u16, 17);
        assert_eq!(SamplerParam::FilterType as u16, 18);
        assert_eq!(SamplerParam::LfoDepth as u16, 27);
    }
}
