// SPDX-License-Identifier: GPL-3.0-or-later
//! Curated built-in instrument rack catalog.
//!
//! These presets map to General MIDI (GM) bank/program numbers so a single
//! SoundFont (`.sf2`) bank can serve every instrument. Each MIDI track owns one
//! mono-timbral instrument on a single MIDI channel; drums use channel 9 and a
//! GM percussion kit. The catalog lives in `daw-core` so both the audio engine
//! and the desktop UI resolve presets from one source of truth.

use serde::{Deserialize, Serialize};

/// Ableton-style browser categories for the built-in rack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstrumentCategory {
    PianosKeys,
    Bass,
    StringsBrass,
    ClassicSynths,
    DrumsPercussion,
}

impl InstrumentCategory {
    pub const ALL: [Self; 5] = [
        Self::PianosKeys,
        Self::Bass,
        Self::StringsBrass,
        Self::ClassicSynths,
        Self::DrumsPercussion,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::PianosKeys => "Pianos & Keys",
            Self::Bass => "Bass",
            Self::StringsBrass => "Strings & Brass",
            Self::ClassicSynths => "Classic Synths",
            Self::DrumsPercussion => "Drums & Percussion",
        }
    }
}

/// A single curated preset. `channel`/`program` are the GM values sent to the
/// SoundFont synthesizer; melodic presets use channel 0 and drums use channel 9.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstrumentPreset {
    pub name: &'static str,
    pub category: InstrumentCategory,
    pub channel: u8,
    pub program: u8,
}

impl InstrumentPreset {
    /// Whether this preset plays the GM percussion channel. Percussion presets
    /// are monophonic-per-slot GM kits; their `program` selects the kit.
    pub fn is_drum(self) -> bool {
        self.channel == 9
    }
}

/// The complete curated rack. Program numbers follow the General MIDI Level 1
/// sound set; drums are GM percussion kits selected by program change on
/// channel 9. SoundFonts that omit a specific kit fall back to the standard
/// kit inside `rustysynth`.
pub const PRESETS: &[InstrumentPreset] = &[
    // Pianos & Keys
    InstrumentPreset {
        name: "Acoustic Piano",
        category: InstrumentCategory::PianosKeys,
        channel: 0,
        program: 0,
    },
    InstrumentPreset {
        name: "Upright Piano",
        category: InstrumentCategory::PianosKeys,
        channel: 0,
        program: 1,
    },
    InstrumentPreset {
        name: "Rhodes",
        category: InstrumentCategory::PianosKeys,
        channel: 0,
        program: 4,
    },
    InstrumentPreset {
        name: "Wurlitzer",
        category: InstrumentCategory::PianosKeys,
        channel: 0,
        program: 5,
    },
    InstrumentPreset {
        name: "Clavinet",
        category: InstrumentCategory::PianosKeys,
        channel: 0,
        program: 7,
    },
    // Bass
    InstrumentPreset {
        name: "Acoustic Bass",
        category: InstrumentCategory::Bass,
        channel: 0,
        program: 32,
    },
    InstrumentPreset {
        name: "Electric Bass",
        category: InstrumentCategory::Bass,
        channel: 0,
        program: 33,
    },
    InstrumentPreset {
        name: "Fretless Bass",
        category: InstrumentCategory::Bass,
        channel: 0,
        program: 35,
    },
    InstrumentPreset {
        name: "Slap Bass",
        category: InstrumentCategory::Bass,
        channel: 0,
        program: 36,
    },
    // Strings & Brass
    InstrumentPreset {
        name: "String Ensemble",
        category: InstrumentCategory::StringsBrass,
        channel: 0,
        program: 48,
    },
    InstrumentPreset {
        name: "Slow Strings",
        category: InstrumentCategory::StringsBrass,
        channel: 0,
        program: 49,
    },
    InstrumentPreset {
        name: "Trumpet",
        category: InstrumentCategory::StringsBrass,
        channel: 0,
        program: 56,
    },
    InstrumentPreset {
        name: "Trombone",
        category: InstrumentCategory::StringsBrass,
        channel: 0,
        program: 57,
    },
    InstrumentPreset {
        name: "French Horn",
        category: InstrumentCategory::StringsBrass,
        channel: 0,
        program: 60,
    },
    InstrumentPreset {
        name: "Brass Section",
        category: InstrumentCategory::StringsBrass,
        channel: 0,
        program: 61,
    },
    // Classic Synths
    InstrumentPreset {
        name: "Analog Lead",
        category: InstrumentCategory::ClassicSynths,
        channel: 0,
        program: 81,
    },
    InstrumentPreset {
        name: "Analog Pad",
        category: InstrumentCategory::ClassicSynths,
        channel: 0,
        program: 89,
    },
    InstrumentPreset {
        name: "FM Keys",
        category: InstrumentCategory::ClassicSynths,
        channel: 0,
        program: 5,
    },
    // Drums & Percussion (GM channel 9 kits)
    InstrumentPreset {
        name: "Standard Kit",
        category: InstrumentCategory::DrumsPercussion,
        channel: 9,
        program: 0,
    },
    InstrumentPreset {
        name: "Room Kit",
        category: InstrumentCategory::DrumsPercussion,
        channel: 9,
        program: 8,
    },
    InstrumentPreset {
        name: "Power Kit",
        category: InstrumentCategory::DrumsPercussion,
        channel: 9,
        program: 16,
    },
    InstrumentPreset {
        name: "Electronic Kit",
        category: InstrumentCategory::DrumsPercussion,
        channel: 9,
        program: 24,
    },
    InstrumentPreset {
        name: "TR-808 Kit",
        category: InstrumentCategory::DrumsPercussion,
        channel: 9,
        program: 25,
    },
];

