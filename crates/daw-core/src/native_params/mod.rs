// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared native instrument parameter and page metadata.

pub mod dx10;
pub mod epiano;
pub mod june;
pub mod jx10;
pub mod ladder;
mod ladder_presets;
pub mod piano;
pub mod presets;
pub mod tines;

/// How a normalized parameter is shown to the user.
pub type ParamFormatter = fn(f32) -> String;

#[derive(Clone, Copy, Debug)]
pub struct NativeParamSpec {
    /// Full name, used for hover help.
    pub name: &'static str,
    /// Up to eight characters, printed under the knob.
    pub short: &'static str,
    pub help: &'static str,
    pub format: ParamFormatter,
}

#[derive(Clone, Copy, Debug)]
pub struct NativePreset {
    pub name: &'static str,
    pub values: &'static [f32],
}

#[derive(Clone, Copy, Debug)]
pub struct NativePage {
    pub label: &'static str,
    pub params: &'static [usize],
}

/// Metadata and first-preset defaults for the normalized values stored by a
/// native device. The slice position is its stable parameter index.
pub fn for_bank(bank: &str) -> Option<(&'static [NativeParamSpec], &'static [f32])> {
    match bank {
        crate::TINES73_BANK => Some((tines::SPECS, tines::DEFAULT_VALUES)),
        crate::PNO1_BANK => Some((piano::SPECS, piano::DEFAULT_VALUES)),
        crate::EPN1_BANK => Some((epiano::SPECS, epiano::DEFAULT_VALUES)),
        crate::JUNE6_BANK => Some((june::SPECS, june::DEFAULT_VALUES)),
        crate::SYN1_BANK => Some((jx10::SPECS, jx10::DEFAULT_VALUES)),
        crate::LDR3_BANK => Some((ladder::SPECS, ladder::PRESETS[0].values)),
        crate::FM1_BANK => Some((dx10::SPECS, dx10::DEFAULT_VALUES)),
        _ => None,
    }
}

/// The same factory presets used by the engine and device editor.
pub fn presets_for_bank(bank: &str) -> Option<&'static [NativePreset]> {
    match bank {
        crate::TINES73_BANK => Some(tines::PRESETS),
        crate::PNO1_BANK => Some(piano::PRESETS),
        crate::EPN1_BANK => Some(epiano::PRESETS),
        crate::JUNE6_BANK => Some(june::PRESETS),
        crate::SYN1_BANK => Some(presets::JX10_PRESETS),
        crate::LDR3_BANK => Some(ladder::PRESETS),
        crate::FM1_BANK => Some(presets::DX10_PRESETS),
        _ => None,
    }
}

/// Match the editor's knob reset: a named preset, or the first if unknown.
pub fn reset_values(bank: &str, name: &str) -> Option<&'static [f32]> {
    let presets = presets_for_bank(bank)?;
    presets
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name.trim()))
        .or_else(|| presets.first())
        .map(|p| p.values)
}

/// A native device stores normalized values, irrespective of how its
/// formatter presents them. The selected preset supplies its knob reset.
pub fn param_info(
    bank: &str,
    preset: &str,
    index: usize,
) -> Option<crate::params::DeviceParamInfo> {
    let (specs, _) = for_bank(bank)?;
    let spec = specs.get(index)?;
    let default = *reset_values(bank, preset)?.get(index)?;
    Some(crate::params::DeviceParamInfo {
        index: u16::try_from(index).ok()?,
        name: spec.name,
        min: 0.0,
        max: 1.0,
        default,
        unit: crate::params::ParamUnit::Unitless,
        taper: crate::params::ParamTaper::Linear,
    })
}

// ------------------------------------------------------------ formatters

fn fmt_percent(value: f32) -> String {
    format!("{:.0}%", value * 100.0)
}

fn fmt_bipolar(value: f32) -> String {
    format!("{:+.0}", (value - 0.5) * 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tines_presets_and_reset_values_cover_sixteen_controls() {
        let bank = "rusty-tines-73";
        assert_eq!(crate::native_device(bank).unwrap().name, "Rusty Tines 73");
        let presets = presets_for_bank(bank).unwrap();
        assert_eq!(presets.len(), 6);
        for preset in presets {
            assert_eq!(preset.values.len(), 16);
            for (i, &v) in preset.values.iter().enumerate() {
                assert_eq!(param_info(bank, preset.name, i).unwrap().default, v);
            }
            assert!(param_info(bank, preset.name, 16).is_none());
        }
    }

    #[test]
    fn native_metadata_has_stable_indices_and_first_preset_defaults() {
        for (bank, count, first, last) in [
            (crate::PNO1_BANK, 12, "Envelope decay", "Stretch tuning"),
            (crate::EPN1_BANK, 12, "Envelope decay", "Overdrive"),
            (crate::SYN1_BANK, 24, "Oscillator mix", "Tuning"),
            (crate::LDR3_BANK, 46, "Cutoff", "Delay feedback"),
            ("rusty-june-6", 29, "LFO rate", "Filter polarity"),
            (crate::FM1_BANK, 16, "Attack", "LFO rate"),
        ] {
            let (specs, defaults) = for_bank(bank).unwrap();
            assert_eq!(specs.len(), count, "{bank}");
            assert_eq!(defaults.len(), count, "{bank}");
            assert_eq!(specs[0].name, first);
            assert_eq!(specs[count - 1].name, last);
            for (spec, value) in specs.iter().zip(defaults) {
                assert!(!spec.name.is_empty());
                assert!((0.0..=1.0).contains(value), "{bank}: {spec:?}");
            }
        }
        assert!(for_bank("unknown").is_none());
        assert!(param_info(crate::EPN1_BANK, "Bright", 99).is_none());
        let bright = param_info(crate::EPN1_BANK, "bright", 2).unwrap();
        assert_eq!(bright.index, 2);
        assert_eq!(bright.default, 1.0);
        assert_eq!((bright.min, bright.max), (0.0, 1.0));
        assert_eq!(bright.unit, crate::params::ParamUnit::Unitless);
        assert_eq!(bright.taper, crate::params::ParamTaper::Linear);
    }
}
