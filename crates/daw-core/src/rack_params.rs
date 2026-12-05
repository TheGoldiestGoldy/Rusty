// SPDX-License-Identifier: GPL-3.0-or-later
//! Stable metadata for drum-pad and multisampler live parameter fields.

use crate::params::{DeviceParamInfo, ParamTaper, ParamUnit};

/// The field discriminants match the drum engine's cells for each pad.
#[repr(u16)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DrumField {
    Note,
    Gain,
    Pan,
    Tune,
    Decay,
    Choke,
    Muted,
}

impl DrumField {
    pub const ALL: [Self; 7] = [
        Self::Note,
        Self::Gain,
        Self::Pan,
        Self::Tune,
        Self::Decay,
        Self::Choke,
        Self::Muted,
    ];
    pub const COUNT: usize = Self::ALL.len();

    /// Flatten a pad/field identity without changing the existing cell order.
    pub fn index(self, pad: usize) -> Option<u16> {
        (pad < crate::DRUM_PADS).then(|| (pad * Self::COUNT + self as usize) as u16)
    }

    pub fn info(self, pad: usize) -> Option<DeviceParamInfo> {
        use DrumField as P;
        let index = self.index(pad)?;
        let d = crate::DrumPad::empty(crate::DRUM_FIRST_NOTE + pad as u8);
        let (name, min, max, default, unit, taper) = match self {
            P::Note => (
                "Note",
                0.0,
                127.0,
                f32::from(d.note),
                ParamUnit::Choice,
                ParamTaper::Stepped,
            ),
            P::Gain => (
                "Gain",
                0.0,
                2.0,
                d.gain,
                ParamUnit::Multiplier,
                ParamTaper::Linear,
            ),
            P::Pan => (
                "Pan",
                -1.0,
                1.0,
                d.pan,
                ParamUnit::Unitless,
                ParamTaper::Linear,
            ),
            P::Tune => (
                "Tune",
                -24.0,
                24.0,
                d.tune_st,
                ParamUnit::Semitones,
                ParamTaper::Linear,
            ),
            P::Decay => (
                "Decay",
                0.0,
                10.0,
                d.decay_s,
                ParamUnit::Seconds,
                ParamTaper::Linear,
            ),
            P::Choke => (
                "Choke",
                0.0,
                8.0,
                f32::from(d.choke.unwrap_or(0)),
                ParamUnit::Choice,
                ParamTaper::Stepped,
            ),
            P::Muted => (
                "Mute",
                0.0,
                1.0,
                f32::from(d.muted),
                ParamUnit::Boolean,
                ParamTaper::Stepped,
            ),
        };
        Some(DeviceParamInfo {
            index,
            name,
            min,
            max,
            default,
            unit,
            taper,
        })
    }
}

/// These four values have independent atomics in the multisampler engine.
#[repr(u16)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MultiSamplerParam {
    Gain,
    Tune,
    ReleaseScale,
    Velocity,
}

impl MultiSamplerParam {
    pub const ALL: [Self; 4] = [Self::Gain, Self::Tune, Self::ReleaseScale, Self::Velocity];
    pub const fn range(self) -> (f32, f32) {
        match self {
            Self::Gain => (0.0, 2.0),
            Self::Tune => (-24.0, 24.0),
            Self::ReleaseScale => (0.1, 4.0),
            Self::Velocity => (0.0, 1.0),
        }
    }
    pub fn info(self) -> DeviceParamInfo {
        let d = crate::MultiSamplerState::default();
        let (name, default, unit) = match self {
            Self::Gain => ("Gain", d.gain, ParamUnit::Multiplier),
            Self::Tune => ("Tune", d.tune_st, ParamUnit::Semitones),
            Self::ReleaseScale => ("Release", d.release_scale, ParamUnit::Multiplier),
            Self::Velocity => ("Velocity", d.velocity_sens, ParamUnit::Percent),
        };
        let (min, max) = self.range();
        DeviceParamInfo {
            index: self as u16,
            name,
            min,
            max,
            default,
            unit,
            taper: ParamTaper::Linear,
        }
    }

    /// Existing editor reset, which differs from the creation default for
    /// gain: new multisamplers start at 0.7, while the gain knob resets to 1.
    pub fn control_reset(self) -> f32 {
        match self {
            Self::Gain => 1.0,
            _ => self.info().default,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drum_identities_are_unique_and_match_existing_pad_cell_order() {
        for pad in 0..crate::DRUM_PADS {
            for field in DrumField::ALL {
                let info = field.info(pad).unwrap();
                assert_eq!(usize::from(info.index), pad * 7 + field as usize);
                assert!((info.min..=info.max).contains(&info.default));
                assert!(
                    (info.denormalize(info.normalize(info.default)) - info.default).abs() < 0.001
                );
            }
        }
        assert_eq!(DrumField::Note.info(0).unwrap().default, 36.0);
        assert_eq!(DrumField::Note.info(15).unwrap().default, 51.0);
        assert!(DrumField::Gain.info(crate::DRUM_PADS).is_none());
        assert!(DrumField::Gain.info(usize::MAX).is_none());
    }

    #[test]
    fn multisampler_defaults_and_identity_are_valid() {
        for (index, param) in MultiSamplerParam::ALL.into_iter().enumerate() {
            let info = param.info();
            assert_eq!(usize::from(info.index), index);
            assert!((info.min..=info.max).contains(&info.default));
            assert!((info.denormalize(info.normalize(info.default)) - info.default).abs() < 0.001);
        }
        assert_eq!(MultiSamplerParam::Gain.info().default, 0.7);
        assert_eq!(MultiSamplerParam::Gain.control_reset(), 1.0);
    }
}