/// Resolve a preset name (case-insensitive) to its GM channel/program pair.
/// Returns `None` when the name is not part of the curated catalog.
pub fn resolve_preset(name: &str) -> Option<InstrumentPreset> {
    PRESETS
        .iter()
        .copied()
        .find(|preset| preset.name.eq_ignore_ascii_case(name.trim()))
}

/// Fallback preset used when a track has no instrument yet (or a stored preset
/// is no longer part of the catalog).
pub const DEFAULT_PRESET: InstrumentPreset = InstrumentPreset {
    name: "Acoustic Piano",
    category: InstrumentCategory::PianosKeys,
    channel: 0,
    program: 0,
};

/// A native (in-process, pure Rust) instrument device. Native devices are
/// stored on a track as a [`BuiltinInstrument`] whose `bank` is the device's
/// sentinel id, so old projects and SoundFont assignments keep their schema.
///
/// To add a native device: add one entry here, give `BuiltinInstrument` an
/// optional state field if the device has saved parameters, and add one arm to
/// `Studio::native_instrument_source` in `daw-ui` (studio_instrument_sources.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeDeviceInfo {
    /// Sentinel stored in `BuiltinInstrument::bank`. Never a file name.
    pub bank: &'static str,
    /// Short device name shown on the chassis and in the Library.
    pub name: &'static str,
    pub category: InstrumentCategory,
    /// One line for the Library row and the hover-help readout.
    pub summary: &'static str,
}

/// Sentinel bank id for the LNF-1 piano device.
pub const LNF1_BANK: &str = "lnf-1";

/// Sentinel bank ids for the Rusty instrument ports of the mda instruments.
/// The engine side lives in `daw_engine::native`.
pub const PNO1_BANK: &str = "rusty-pno-1";
pub const EPN1_BANK: &str = "rusty-epn-1";
pub const TINES73_BANK: &str = "rusty-tines-73";
pub const SYN1_BANK: &str = "rusty-syn-1";
pub const LDR3_BANK: &str = "rusty-ldr-3";
pub const FM1_BANK: &str = "rusty-fm-1";

/// Original six-voice JUNE-6 synthesiser.
pub const JUNE6_BANK: &str = "rusty-june-6";

/// Every native instrument device, in Library order.
pub const NATIVE_DEVICES: &[NativeDeviceInfo] = &[
    NativeDeviceInfo {
        bank: PNO1_BANK,
        name: "PNO-1",
        category: InstrumentCategory::PianosKeys,
        summary: "Sampled acoustic piano, 32 voices. Port of mda Piano (MIT).",
    },
    NativeDeviceInfo {
        bank: EPN1_BANK,
        name: "EPN-1",
        category: InstrumentCategory::PianosKeys,
        summary: "Sampled electric piano with tremolo, auto-pan and drive. Port of mda ePiano (MIT).",
    },
    NativeDeviceInfo {
        bank: SYN1_BANK,
        name: "SYN-1",
        category: InstrumentCategory::ClassicSynths,
        summary: "Two-oscillator analog poly synth with 52 patches. Port of mda JX10 (MIT).",
    },
    NativeDeviceInfo {
        bank: JUNE6_BANK,
        name: "JUNE-6",
        category: InstrumentCategory::ClassicSynths,
        summary: "Six-voice polysynth with pulse width modulation, resonant filter and stereo chorus.",
    },
    NativeDeviceInfo {
        bank: FM1_BANK,
        name: "FM-1",
        category: InstrumentCategory::ClassicSynths,
        summary: "Two-operator FM synth for keys, bells, basses. Port of mda DX10 (MIT).",
    },
    NativeDeviceInfo {
        bank: TINES73_BANK,
        name: "Rusty Tines 73",
        category: InstrumentCategory::PianosKeys,
        summary: "1977 Rhodes Mark I Stage 73. jRhodes3d samples by Jeffrey Learman, with stereo tremolo, tube drive and spring reverb.",
    },
    NativeDeviceInfo {
        bank: LDR3_BANK,
        name: "LDR-3",
        category: InstrumentCategory::ClassicSynths,
        summary: "Three oscillators, a ladder filter and eight voices. Adapted from rusted-moog (MIT).",
    },
    NativeDeviceInfo {
        bank: LNF1_BANK,
        name: "LNF-1",
        category: InstrumentCategory::PianosKeys,
        summary: "Original two-mode piano engine (acoustic and electric).",
    },
    NativeDeviceInfo {
        bank: crate::drum_rack::DRUM_RACK_BANK,
        name: "DRUM RACK",
        category: InstrumentCategory::DrumsPercussion,
        summary: "16 pads of one-shot samples with tune, decay, pan and choke groups.",
    },
    NativeDeviceInfo {
        bank: crate::drum_rack::SAMPLER_BANK,
        name: "SAMPLER",
        category: InstrumentCategory::ClassicSynths,
        summary: "Plays one sample across the keyboard with envelope, loop and filter.",
    },
    NativeDeviceInfo {
        bank: crate::multisampler::MULTISAMPLER_BANK,
        name: "MULTI-SAMPLER",
        category: InstrumentCategory::PianosKeys,
        summary: "Plays a multisampled SFZ instrument from the factory library: key and velocity zones, round robins, release samples and the sustain pedal.",
    },
];

/// Look up a native device by its sentinel bank id.
pub fn native_device(bank: &str) -> Option<&'static NativeDeviceInfo> {
    NATIVE_DEVICES.iter().find(|device| device.bank == bank)
}

/// Persisted instrument assignment for a MIDI track. `bank` is the SoundFont
/// file name (not a path) found in `assets/soundfonts/`; `preset` is a curated
/// catalog name. Old projects omit this field and fall back to the built-in
/// sine synth until a SoundFont is loaded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BuiltinInstrument {
    /// Persistent identity of a native instrument instance, independent of its preset.
    #[serde(default, skip_serializing_if = "crate::model::uid_is_zero")]
    pub uid: u64,
    pub bank: String,
    pub preset: String,
    /// Native LNF-1 parameter payload. Omitted for SoundFont assignments and
    /// for old projects, so their serialized representation stays compatible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lnf1_params: Option<[f32; 20]>,
    /// DRUM RACK pads. Only set when `bank` is `DRUM_RACK_BANK`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drum_rack: Option<crate::drum_rack::DrumRackState>,
    /// Normalized 0..=1 parameters of a Rusty native device (PNO-1, EPN-1,
    /// SYN-1, FM-1, JUNE-6). `preset` holds the factory preset name it started from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_params: Option<Vec<f32>>,
    /// SAMPLER settings. Only set when `bank` is `SAMPLER_BANK`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampler: Option<crate::sampler::SamplerState>,
    /// MULTI-SAMPLER settings. Only set when `bank` is `MULTISAMPLER_BANK`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multisampler: Option<crate::multisampler::MultiSamplerState>,
}

impl BuiltinInstrument {
    pub fn new(bank: impl Into<String>, preset: impl Into<String>) -> Self {
        let bank = bank.into();
        let uid = if native_device(&bank).is_some() {
            crate::model::fresh_effect_uid()
        } else {
            0
        };
        Self {
            uid,
            bank,
            preset: preset.into(),
            lnf1_params: None,
            drum_rack: None,
            native_params: None,
            sampler: None,
            multisampler: None,
        }
    }

    pub fn lnf1(params: [f32; 20]) -> Self {
        Self {
            lnf1_params: Some(params),
            ..Self::new(LNF1_BANK, LNF1_BANK)
        }
    }

    /// A native DRUM RACK assignment with the given pads.
    pub fn drum_rack(state: crate::drum_rack::DrumRackState) -> Self {
        Self {
            drum_rack: Some(state),
            ..Self::new(
                crate::drum_rack::DRUM_RACK_BANK,
                crate::drum_rack::DRUM_RACK_BANK,
            )
        }
    }

    /// A Rusty native device (PNO-1, EPN-1, SYN-1 or FM-1) with its
    /// parameters, starting from the named factory preset.
    pub fn native(bank: impl Into<String>, preset: impl Into<String>, params: Vec<f32>) -> Self {
        Self {
            native_params: Some(params),
            ..Self::new(bank, preset)
        }
    }

    /// A native SAMPLER assignment.
    pub fn sampler(state: crate::sampler::SamplerState) -> Self {
        Self {
            sampler: Some(state),
            ..Self::new(
                crate::drum_rack::SAMPLER_BANK,
                crate::drum_rack::SAMPLER_BANK,
            )
        }
    }

    /// A native MULTI-SAMPLER assignment.
    pub fn multisampler(state: crate::multisampler::MultiSamplerState) -> Self {
        Self {
            multisampler: Some(state),
            ..Self::new(
                crate::multisampler::MULTISAMPLER_BANK,
                crate::multisampler::MULTISAMPLER_BANK,
            )
        }
    }

    /// The native device this assignment selects, or `None` for a SoundFont.
    pub fn native_device(&self) -> Option<&'static NativeDeviceInfo> {
        native_device(&self.bank)
    }

    /// Resolve to a catalog entry, falling back to `DEFAULT_PRESET` when the
    /// stored name is unknown (e.g. an older project referencing a removed preset).
    pub fn resolve(&self) -> InstrumentPreset {
        resolve_preset(&self.preset).unwrap_or(DEFAULT_PRESET)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_has_a_distinct_name_and_valid_channel() {
        for preset in PRESETS {
            assert!((0..16).contains(&preset.channel), "{} channel", preset.name);
            assert!(
                (preset.is_drum() && preset.channel == 9)
                    || (!preset.is_drum() && preset.channel == 0),
                "{} must be channel 0 or 9",
                preset.name
            );
            assert!(preset.program <= 127, "{} program", preset.name);
        }
        let mut names: Vec<_> = PRESETS.iter().map(|p| p.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), PRESETS.len(), "duplicate preset names");
    }

    #[test]
    fn preset_resolution_is_case_insensitive_and_unknown_names_fall_back() {
        assert_eq!(resolve_preset("rhodes").unwrap().program, 4);
        assert_eq!(resolve_preset("  ACoustic Piano ").unwrap().program, 0);
        assert!(resolve_preset("does not exist").is_none());
        let unknown = BuiltinInstrument::new("Any.sf2", "does not exist");
        assert_eq!(unknown.resolve(), DEFAULT_PRESET);
        assert_eq!(unknown.resolve().channel, 0);
    }

    #[test]
    fn native_devices_have_unique_sentinels_that_are_not_soundfont_files() {
        let mut banks: Vec<_> = NATIVE_DEVICES.iter().map(|d| d.bank).collect();
        banks.sort_unstable();
        banks.dedup();
        assert_eq!(banks.len(), NATIVE_DEVICES.len());
        for device in NATIVE_DEVICES {
            assert!(!device.bank.ends_with(".sf2"), "{}", device.bank);
            assert_eq!(native_device(device.bank), Some(device));
        }
        assert!(BuiltinInstrument::lnf1([0.0; 20]).native_device().is_some());
        assert!(
            BuiltinInstrument::new("bank.sf2", "Rhodes")
                .native_device()
                .is_none()
        );
    }

    #[test]
    fn native_parameters_are_optional_in_saved_projects() {
        let piano = BuiltinInstrument::native(PNO1_BANK, "Concert Piano", vec![0.25, 0.75]);
        let encoded = serde_json::to_value(&piano).unwrap();
        assert_eq!(encoded["native_params"].as_array().unwrap().len(), 2);
        assert_eq!(
            serde_json::from_value::<BuiltinInstrument>(encoded).unwrap(),
            piano
        );
        let old: BuiltinInstrument =
            serde_json::from_str(r#"{"bank":"rusty-pno-1","preset":"mda Piano"}"#).unwrap();
        assert!(old.native_params.is_none() && old.native_device().is_some());
        let soundfont = serde_json::to_value(BuiltinInstrument::new("a.sf2", "Rhodes")).unwrap();
        assert!(soundfont.get("native_params").is_none());
    }

    #[test]
    fn drums_use_the_percussion_channel() {
        let kit = resolve_preset("Standard Kit").unwrap();
        assert!(kit.is_drum());
        assert_eq!(kit.channel, 9);
    }

    #[test]
    fn lnf1_parameters_round_trip_without_changing_soundfont_schema() {
        let values = core::array::from_fn(|index| index as f32 * 0.5);
        let lnf = BuiltinInstrument::lnf1(values);
        let encoded = serde_json::to_value(&lnf).unwrap();
        assert_eq!(encoded["bank"], "lnf-1");
        assert_eq!(encoded["lnf1_params"].as_array().unwrap().len(), 20);
        assert_eq!(
            serde_json::from_value::<BuiltinInstrument>(encoded).unwrap(),
            lnf
        );

        let soundfont =
            serde_json::to_value(BuiltinInstrument::new("bank.sf2", "Acoustic Piano")).unwrap();
        assert!(soundfont.get("lnf1_params").is_none());
    }
}
