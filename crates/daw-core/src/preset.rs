// SPDX-License-Identifier: GPL-3.0-or-later
//! Device presets (`.rustypreset`) for native effects, native instruments,
//! MIDI effects and isolated plug-ins.
//!
//! A preset is an ordinary JSON document with a version, the stable device
//! kind, the author-facing name and either the device's stable parameter
//! table or, for a plug-in, its opaque worker state and a normalized
//! parameter snapshot. Native parameter indices are the same durable indices
//! used by automation ([`crate::params`]); plug-in parameter ids are the
//! ids the worker reports. Saving is atomic (temporary file then rename) and
//! every read is validated before it can touch an active device, so a broken
//! preset file cannot silently change a device.
//!
//! Factory presets are compiled in and immutable. User presets live under
//! `$XDG_DATA_HOME/rusty/presets/<family>/` (default
//! `~/.local/share/rusty/presets/`). Favourites are a small JSON index next
//! to the preset folders; they never modify a preset file.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::device_rack::{DeviceRack, RackDevice, RackInstrument, RackKind};
use crate::instruments::BuiltinInstrument;
use crate::model::{BuiltinEffect, BuiltinEffectKind, ClapLiveInsert, MidiEffect, MidiEffectKind};
use crate::params::{effect_param_info, midi_effect_param_info};
use crate::plugin_state::{FORMAT_CLAP, FORMAT_LV2, FORMAT_VST3, PluginStateBlob};

/// Version of the `.rustypreset` document shape.
pub const PRESET_FORMAT_VERSION: u16 = 1;
/// File suffix for a user preset.
pub const PRESET_EXTENSION: &str = "rustypreset";
/// Environment override for the preset root (tests and portable runs).
pub const PRESET_DIR_ENV: &str = "RUSTY_PRESET_DIR";
/// Upper bound for one preset document read from disk.
pub const MAX_PRESET_BYTES: usize = 1_048_576;

/// Which persisted payload a preset carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetFamily {
    NativeEffect(BuiltinEffectKind),
    NativeInstrument,
    MidiEffect(MidiEffectKind),
    Plugin,
    Rack(RackKind),
}

/// One stable device parameter. Native devices store engine units (the same
/// values their knobs show); plug-in parameters store the normalized 0..=1
/// value the worker reports.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresetParam {
    pub index: u32,
    pub value: f64,
}

/// Plug-in state carried by a preset. The byte payload is base64 so the
/// document stays ordinary JSON without an extra dependency.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetBlob {
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub plugin_uid: String,
    #[serde(default)]
    pub sample_rate: u32,
    #[serde(default)]
    pub data: String,
}

impl PresetBlob {
    pub fn from_state(state: &PluginStateBlob) -> Result<Self, String> {
        let bytes = state.decode(&state.format)?;
        Ok(Self {
            format: state.format.clone(),
            plugin_uid: state.plugin_uid.clone(),
            sample_rate: state.sample_rate,
            data: base64_encode(&bytes),
        })
    }

    /// Decode the payload for validation or apply. The capture path in
    /// `studio.rs` maps an empty worker reply to `None` rather than an empty
    /// state, so a zero-length document payload means "no state" too.
    pub fn to_state(&self) -> Result<Option<PluginStateBlob>, String> {
        let bytes = base64_decode(&self.data)?;
        if bytes.is_empty() {
            return Ok(None);
        }
        PluginStateBlob::from_bytes(
            self.format.clone(),
            self.plugin_uid.clone(),
            self.sample_rate,
            &bytes,
        )
        .map(Some)
    }
}

/// A saved device preset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DevicePreset {
    pub format_version: u16,
    /// `native_effect/<slug>`, `native_instrument/<bank>`,
    /// `midi_effect/<slug>` or `plugin/<format>[/<class-id>]`.
    pub device_kind: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub params: Vec<PresetParam>,
    /// Complete built-in instrument payload. Its uid is not part of the
    /// preset; applying keeps the target instrument's identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<BuiltinInstrument>,
    /// Opaque plug-in worker state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_blob: Option<PresetBlob>,
    /// Complete rack payload. IDs identify relationships inside the preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rack: Option<DeviceRack>,
    #[serde(default)]
    pub created: String,
}

impl DevicePreset {
    /// Parse the device family and, for native effects/MIDI effects, the
    /// concrete kind. Unknown kinds are rejected so a wrong-type file can
    /// never be applied to another device.
    pub fn family(&self) -> Option<PresetFamily> {
        let (prefix, rest) = self.device_kind.split_once('/')?;
        match prefix {
            "native_effect" => Some(PresetFamily::NativeEffect(effect_kind_from_slug(rest)?)),
            "midi_effect" => Some(PresetFamily::MidiEffect(midi_kind_from_slug(rest)?)),
            "native_instrument" if !rest.is_empty() => Some(PresetFamily::NativeInstrument),
            "rack" => match rest {
                "audio" => Some(PresetFamily::Rack(RackKind::Audio)),
                "instrument" => Some(PresetFamily::Rack(RackKind::Instrument)),
                _ => None,
            },
            "plugin" => {
                let format = rest.split('/').next()?;
                matches!(format, FORMAT_CLAP | FORMAT_VST3 | FORMAT_LV2)
                    .then_some(PresetFamily::Plugin)
            }
            _ => None,
        }
    }

    /// Validate the complete document without touching a device.
    pub fn validate(&self) -> Result<PresetFamily, String> {
        if self.format_version != PRESET_FORMAT_VERSION {
            return Err(format!("Unsupported preset format {}", self.format_version));
        }
        let name = self.name.trim();
        if name.is_empty() {
            return Err("A preset needs a name".into());
        }
        if name.chars().count() > 120 {
            return Err("Preset name is longer than 120 characters".into());
        }
        if self.author.chars().count() > 120 {
            return Err("Preset author is longer than 120 characters".into());
        }
        if self.tags.len() > 16 || self.tags.iter().any(|tag| tag.chars().count() > 32) {
            return Err("Preset tags are limited to 16 tags of 32 characters".into());
        }
        if self.params.len() > 512 {
            return Err("Preset has more than 512 parameters".into());
        }
        let mut seen = BTreeSet::new();
        for param in &self.params {
            if !param.value.is_finite() {
                return Err(format!("Parameter {} is not a finite number", param.index));
            }
            if !seen.insert(param.index) {
                return Err(format!("Parameter {} appears twice", param.index));
            }
        }
        let family = self
            .family()
            .ok_or_else(|| format!("Unknown device kind {}", self.device_kind))?;
        if self.rack.is_some() && !matches!(family, PresetFamily::Rack(_)) {
            return Err("Only a rack preset can carry a rack payload".into());
        }
        match family {
            PresetFamily::Rack(kind) => {
                let rack = self
                    .rack
                    .as_ref()
                    .ok_or("A rack preset needs a rack payload")?;
                if rack.kind != kind
                    || self.instrument.is_some()
                    || self.state_blob.is_some()
                    || !self.params.is_empty()
                {
                    return Err("Rack preset payload does not match its device kind".into());
                }
                rack.validate()?;
                validate_rack_payload(rack)?;
            }
            PresetFamily::NativeEffect(kind) => {
                if self.instrument.is_some() || self.state_blob.is_some() {
                    return Err(
                        "A native effect preset carries no instrument or plug-in state".into(),
                    );
                }
                for param in &self.params {
                    let index = u16::try_from(param.index)
                        .map_err(|_| format!("Parameter {} is out of range", param.index))?;
                    let info = effect_param_info(kind, index)
                        .ok_or_else(|| format!("{} has no parameter {index}", kind.label()))?;
                    if param.value < f64::from(info.min) || param.value > f64::from(info.max) {
                        return Err(format!(
                            "{} parameter {} is outside {}..={}",
                            kind.label(),
                            index,
                            info.min,
                            info.max
                        ));
                    }
                }
            }
            PresetFamily::MidiEffect(kind) => {
                if self.instrument.is_some() || self.state_blob.is_some() {
                    return Err(
                        "A MIDI effect preset carries no instrument or plug-in state".into(),
                    );
                }
                for param in &self.params {
                    let index = u16::try_from(param.index)
                        .map_err(|_| format!("Parameter {} is out of range", param.index))?;
                    let info = midi_effect_param_info(kind, index)
                        .ok_or_else(|| format!("{:?} has no parameter {index}", kind))?;
                    if param.value < f64::from(info.min) || param.value > f64::from(info.max) {
                        return Err(format!(
                            "{:?} parameter {} is outside {}..={}",
                            kind, index, info.min, info.max
                        ));
                    }
                }
            }
            PresetFamily::NativeInstrument => {
                let bank = self
                    .device_kind
                    .strip_prefix("native_instrument/")
                    .unwrap_or_default();
                let instrument = self
                    .instrument
                    .as_ref()
                    .ok_or("A native instrument preset needs its instrument payload")?;
                if instrument.bank != bank {
                    return Err(format!(
                        "Preset is for {bank}, payload is for {}",
                        instrument.bank
                    ));
                }
                if self.state_blob.is_some() {
                    return Err("A native instrument preset carries no plug-in state".into());
                }
                if !self.params.is_empty() {
                    return Err(
                        "A native instrument preset stores its values in the instrument payload"
                            .into(),
                    );
                }
                validate_instrument(instrument)?;
            }
            PresetFamily::Plugin => {
                if self.instrument.is_some() {
                    return Err("A plug-in preset carries no native instrument payload".into());
                }
                for param in &self.params {
                    if !(0.0..=1.0).contains(&param.value) {
                        return Err(format!(
                            "Plug-in parameter {} is outside 0..=1",
                            param.index
                        ));
                    }
                }
                if let Some(blob) = &self.state_blob {
                    blob.to_state()?;
                }
            }
        }
        Ok(family)
    }
}

fn validate_rack_payload(rack: &DeviceRack) -> Result<(), String> {
    fn validate_plugin(insert: &ClapLiveInsert) -> Result<(), String> {
        if let Some(state) = &insert.state {
            state.decode(plugin_format_for_bundle(&insert.bundle))?;
            if !insert.class_id.is_empty()
                && !state.plugin_uid.is_empty()
                && insert.class_id != state.plugin_uid
            {
                return Err("Rack plug-in state belongs to another class".into());
            }
        }
        Ok(())
    }

    for chain in &rack.chains {
        match &chain.instrument {
            Some(RackInstrument::Native(device)) => validate_instrument(device)?,
            Some(RackInstrument::Plugin(device)) => validate_plugin(device)?,
            Some(RackInstrument::Rack(rack)) => validate_rack_payload(rack)?,
            Some(RackInstrument::Sine) | None => {}
        }
        for device in &chain.devices {
            match device {
                RackDevice::Builtin(device) => {
                    let values = device.param_values();
                    for info in crate::params::effect_param_infos(device.kind) {
                        if !(info.min..=info.max).contains(&values[usize::from(info.index)]) {
                            return Err(
                                "Rack effect parameter is outside its supported range".into()
                            );
                        }
                    }
                }
                RackDevice::Plugin(device) => validate_plugin(device)?,
                RackDevice::Rack(rack) => validate_rack_payload(rack)?,
            }
        }
    }
    Ok(())
}

fn validate_instrument(instrument: &BuiltinInstrument) -> Result<(), String> {
    if instrument.bank.trim().is_empty() {
        return Err("Instrument bank is empty".into());
    }
    let finite = |values: &[f32]| values.iter().all(|value| value.is_finite());
    if let Some(values) = &instrument.native_params
        && !finite(values)
    {
        return Err("Instrument has a non-finite parameter".into());
    }
    if let Some(values) = &instrument.lnf1_params
        && !finite(values)
    {
        return Err("LNF-1 has a non-finite parameter".into());
    }
    if let Some(sampler) = &instrument.sampler {
        let values = [
            sampler.tune_st,
            sampler.fine_ct,
            sampler.start,
            sampler.end,
            sampler.loop_start,
            sampler.loop_end,
            sampler.attack_s,
            sampler.decay_s,
            sampler.sustain,
            sampler.release_s,
            sampler.cutoff_hz,
            sampler.resonance,
            sampler.velocity_sens,
            sampler.glide_s,
            sampler.gain,
        ];
        if !finite(&values) {
            return Err("Sampler has a non-finite parameter".into());
        }
    }
    if let Some(rack) = &instrument.drum_rack {
        for pad in &rack.pads {
            if ![
                pad.gain,
                pad.pan,
                pad.tune_st,
                pad.decay_s,
                pad.swing_percent,
            ]
            .iter()
            .all(|value| value.is_finite())
            {
                return Err("Drum rack has a non-finite pad parameter".into());
            }
        }
    }
    if let Some(multi) = &instrument.multisampler
        && ![
            multi.gain,
            multi.tune_st,
            multi.release_scale,
            multi.velocity_sens,
        ]
        .iter()
        .all(|value| value.is_finite())
    {
        return Err("Multi-sampler has a non-finite parameter".into());
    }
    Ok(())
}

pub fn effect_kind_slug(kind: BuiltinEffectKind) -> &'static str {
    match kind {
        BuiltinEffectKind::Eq3 => "eq3",
        BuiltinEffectKind::Eq8 => "eq8",
        BuiltinEffectKind::VocalReverb => "vocal_reverb",
        BuiltinEffectKind::GuitarReverb => "guitar_reverb",
        BuiltinEffectKind::Compressor => "compressor",
        BuiltinEffectKind::Delay => "delay",
        BuiltinEffectKind::Filter => "filter",
        BuiltinEffectKind::Saturator => "saturator",
        BuiltinEffectKind::Limiter => "limiter",
        BuiltinEffectKind::Bitcrusher => "bitcrusher",
        BuiltinEffectKind::Chorus => "chorus",
        BuiltinEffectKind::Flanger => "flanger",
        BuiltinEffectKind::Phaser => "phaser",
        BuiltinEffectKind::AutoPan => "auto_pan",
        BuiltinEffectKind::Utility => "utility",
        BuiltinEffectKind::Convolution => "convolution",
        BuiltinEffectKind::PlateHall => "plate_hall",
        BuiltinEffectKind::Spectrum => "spectrum",
        BuiltinEffectKind::Tuner => "tuner",
        BuiltinEffectKind::Gate => "gate",
        BuiltinEffectKind::Transient => "transient",
        BuiltinEffectKind::Glue => "glue",
        BuiltinEffectKind::Multiband => "multiband",
        BuiltinEffectKind::DeEss => "de-ess",
    }
}

pub fn effect_kind_from_slug(slug: &str) -> Option<BuiltinEffectKind> {
    Some(match slug {
        "eq3" => BuiltinEffectKind::Eq3,
        "eq8" => BuiltinEffectKind::Eq8,
        "vocal_reverb" => BuiltinEffectKind::VocalReverb,
        "guitar_reverb" => BuiltinEffectKind::GuitarReverb,
        "compressor" => BuiltinEffectKind::Compressor,
        "delay" => BuiltinEffectKind::Delay,
        "filter" => BuiltinEffectKind::Filter,
        "saturator" => BuiltinEffectKind::Saturator,
        "limiter" => BuiltinEffectKind::Limiter,
        "bitcrusher" => BuiltinEffectKind::Bitcrusher,
        "chorus" => BuiltinEffectKind::Chorus,
        "flanger" => BuiltinEffectKind::Flanger,
        "phaser" => BuiltinEffectKind::Phaser,
        "auto_pan" => BuiltinEffectKind::AutoPan,
        "utility" => BuiltinEffectKind::Utility,
        "convolution" => BuiltinEffectKind::Convolution,
        "plate_hall" => BuiltinEffectKind::PlateHall,
        "spectrum" => BuiltinEffectKind::Spectrum,
        "tuner" => BuiltinEffectKind::Tuner,
        "gate" => BuiltinEffectKind::Gate,
        "transient" => BuiltinEffectKind::Transient,
        "glue" => BuiltinEffectKind::Glue,
        "multiband" => BuiltinEffectKind::Multiband,
        "de-ess" => BuiltinEffectKind::DeEss,
        _ => return None,
    })
}

pub fn midi_kind_slug(kind: MidiEffectKind) -> &'static str {
    match kind {
        MidiEffectKind::Arp => "arp",
        MidiEffectKind::Chord => "chord",
        MidiEffectKind::Scale => "scale",
        MidiEffectKind::NoteLength => "note_length",
        MidiEffectKind::Random => "random",
        MidiEffectKind::Velocity => "velocity",
        MidiEffectKind::Pitch => "pitch",
    }
}

pub fn midi_kind_from_slug(slug: &str) -> Option<MidiEffectKind> {
    MidiEffectKind::ALL
        .into_iter()
        .find(|kind| midi_kind_slug(*kind) == slug)
}

pub fn effect_device_kind(kind: BuiltinEffectKind) -> String {
    format!("native_effect/{}", effect_kind_slug(kind))
}

pub fn midi_device_kind(kind: MidiEffectKind) -> String {
    format!("midi_effect/{}", midi_kind_slug(kind))
}

pub fn instrument_device_kind(instrument: &BuiltinInstrument) -> String {
    format!("native_instrument/{}", instrument.bank)
}

pub fn plugin_format_for_bundle(bundle: &Path) -> &'static str {
    match bundle.extension().and_then(|ext| ext.to_str()) {
        Some("vst3") => FORMAT_VST3,
        Some("lv2") => FORMAT_LV2,
        _ => FORMAT_CLAP,
    }
}

pub fn plugin_device_kind(insert: &ClapLiveInsert) -> String {
    let format = plugin_format_for_bundle(&insert.bundle);
    if insert.class_id.is_empty() {
        format!("plugin/{format}")
    } else {
        format!("plugin/{format}/{}", insert.class_id)
    }
}

/// Capture a native effect's complete exposed parameter table.
pub fn effect_preset(effect: &BuiltinEffect, name: impl Into<String>) -> DevicePreset {
    let values = effect.param_values();
    let mut params = Vec::new();
    for &(index, ..) in crate::params::effect_params(effect.kind) {
        params.push(PresetParam {
            index: u32::from(index),
            value: f64::from(values[usize::from(index)]),
        });
    }
    DevicePreset {
        format_version: PRESET_FORMAT_VERSION,
        device_kind: effect_device_kind(effect.kind),
        name: name.into(),
        author: String::new(),
        tags: Vec::new(),
        params,
        instrument: None,
        state_blob: None,
        rack: None,
        created: utc_now(),
    }
}

/// Apply a validated native effect preset. The effect's uid, kind and
/// bypass stay as they are; every supplied parameter uses the same setter
/// as a knob or MIDI Learn, so the live parameter bank sees ordinary edits.
pub fn apply_effect_preset(
    effect: &mut BuiltinEffect,
    preset: &DevicePreset,
) -> Result<(), String> {
    let family = preset.validate()?;
    let PresetFamily::NativeEffect(kind) = family else {
        return Err("This preset is not for a native effect".into());
    };
    if kind != effect.kind {
        return Err(format!(
            "This preset is for {}; the device is {}",
            kind.label(),
            effect.kind.label()
        ));
    }
    for param in &preset.params {
        let index = u16::try_from(param.index)
            .map_err(|_| format!("Parameter {} is out of range", param.index))?;
        if !effect.set_param_value(index, param.value as f32) {
            return Err(format!("{} has no parameter {index}", kind.label()));
        }
    }
    Ok(())
}

/// Capture a MIDI effect's complete exposed parameter table.
pub fn midi_effect_preset(effect: &MidiEffect, name: impl Into<String>) -> DevicePreset {
    let values = effect.param_values();
    let mut params = Vec::new();
    for &(index, ..) in crate::params::midi_effect_params(effect.kind) {
        params.push(PresetParam {
            index: u32::from(index),
            value: f64::from(values[usize::from(index)]),
        });
    }
    DevicePreset {
        format_version: PRESET_FORMAT_VERSION,
        device_kind: midi_device_kind(effect.kind),
        name: name.into(),
        author: String::new(),
        tags: Vec::new(),
        params,
        instrument: None,
        state_blob: None,
        rack: None,
        created: utc_now(),
    }
}

/// Apply a validated MIDI effect preset. Values not present keep the
/// device's current setting; the uid, kind and bypass are untouched.
pub fn apply_midi_effect_preset(
    effect: &mut MidiEffect,
    preset: &DevicePreset,
) -> Result<(), String> {
    let family = preset.validate()?;
    let PresetFamily::MidiEffect(kind) = family else {
        return Err("This preset is not for a MIDI effect".into());
    };
    if kind != effect.kind {
        return Err("This preset is for a different MIDI effect".into());
    }
    let mut values = effect.param_values();
    for param in &preset.params {
        let index = u16::try_from(param.index)
            .map_err(|_| format!("Parameter {} is out of range", param.index))?;
        let info = midi_effect_param_info(kind, index)
            .ok_or_else(|| format!("{:?} has no parameter {index}", kind))?;
        values[usize::from(index)] = if param.value.is_finite() {
            (param.value as f32).clamp(info.min, info.max)
        } else {
            info.default
        };
    }
    effect.params = values;
    Ok(())
}

/// Capture the complete built-in instrument payload (bank, factory preset
/// name, native values, sampler, drum rack or multi-sampler).
pub fn instrument_preset(instrument: &BuiltinInstrument, name: impl Into<String>) -> DevicePreset {
    let mut payload = instrument.clone();
    payload.uid = 0;
    DevicePreset {
        format_version: PRESET_FORMAT_VERSION,
        device_kind: instrument_device_kind(instrument),
        name: name.into(),
        author: String::new(),
        tags: Vec::new(),
        params: Vec::new(),
        instrument: Some(payload),
        state_blob: None,
        rack: None,
        created: utc_now(),
    }
}

/// Apply a validated instrument preset, keeping the target instrument's
/// stable identity. Media paths in the payload are validated only as data;
/// the caller reloads samples through its normal device path.
pub fn apply_instrument_preset(
    instrument: &mut BuiltinInstrument,
    preset: &DevicePreset,
) -> Result<(), String> {
    let family = preset.validate()?;
    if family != PresetFamily::NativeInstrument {
        return Err("This preset is not for a native instrument".into());
    }
    let payload = preset
        .instrument
        .as_ref()
        .ok_or("The preset has no instrument payload")?;
    if payload.bank != instrument.bank {
        return Err(format!(
            "This preset is for {}; the device is {}",
            payload.bank, instrument.bank
        ));
    }
    let uid = instrument.uid;
    *instrument = payload.clone();
    instrument.uid = uid;
    Ok(())
}

/// Capture a plug-in insert's saved state plus the parameter snapshot the
/// running worker reported. `params` are `(id, normalized value)` pairs.
pub fn plugin_preset(
    insert: &ClapLiveInsert,
    params: &[(u32, f64)],
    name: impl Into<String>,
) -> DevicePreset {
    let state_blob = insert
        .state
        .as_ref()
        .and_then(|state| PresetBlob::from_state(state).ok());
    DevicePreset {
        format_version: PRESET_FORMAT_VERSION,
        device_kind: plugin_device_kind(insert),
        name: name.into(),
        author: String::new(),
        tags: Vec::new(),
        params: params
            .iter()
            .map(|&(index, value)| PresetParam { index, value })
            .collect(),
        instrument: None,
        state_blob,
        rack: None,
        created: utc_now(),
    }
}

/// Apply a validated plug-in preset. The insert's identity and bypass stay;
/// its persisted state becomes the preset's state and the returned
/// normalized parameters are sent to the running worker by the caller.
pub fn apply_plugin_preset(
    insert: &mut ClapLiveInsert,
    preset: &DevicePreset,
) -> Result<Vec<(u32, f64)>, String> {
    let family = preset.validate()?;
    if family != PresetFamily::Plugin {
        return Err("This preset is not for a plug-in".into());
    }
    let Some((_, rest)) = preset.device_kind.split_once('/') else {
        return Err("Plug-in preset has no format".into());
    };
    let mut parts = rest.splitn(2, '/');
    let format = parts.next().unwrap_or_default();
    let class_id = parts.next().unwrap_or_default();
    if format != plugin_format_for_bundle(&insert.bundle) {
        return Err("This preset is for a different plug-in format".into());
    }
    if !class_id.is_empty() && class_id != insert.class_id {
        return Err("This preset is for a different plug-in".into());
    }
    let state = match &preset.state_blob {
        Some(blob) => blob.to_state()?,
        None => None,
    };
    if let Some(state) = state {
        let same_class = if state.format == FORMAT_VST3 {
            state.plugin_uid.eq_ignore_ascii_case(&insert.class_id)
        } else {
            state.plugin_uid == insert.class_id
        };
        if !state.plugin_uid.is_empty() && !same_class {
            return Err("Saved state belongs to a different plug-in".into());
        }
        insert.state = Some(state);
    } else {
        // A zero-length payload is the document form of "this plug-in has no
        // opaque state"; never hand an empty blob back to the worker.
        insert.state = None;
    }
    Ok(preset
        .params
        .iter()
        .map(|param| (param.index, param.value))
        .collect())
}

/// A factory preset: an immutable, compiled-in parameter set.
#[derive(Clone, Copy, Debug)]
pub struct FactoryPreset {
    pub name: &'static str,
    pub params: &'static [(u16, f32)],
}

/// Factory presets for every native effect, 4-8 original names each.
pub fn factory_effect_presets(kind: BuiltinEffectKind) -> &'static [FactoryPreset] {
    match kind {
        BuiltinEffectKind::Eq3 => &[
            FactoryPreset {
                name: "Flat",
                params: &[(0, 0.0), (1, 0.0), (2, 0.0)],
            },
            FactoryPreset {
                name: "Smile",
                params: &[(0, 3.0), (1, -2.0), (2, 3.0)],
            },
            FactoryPreset {
                name: "Warm Body",
                params: &[(0, 2.0), (1, 0.0), (2, -2.0)],
            },
            FactoryPreset {
                name: "Telephone",
                params: &[(0, -12.0), (1, 9.0), (2, -12.0)],
            },
            FactoryPreset {
                name: "Air Lift",
                params: &[(0, 0.0), (1, 0.0), (2, 4.0)],
            },
        ],
        BuiltinEffectKind::Eq8 => &[
            FactoryPreset {
                name: "Flat",
                params: &[
                    (0, 0.0),
                    (1, 0.0),
                    (2, 0.0),
                    (3, 0.0),
                    (4, 0.0),
                    (5, 0.0),
                    (6, 0.0),
                    (7, 0.0),
                ],
            },
            FactoryPreset {
                name: "Weight",
                params: &[
                    (0, 3.0),
                    (1, 2.0),
                    (2, 1.0),
                    (3, 0.0),
                    (4, 0.0),
                    (5, 0.0),
                    (6, 0.0),
                    (7, 0.0),
                ],
            },
            FactoryPreset {
                name: "Presence",
                params: &[
                    (0, 0.0),
                    (1, 0.0),
                    (2, 0.0),
                    (3, 0.0),
                    (4, 0.0),
                    (5, 2.0),
                    (6, 3.0),
                    (7, 2.0),
                ],
            },
            FactoryPreset {
                name: "De-mud",
                params: &[
                    (0, 0.0),
                    (1, 0.0),
                    (2, -4.0),
                    (3, -2.0),
                    (4, 0.0),
                    (5, 0.0),
                    (6, 0.0),
                    (7, 0.0),
                ],
            },
            FactoryPreset {
                name: "Smiley",
                params: &[
                    (0, 3.0),
                    (1, 2.0),
                    (2, -1.0),
                    (3, -3.0),
                    (4, -1.0),
                    (5, 1.0),
                    (6, 2.0),
                    (7, 3.0),
                ],
            },
            FactoryPreset {
                name: "Radio",
                params: &[
                    (0, -12.0),
                    (1, -8.0),
                    (2, -3.0),
                    (3, 2.0),
                    (4, 6.0),
                    (5, 9.0),
                    (6, 9.0),
                    (7, 6.0),
                ],
            },
        ],
        BuiltinEffectKind::VocalReverb => &[
            FactoryPreset {
                name: "Plate",
                params: &[(8, 0.22), (9, 1.8), (10, 0.5)],
            },
            FactoryPreset {
                name: "Big Hall",
                params: &[(8, 0.35), (9, 4.5), (10, 0.35)],
            },
            FactoryPreset {
                name: "Tight Room",
                params: &[(8, 0.15), (9, 0.8), (10, 0.6)],
            },
            FactoryPreset {
                name: "Air",
                params: &[(8, 0.42), (9, 6.0), (10, 0.2)],
            },
            FactoryPreset {
                name: "Slap Room",
                params: &[(8, 0.2), (9, 0.5), (10, 0.7)],
            },
        ],
        BuiltinEffectKind::GuitarReverb => &[
            FactoryPreset {
                name: "Spring",
                params: &[(8, 0.3), (9, 2.1), (10, 0.5)],
            },
            FactoryPreset {
                name: "Hall",
                params: &[(8, 0.35), (9, 3.8), (10, 0.35)],
            },
            FactoryPreset {
                name: "Ambient",
                params: &[(8, 0.5), (9, 6.5), (10, 0.25)],
            },
            FactoryPreset {
                name: "Room",
                params: &[(8, 0.22), (9, 1.2), (10, 0.6)],
            },
            FactoryPreset {
                name: "Damp Cave",
                params: &[(8, 0.3), (9, 4.0), (10, 0.1)],
            },
        ],
        BuiltinEffectKind::Compressor => &[
            FactoryPreset {
                name: "Vocal Level",
                params: &[(11, -18.0), (12, 3.0), (13, 8.0), (14, 120.0), (15, 3.0)],
            },
            FactoryPreset {
                name: "Drum Glue",
                params: &[(11, -12.0), (12, 4.0), (13, 20.0), (14, 80.0), (15, 3.0)],
            },
            FactoryPreset {
                name: "Bass Tamer",
                params: &[(11, -20.0), (12, 6.0), (13, 5.0), (14, 150.0), (15, 4.0)],
            },
            FactoryPreset {
                name: "Mix Bus",
                params: &[(11, -8.0), (12, 2.0), (13, 30.0), (14, 200.0), (15, 1.0)],
            },
            FactoryPreset {
                name: "Squash",
                params: &[(11, -6.0), (12, 12.0), (13, 0.5), (14, 40.0), (15, 3.0)],
            },
            FactoryPreset {
                name: "Key Pump",
                params: &[(11, -24.0), (12, 8.0), (13, 3.0), (14, 100.0), (15, 5.0)],
            },
        ],
        BuiltinEffectKind::Delay => &[
            FactoryPreset {
                name: "Dub Echo",
                params: &[
                    (19, 7.0),
                    (21, 0.6),
                    (22, 1.0),
                    (23, 150.0),
                    (24, 6000.0),
                    (8, 0.35),
                ],
            },
            FactoryPreset {
                name: "Ping Pong",
                params: &[
                    (19, 5.0),
                    (21, 0.45),
                    (22, 1.0),
                    (23, 300.0),
                    (24, 8000.0),
                    (8, 0.3),
                ],
            },
            FactoryPreset {
                name: "Slapback",
                params: &[
                    (19, 0.0),
                    (20, 120.0),
                    (21, 0.15),
                    (22, 0.0),
                    (23, 180.0),
                    (24, 9000.0),
                    (8, 0.25),
                ],
            },
            FactoryPreset {
                name: "Tape Trails",
                params: &[
                    (19, 6.0),
                    (21, 0.7),
                    (22, 0.0),
                    (23, 120.0),
                    (24, 3500.0),
                    (8, 0.3),
                ],
            },
            FactoryPreset {
                name: "Wide Quarter",
                params: &[
                    (19, 7.0),
                    (21, 0.4),
                    (22, 1.0),
                    (23, 200.0),
                    (24, 12000.0),
                    (8, 0.28),
                ],
            },
        ],
        BuiltinEffectKind::Filter => &[
            FactoryPreset {
                name: "Acid",
                params: &[
                    (25, 0.0),
                    (26, 1.0),
                    (27, 450.0),
                    (28, 0.75),
                    (29, 6.0),
                    (32, 0.0),
                ],
            },
            FactoryPreset {
                name: "Low Sweep",
                params: &[
                    (25, 0.0),
                    (26, 1.0),
                    (27, 2000.0),
                    (28, 0.2),
                    (29, 0.0),
                    (30, 3.0),
                    (32, 0.6),
                    (33, 0.0),
                ],
            },
            FactoryPreset {
                name: "High Pass",
                params: &[
                    (25, 1.0),
                    (26, 0.0),
                    (27, 300.0),
                    (28, 0.1),
                    (29, 0.0),
                    (32, 0.0),
                ],
            },
            FactoryPreset {
                name: "Notch",
                params: &[
                    (25, 3.0),
                    (26, 0.0),
                    (27, 1200.0),
                    (28, 0.3),
                    (29, 0.0),
                    (32, 0.0),
                ],
            },
            FactoryPreset {
                name: "Wobble",
                params: &[
                    (25, 0.0),
                    (26, 1.0),
                    (27, 800.0),
                    (28, 0.5),
                    (29, 2.0),
                    (30, 2.0),
                    (32, 0.8),
                    (33, 1.0),
                ],
            },
        ],
        BuiltinEffectKind::Saturator => &[
            FactoryPreset {
                name: "Warm Tape",
                params: &[(34, 6.0), (35, 2.0), (36, 1.0), (37, -1.0), (8, 1.0)],
            },
            FactoryPreset {
                name: "Soft Clip",
                params: &[(34, 12.0), (35, 0.0), (36, 0.0), (37, -3.0), (8, 1.0)],
            },
            FactoryPreset {
                name: "Hard Drive",
                params: &[(34, 24.0), (35, 1.0), (36, 2.0), (37, -6.0), (8, 1.0)],
            },
            FactoryPreset {
                name: "Subtle Glue",
                params: &[(34, 3.0), (35, 2.0), (36, 0.0), (37, 0.0), (8, 0.6)],
            },
            FactoryPreset {
                name: "Crush Bus",
                params: &[(34, 18.0), (35, 0.0), (36, -2.0), (37, -4.0), (8, 1.0)],
            },
        ],
        BuiltinEffectKind::Limiter => &[
            FactoryPreset {
                name: "Master Safe",
                params: &[(39, 0.0), (38, -0.3), (14, 100.0)],
            },
            FactoryPreset {
                name: "Loud",
                params: &[(39, 6.0), (38, -0.1), (14, 50.0)],
            },
            FactoryPreset {
                name: "Gentle",
                params: &[(39, 3.0), (38, -1.0), (14, 200.0)],
            },
            FactoryPreset {
                name: "Brickwall",
                params: &[(39, 0.0), (38, 0.0), (14, 10.0)],
            },
            FactoryPreset {
                name: "Vinyl Safe",
                params: &[(39, 2.0), (38, -0.5), (14, 150.0)],
            },
        ],
        BuiltinEffectKind::Bitcrusher => &[
            FactoryPreset {
                name: "8-bit",
                params: &[(40, 8.0), (41, 1.0), (8, 1.0)],
            },
            FactoryPreset {
                name: "Lo-fi",
                params: &[(40, 6.0), (41, 4.0), (8, 0.8)],
            },
            FactoryPreset {
                name: "Telephone",
                params: &[(40, 5.0), (41, 8.0), (8, 0.6)],
            },
            FactoryPreset {
                name: "Crushed",
                params: &[(40, 3.0), (41, 12.0), (8, 0.9)],
            },
            FactoryPreset {
                name: "Subtle",
                params: &[(40, 12.0), (41, 2.0), (8, 0.4)],
            },
        ],
        BuiltinEffectKind::Chorus => &[
            FactoryPreset {
                name: "Lush",
                params: &[
                    (31, 0.5),
                    (30, 0.0),
                    (32, 0.5),
                    (42, 12.0),
                    (43, 0.8),
                    (44, 0.1),
                    (45, 3.0),
                    (46, 1.0),
                    (8, 0.45),
                ],
            },
            FactoryPreset {
                name: "Wide",
                params: &[
                    (31, 0.3),
                    (30, 0.0),
                    (32, 0.4),
                    (42, 8.0),
                    (43, 1.0),
                    (44, 0.0),
                    (45, 2.0),
                    (46, 0.0),
                    (8, 0.5),
                ],
            },
            FactoryPreset {
                name: "Slow Ensemble",
                params: &[
                    (31, 0.15),
                    (30, 0.0),
                    (32, 0.7),
                    (42, 20.0),
                    (43, 0.9),
                    (44, 0.15),
                    (45, 4.0),
                    (46, 1.0),
                    (8, 0.4),
                ],
            },
            FactoryPreset {
                name: "Tape Flutter",
                params: &[
                    (31, 0.8),
                    (30, 0.0),
                    (32, 0.25),
                    (42, 5.0),
                    (43, 0.5),
                    (44, 0.05),
                    (45, 2.0),
                    (46, 0.0),
                    (8, 0.3),
                ],
            },
            FactoryPreset {
                name: "Dimension",
                params: &[
                    (31, 0.4),
                    (30, 0.0),
                    (32, 0.6),
                    (42, 15.0),
                    (43, 0.9),
                    (44, 0.0),
                    (45, 3.0),
                    (46, 1.0),
                    (8, 0.5),
                ],
            },
        ],
        BuiltinEffectKind::Flanger => &[
            FactoryPreset {
                name: "Jet",
                params: &[
                    (31, 0.15),
                    (30, 0.0),
                    (32, 0.9),
                    (88, 6.0),
                    (89, 0.75),
                    (90, 0.0),
                    (8, 0.5),
                ],
            },
            FactoryPreset {
                name: "Subtle Sweep",
                params: &[
                    (31, 0.3),
                    (30, 0.0),
                    (32, 0.5),
                    (88, 3.0),
                    (89, 0.2),
                    (90, 0.0),
                    (8, 0.35),
                ],
            },
            FactoryPreset {
                name: "Through Zero",
                params: &[
                    (31, 0.2),
                    (30, 0.0),
                    (32, 0.8),
                    (88, 8.0),
                    (89, 0.4),
                    (90, 1.0),
                    (8, 0.5),
                ],
            },
            FactoryPreset {
                name: "Metallic",
                params: &[
                    (31, 0.5),
                    (30, 0.0),
                    (32, 0.3),
                    (88, 1.5),
                    (89, -0.85),
                    (90, 0.0),
                    (8, 0.5),
                ],
            },
            FactoryPreset {
                name: "Bar Sweep",
                params: &[
                    (31, 0.25),
                    (30, 5.0),
                    (32, 0.8),
                    (88, 5.0),
                    (89, 0.6),
                    (90, 0.0),
                    (8, 0.5),
                ],
            },
        ],
        BuiltinEffectKind::Phaser => &[
            FactoryPreset {
                name: "Classic 4",
                params: &[
                    (31, 0.5),
                    (30, 0.0),
                    (32, 0.6),
                    (92, 800.0),
                    (93, 0.3),
                    (91, 4.0),
                    (94, 90.0),
                    (8, 0.5),
                ],
            },
            FactoryPreset {
                name: "Deep 12",
                params: &[
                    (31, 0.2),
                    (30, 0.0),
                    (32, 0.8),
                    (92, 600.0),
                    (93, 0.6),
                    (91, 12.0),
                    (94, 90.0),
                    (8, 0.5),
                ],
            },
            FactoryPreset {
                name: "Slow Wide",
                params: &[
                    (31, 0.1),
                    (30, 0.0),
                    (32, 0.7),
                    (92, 1000.0),
                    (93, 0.2),
                    (91, 6.0),
                    (94, 180.0),
                    (8, 0.5),
                ],
            },
            FactoryPreset {
                name: "Resonant",
                params: &[
                    (31, 1.0),
                    (30, 0.0),
                    (32, 0.5),
                    (92, 1200.0),
                    (93, 0.85),
                    (91, 8.0),
                    (94, 45.0),
                    (8, 0.5),
                ],
            },
            FactoryPreset {
                name: "Quarter Pulse",
                params: &[
                    (31, 0.5),
                    (30, 3.0),
                    (32, 0.6),
                    (92, 900.0),
                    (93, 0.4),
                    (91, 4.0),
                    (94, 90.0),
                    (8, 0.5),
                ],
            },
        ],
        BuiltinEffectKind::AutoPan => &[
            FactoryPreset {
                name: "Gentle Pan",
                params: &[
                    (31, 1.0),
                    (30, 3.0),
                    (32, 0.5),
                    (95, 0.0),
                    (96, 0.0),
                    (97, 1.0),
                ],
            },
            FactoryPreset {
                name: "Wide Pan",
                params: &[
                    (31, 1.0),
                    (30, 5.0),
                    (32, 1.0),
                    (95, 0.0),
                    (96, 0.0),
                    (97, 1.0),
                ],
            },
            FactoryPreset {
                name: "Tremolo 8ths",
                params: &[
                    (31, 1.0),
                    (30, 2.0),
                    (32, 0.6),
                    (95, 0.0),
                    (96, 0.0),
                    (97, 0.0),
                ],
            },
            FactoryPreset {
                name: "Chop 16ths",
                params: &[
                    (31, 1.0),
                    (30, 1.0),
                    (32, 1.0),
                    (95, 2.0),
                    (96, 0.0),
                    (97, 0.0),
                ],
            },
            FactoryPreset {
                name: "Saw Swell",
                params: &[
                    (31, 1.0),
                    (30, 5.0),
                    (32, 0.8),
                    (95, 3.0),
                    (96, 0.0),
                    (97, 0.0),
                ],
            },
        ],
        BuiltinEffectKind::Convolution
        | BuiltinEffectKind::PlateHall
        | BuiltinEffectKind::Spectrum
        | BuiltinEffectKind::Tuner
        | BuiltinEffectKind::Gate
        | BuiltinEffectKind::Transient
        | BuiltinEffectKind::Glue
        | BuiltinEffectKind::Multiband
        | BuiltinEffectKind::DeEss => &[],
        BuiltinEffectKind::Utility => &[
            FactoryPreset {
                name: "Clean",
                params: &[(47, 0.0), (48, 0.0), (49, 1.0), (51, 0.0)],
            },
            FactoryPreset {
                name: "Bass Mono 120",
                params: &[(47, 0.0), (48, 0.0), (49, 1.0), (51, 120.0)],
            },
            FactoryPreset {
                name: "Bass Mono 250",
                params: &[(47, 0.0), (48, 0.0), (49, 1.0), (51, 250.0)],
            },
            FactoryPreset {
                name: "Wide",
                params: &[(47, 0.0), (48, 0.0), (49, 1.4), (51, 0.0)],
            },
            FactoryPreset {
                name: "Mono",
                params: &[(47, 0.0), (48, 0.0), (49, 1.0), (50, 1.0), (51, 0.0)],
            },
        ],
    }
}

/// Build a user-addressable preset from a factory entry.
pub fn factory_effect_preset(kind: BuiltinEffectKind, preset: &FactoryPreset) -> DevicePreset {
    DevicePreset {
        format_version: PRESET_FORMAT_VERSION,
        device_kind: effect_device_kind(kind),
        name: preset.name.to_string(),
        author: "Rusty".into(),
        tags: vec!["factory".into()],
        params: preset
            .params
            .iter()
            .map(|&(index, value)| PresetParam {
                index: u32::from(index),
                value: f64::from(value),
            })
            .collect(),
        instrument: None,
        state_blob: None,
        rack: None,
        created: String::new(),
    }
}

pub fn rack_preset(rack: &DeviceRack, name: impl Into<String>) -> DevicePreset {
    let kind = match rack.kind {
        RackKind::Audio => "rack/audio",
        RackKind::Instrument => "rack/instrument",
    };
    DevicePreset {
        format_version: PRESET_FORMAT_VERSION,
        device_kind: kind.into(),
        name: name.into(),
        author: String::new(),
        tags: Vec::new(),
        params: Vec::new(),
        instrument: None,
        state_blob: None,
        rack: Some(rack.for_preset()),
        created: utc_now(),
    }
}

pub fn factory_effect_preset_count() -> usize {
    [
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
        BuiltinEffectKind::Flanger,
        BuiltinEffectKind::Phaser,
        BuiltinEffectKind::AutoPan,
        BuiltinEffectKind::Utility,
    ]
    .into_iter()
    .map(|kind| factory_effect_presets(kind).len())
    .sum()
}

/// Favourite preset ids. Factory ids are
/// `factory:<device_kind>:<name>`; user ids are `user:<relative path>`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetFavourites {
    #[serde(default)]
    pub ids: BTreeSet<String>,
}

pub fn factory_preset_id(device_kind: &str, name: &str) -> String {
    format!("factory:{device_kind}:{name}")
}

/// A user preset read from disk.
#[derive(Clone, Debug, PartialEq)]
pub struct StoredPreset {
    pub path: PathBuf,
    pub preset: DevicePreset,
}

impl StoredPreset {
    pub fn id(&self, store: &PresetStore) -> String {
        store.id_for(&self.path)
    }
}

/// The user preset directory and its favourite index.
#[derive(Clone, Debug)]
pub struct PresetStore {
    root: PathBuf,
}

impl PresetStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The owner's preset root: `$RUSTY_PRESET_DIR`, else
    /// `$XDG_DATA_HOME/rusty/presets`, else `~/.local/share/rusty/presets`.
    pub fn user() -> Option<Self> {
        if let Some(dir) = std::env::var_os(PRESET_DIR_ENV).filter(|dir| !dir.is_empty()) {
            return Some(Self::new(dir));
        }
        if let Some(data) = std::env::var_os("XDG_DATA_HOME").filter(|dir| !dir.is_empty()) {
            return Some(Self::new(PathBuf::from(data).join("rusty/presets")));
        }
        std::env::var_os("HOME")
            .map(|home| Self::new(PathBuf::from(home).join(".local/share/rusty/presets")))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn dir_for(&self, device_kind: &str) -> PathBuf {
        let mut parts = device_kind.splitn(2, '/');
        let family = parts.next().unwrap_or("device");
        let rest = parts.next().unwrap_or_default();
        let mut dir = self.root.join(preset_dir_component(family));
        if !rest.is_empty() {
            dir.push(preset_dir_component(rest));
        }
        if dir == self.root {
            dir.push("device");
        }
        dir
    }

    pub fn id_for(&self, path: &Path) -> String {
        let relative = path.strip_prefix(&self.root).unwrap_or(path);
        format!("user:{}", relative.to_string_lossy())
    }

    /// Read every preset under the root. Broken files are reported and
    /// skipped; one bad document never hides the rest.
    pub fn list(&self) -> (Vec<StoredPreset>, Vec<String>) {
        let mut found = Vec::new();
        let mut errors = Vec::new();
        let mut pending = vec![(self.root.clone(), 0_usize)];
        let mut directories = 0_usize;
        while let Some((folder, depth)) = pending.pop() {
            directories += 1;
            if directories > 128 {
                break;
            }
            let Ok(entries) = fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries.flatten().take(1024) {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_symlink() {
                    continue;
                }
                let path = entry.path();
                if kind.is_dir() && depth < 3 {
                    pending.push((path, depth + 1));
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some(PRESET_EXTENSION) {
                    continue;
                }
                if path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with('.'))
                {
                    continue;
                }
                match self.load(&path) {
                    Ok(preset) => found.push(StoredPreset { path, preset }),
                    Err(error) => errors.push(format!("{}: {error}", path.display())),
                }
            }
        }
        found.sort_by(|a, b| {
            a.preset
                .device_kind
                .cmp(&b.preset.device_kind)
                .then_with(|| {
                    a.preset
                        .name
                        .to_lowercase()
                        .cmp(&b.preset.name.to_lowercase())
                })
        });
        errors.sort();
        (found, errors)
    }

    pub fn load(&self, path: &Path) -> Result<DevicePreset, String> {
        let bytes = read_bounded(path)?;
        let preset: DevicePreset = serde_json::from_slice(&bytes)
            .map_err(|error| format!("Invalid preset JSON: {error}"))?;
        preset.validate()?;
        Ok(preset)
    }

    /// Where a preset with this kind and name would be written.
    pub fn path_for(&self, preset: &DevicePreset) -> PathBuf {
        self.dir_for(&preset.device_kind).join(format!(
            "{}.{PRESET_EXTENSION}",
            preset_file_stem(&preset.name)
        ))
    }

    /// Save atomically. Writing to a temporary file in the same directory
    /// and renaming means a crash cannot leave a half-written preset.
    pub fn save(&self, preset: &DevicePreset) -> Result<PathBuf, String> {
        let path = self.path_for(preset);
        self.save_to(&path, preset)?;
        Ok(path)
    }

    /// Save to one known path inside this store. Used by SAVE, which writes
    /// back to the file the card loaded even if its display name changed.
    pub fn save_to(&self, path: &Path, preset: &DevicePreset) -> Result<(), String> {
        preset.validate()?;
        if !path.starts_with(&self.root) {
            return Err("Only user presets can be overwritten".into());
        }
        let dir = path.parent().unwrap_or(&self.root);
        fs::create_dir_all(dir).map_err(|error| error.to_string())?;
        let bytes = serde_json::to_vec_pretty(preset).map_err(|error| error.to_string())?;
        if bytes.len() > MAX_PRESET_BYTES {
            return Err(format!("Preset exceeds the {MAX_PRESET_BYTES}-byte limit"));
        }
        let temporary = path.with_extension(format!("{PRESET_EXTENSION}.tmp"));
        if let Err(error) = fs::write(&temporary, &bytes) {
            let _ = fs::remove_file(&temporary);
            return Err(error.to_string());
        }
        if let Err(error) = fs::rename(&temporary, path) {
            let _ = fs::remove_file(&temporary);
            return Err(error.to_string());
        }
        Ok(())
    }

    pub fn delete(&self, path: &Path) -> Result<(), String> {
        if !path.starts_with(&self.root) {
            return Err("Only user presets can be deleted".into());
        }
        fs::remove_file(path).map_err(|error| error.to_string())
    }

    pub fn favourites_path(&self) -> PathBuf {
        self.root.join("favourites.json")
    }

    pub fn favourites(&self) -> PresetFavourites {
        let path = self.favourites_path();
        // The index is as untrusted as any downloaded preset: reject an
        // oversized file from its metadata before allocating its contents.
        let Ok(metadata) = fs::metadata(&path) else {
            return PresetFavourites::default();
        };
        if metadata.len() > MAX_PRESET_BYTES as u64 {
            return PresetFavourites::default();
        }
        fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Add or remove one favourite id, writing the index atomically.
    pub fn set_favourite(&self, id: &str, favourite: bool) -> Result<(), String> {
        let mut favourites = self.favourites();
        let changed = if favourite {
            favourites.ids.insert(id.to_string())
        } else {
            favourites.ids.remove(id)
        };
        if !changed {
            return Ok(());
        }
        fs::create_dir_all(&self.root).map_err(|error| error.to_string())?;
        let bytes = serde_json::to_vec_pretty(&favourites).map_err(|error| error.to_string())?;
        let path = self.favourites_path();
        let temporary = path.with_extension("json.tmp");
        if let Err(error) = fs::write(&temporary, &bytes) {
            let _ = fs::remove_file(&temporary);
            return Err(error.to_string());
        }
        if let Err(error) = fs::rename(&temporary, &path) {
            let _ = fs::remove_file(&temporary);
            return Err(error.to_string());
        }
        Ok(())
    }
}

/// Read one preset document only after its metadata proves it fits the limit.
/// A file that grows between the check and the read is rejected afterwards
/// rather than parsed.
fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let length = fs::metadata(path).map_err(|error| error.to_string())?.len();
    if length > MAX_PRESET_BYTES as u64 {
        return Err(format!(
            "Preset is {length} bytes; the limit is {MAX_PRESET_BYTES}"
        ));
    }
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    if bytes.len() > MAX_PRESET_BYTES {
        return Err(format!(
            "Preset is {} bytes; the limit is {MAX_PRESET_BYTES}",
            bytes.len()
        ));
    }
    Ok(bytes)
}

/// Turn a device-kind part into one safe directory name.
fn preset_dir_component(part: &str) -> String {
    let mut name: String = part
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    while name.starts_with('.') {
        name.remove(0);
    }
    if name.is_empty() {
        name.push_str("device");
    }
    truncate_utf8(&name, 96)
}

/// Keep `text` within `max_bytes` without splitting a UTF-8 character.
fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

/// Turn a display name into a safe file stem. Empty or all-punctuation names
/// fall back to `preset`; the document keeps the original display name.
pub fn preset_file_stem(name: &str) -> String {
    let mut stem: String = name
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    while stem.starts_with('.') || stem.starts_with(' ') {
        stem.remove(0);
    }
    stem = stem.trim().to_string();
    if stem.is_empty() {
        stem.push_str("preset");
    }
    while stem.ends_with('.') {
        stem.pop();
    }
    truncate_utf8(&stem, 120)
}

/// Current UTC time as `YYYY-MM-DDTHH:MM:SSZ`. Implemented without a date
/// dependency so the preset format adds no crate.
pub fn utc_now() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    utc_from_unix(seconds)
}

fn utc_from_unix(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let in_day = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        in_day / 3_600,
        (in_day % 3_600) / 60,
        in_day % 60
    )
}

/// Howard Hinnant's `civil_from_days` (proleptic Gregorian, no allocation).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let triple = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(BASE64[((triple >> 18) & 0x3f) as usize] as char);
        out.push(BASE64[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(BASE64[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("Plug-in state is not valid base64".into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let mut values = [0_u32; 4];
        let mut padding = 0;
        for (slot, byte) in chunk.iter().enumerate() {
            values[slot] = match byte {
                b'A'..=b'Z' => u32::from(byte - b'A'),
                b'a'..=b'z' => u32::from(byte - b'a') + 26,
                b'0'..=b'9' => u32::from(byte - b'0') + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' if slot >= 2 => {
                    padding += 1;
                    0
                }
                _ => return Err("Plug-in state is not valid base64".into()),
            };
        }
        let triple = (values[0] << 18) | (values[1] << 12) | (values[2] << 6) | values[3];
        out.push((triple >> 16) as u8);
        if padding < 2 {
            out.push((triple >> 8) as u8);
        }
        if padding < 1 {
            out.push(triple as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BuiltinEffect, MidiEffect, Project};
    use crate::plugin_state::PluginStateBlob;
    use crate::time::Tempo;

    fn store(name: &str) -> PresetStore {
        let root =
            std::env::temp_dir().join(format!("rusty-preset-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        PresetStore::new(root)
    }

    #[test]
    fn base64_round_trips_every_padding_length() {
        for bytes in [
            b"".as_slice(),
            b"a".as_slice(),
            b"ab".as_slice(),
            b"abc".as_slice(),
            b"abcd".as_slice(),
        ] {
            let encoded = base64_encode(bytes);
            assert_eq!(base64_decode(&encoded).unwrap(), bytes);
        }
        assert!(base64_decode("***").is_err());
    }

    #[test]
    fn legacy_rack_preset_structural_mappings_load_and_round_trip() {
        use crate::device_rack::{
            DeviceRack, MacroMapping, MacroTarget, RackChain, RackDevice, RackKind,
        };
        for (kind, param) in [
            (BuiltinEffectKind::Gate, 60_u16),
            (BuiltinEffectKind::Flanger, 90_u16),
        ] {
            let mut rack = DeviceRack {
                uid: 20,
                kind: RackKind::Audio,
                selector: 0,
                chains: vec![RackChain::new(21)],
                macros: Default::default(),
            };
            let mut effect = BuiltinEffect::new(kind);
            effect.uid = 22;
            rack.chains[0]
                .devices
                .push(RackDevice::Builtin(Box::new(effect)));
            rack.macros[0].mappings.push(MacroMapping {
                target: MacroTarget::Native { uid: 22, param },
                min: 0.0,
                max: 1.0,
            });
            let preset = rack_preset(&rack, "legacy rack");
            assert_eq!(
                preset.validate().unwrap(),
                PresetFamily::Rack(RackKind::Audio)
            );
            let store = store(&format!("legacy-rack-{kind:?}-{param}"));
            let path = store.save(&preset).expect("legacy rack preset saves");
            let loaded = store.load(&path).expect("legacy rack preset loads");
            assert_eq!(loaded, preset);
            let mut project = Project::new("preset", Tempo::default());
            let mut track = crate::Track::new(1, "Audio", crate::TrackKind::Audio);
            track.device_chain = Some(crate::TrackDeviceChain {
                effects: vec![crate::TrackEffectRef::Rack(1)],
                ..Default::default()
            });
            project.tracks.push(track);
            let uid = project
                .insert_rack_preset(1, loaded.rack.as_ref().unwrap())
                .expect("legacy rack preset inserts");
            let mapping = project.tracks[0].racks[0].macros[0]
                .mappings
                .first()
                .expect("mapping preserved");
            assert!(matches!(mapping.target, MacroTarget::Native { param: p, .. } if p == param));
            assert!(mapping.target != MacroTarget::Native { uid: 22, param });
            let saved = crate::project_to_json(&project, false).expect("project resaves");
            crate::migrate::load_project_bytes(&saved).expect("resaved project loads");
            assert_ne!(uid, 0);
        }
    }

    #[test]
    fn effect_presets_round_trip_exactly_for_every_kind() {
        let kinds = [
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
            BuiltinEffectKind::Flanger,
            BuiltinEffectKind::Phaser,
            BuiltinEffectKind::AutoPan,
            BuiltinEffectKind::Utility,
        ];
        for kind in kinds {
            let mut effect = BuiltinEffect::new(kind);
            for (index, value) in effect.param_values().iter().enumerate() {
                let _ = value;
                if let Some(info) = effect_param_info(kind, index as u16) {
                    let _ =
                        effect.set_param_value(info.index, info.min + (info.max - info.min) * 0.37);
                }
            }
            let preset = effect_preset(&effect, "Round trip");
            preset.validate().unwrap();
            let mut target = BuiltinEffect::new(kind);
            apply_effect_preset(&mut target, &preset).unwrap();
            assert_eq!(
                target.param_values(),
                effect.param_values(),
                "{}",
                kind.label()
            );
            assert_eq!(target.kind, kind);
            assert_ne!(target.uid, 0);
        }
    }

    #[test]
    fn midi_effect_presets_round_trip_exactly() {
        for kind in MidiEffectKind::ALL {
            let mut effect = MidiEffect::new(kind);
            for index in 0..effect.param_values().len() {
                let info = midi_effect_param_info(kind, index as u16).unwrap();
                effect.params[index] = info.min + (info.max - info.min) * 0.61;
            }
            let preset = midi_effect_preset(&effect, "Round trip");
            let mut target = MidiEffect::new(kind);
            apply_midi_effect_preset(&mut target, &preset).unwrap();
            assert_eq!(target.param_values(), effect.param_values());
        }
    }

    #[test]
    fn instrument_presets_keep_the_target_identity() {
        let source = BuiltinInstrument::native(crate::SYN1_BANK, "Solid Backing", vec![0.4; 24]);
        let preset = instrument_preset(&source, "User backing");
        let mut target = BuiltinInstrument::native(crate::SYN1_BANK, "Other", vec![0.1; 24]);
        let uid = target.uid;
        apply_instrument_preset(&mut target, &preset).unwrap();
        assert_eq!(target.uid, uid);
        assert_eq!(target.native_params.as_deref(), Some([0.4; 24].as_slice()));
        assert_eq!(target.preset, "Solid Backing");
    }

    #[test]
    fn plugin_presets_carry_state_and_parameter_snapshot() {
        let insert = ClapLiveInsert {
            uid: 7,
            bundle: PathBuf::from("test.clap"),
            class_id: "org.rusty.test".into(),
            enabled: true,
            state: Some(
                PluginStateBlob::from_bytes(FORMAT_CLAP, "org.rusty.test", 48_000, b"hello")
                    .unwrap(),
            ),
            last_touched: None,
            sidechain: None,
        };
        let preset = plugin_preset(&insert, &[(3, 0.25), (9, 0.75)], "Snapshot");
        let mut target = insert.clone();
        target.state = None;
        let params = apply_plugin_preset(&mut target, &preset).unwrap();
        assert_eq!(params, [(3, 0.25), (9, 0.75)]);
        assert_eq!(
            target.state.as_ref().unwrap().decode(FORMAT_CLAP).unwrap(),
            b"hello"
        );
    }

    #[test]
    fn oversized_preset_and_favourites_are_rejected_from_metadata() {
        let store = store("oversized");
        let good = effect_preset(&BuiltinEffect::new(BuiltinEffectKind::Delay), "Good");
        store.save(&good).unwrap();
        // Sparse, so creating it costs nothing even if a reader ignores the
        // limit. The size check must happen before the payload is read.
        let oversized = store.root().join("oversized.rustypreset");
        let file = fs::File::create(&oversized).unwrap();
        file.set_len((MAX_PRESET_BYTES + 1) as u64).unwrap();
        drop(file);

        let (found, errors) = store.list();
        assert_eq!(found.len(), 1, "the good preset still lists");
        assert_eq!(found[0].preset.name, "Good");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("limit"), "{errors:?}");
        let error = store.load(&oversized).unwrap_err();
        assert!(error.contains("limit"), "{error}");

        let file = fs::File::create(store.favourites_path()).unwrap();
        file.set_len((MAX_PRESET_BYTES + 1) as u64).unwrap();
        drop(file);
        assert!(store.favourites().ids.is_empty());
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn empty_plugin_state_payload_maps_to_no_state() {
        let mut insert = ClapLiveInsert {
            uid: 21,
            bundle: PathBuf::from("test.clap"),
            class_id: "org.rusty.test".into(),
            enabled: true,
            state: Some(
                PluginStateBlob::from_bytes(FORMAT_CLAP, "org.rusty.test", 48_000, b"old").unwrap(),
            ),
            last_touched: None,
            sidechain: None,
        };
        let mut preset = plugin_preset(&insert, &[(2, 0.5)], "Empty state");
        preset.state_blob = Some(PresetBlob {
            format: FORMAT_CLAP.into(),
            plugin_uid: "org.rusty.test".into(),
            sample_rate: 48_000,
            data: String::new(),
        });
        preset.validate().unwrap();
        assert!(
            preset
                .state_blob
                .as_ref()
                .unwrap()
                .to_state()
                .unwrap()
                .is_none()
        );
        let params = apply_plugin_preset(&mut insert, &preset).unwrap();
        assert_eq!(params, [(2, 0.5)]);
        assert!(
            insert.state.is_none(),
            "an empty payload must not become an empty state"
        );
    }

    #[test]
    fn broken_and_wrong_type_files_are_rejected_without_touching_the_device() {
        let store = store("broken");
        let effect = BuiltinEffect::new(BuiltinEffectKind::Delay);
        let preset = effect_preset(&effect, "Good");
        let path = store.save(&preset).unwrap();
        assert!(store.load(&path).is_ok());
        fs::write(&path, b"{not json").unwrap();
        assert!(store.load(&path).is_err());
        let (found, errors) = store.list();
        assert!(found.is_empty());
        assert_eq!(errors.len(), 1);

        let mut target = BuiltinEffect::new(BuiltinEffectKind::Delay);
        let before = target.param_values();
        let midi = midi_effect_preset(&MidiEffect::new(MidiEffectKind::Arp), "Wrong type");
        assert!(apply_effect_preset(&mut target, &midi).is_err());
        assert_eq!(target.param_values(), before);
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn factory_effect_presets_are_valid_and_in_range() {
        let kinds = [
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
            BuiltinEffectKind::Flanger,
            BuiltinEffectKind::Phaser,
            BuiltinEffectKind::AutoPan,
            BuiltinEffectKind::Utility,
        ];
        for kind in kinds {
            let presets = factory_effect_presets(kind);
            assert!((4..=8).contains(&presets.len()), "{}", kind.label());
            for preset in presets {
                let device = factory_effect_preset(kind, preset);
                device.validate().unwrap();
                let mut effect = BuiltinEffect::new(kind);
                apply_effect_preset(&mut effect, &device).unwrap();
            }
        }
        assert!(factory_effect_preset_count() >= 44);
    }

    #[test]
    fn favourites_index_round_trips_and_ignores_bad_json() {
        let store = store("favourites");
        store
            .set_favourite("factory:native_effect/eq3:Flat", true)
            .unwrap();
        store
            .set_favourite("user:native_effect/Dub echo.rustypreset", true)
            .unwrap();
        let favourites = store.favourites();
        assert!(favourites.ids.contains("factory:native_effect/eq3:Flat"));
        fs::write(store.favourites_path(), b"not json").unwrap();
        assert!(store.favourites().ids.is_empty());
        store
            .set_favourite("factory:native_effect/eq3:Flat", true)
            .unwrap();
        assert!(
            store
                .favourites()
                .ids
                .contains("factory:native_effect/eq3:Flat")
        );
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn unicode_and_very_long_names_save_without_panicking() {
        let store = store("unicode");
        let long = format!("ド{}", "長".repeat(119));
        let preset = effect_preset(&BuiltinEffect::new(BuiltinEffectKind::Eq3), long);
        let path = store.save(&preset).unwrap();
        assert!(path.exists());
        let loaded = store.load(&path).unwrap();
        assert_eq!(loaded.name.chars().count(), 120);
        assert!(loaded.name.starts_with('ド'));
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn lv2_uri_class_ids_stay_inside_one_preset_folder() {
        let store = store("lv2-uri");
        let insert = ClapLiveInsert {
            uid: 9,
            bundle: PathBuf::from("thing.lv2"),
            class_id: "http://example.com/plugin".into(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        };
        let preset = plugin_preset(&insert, &[], "Uri preset");
        let path = store.save(&preset).unwrap();
        assert_eq!(
            path.parent()
                .and_then(|parent| parent.strip_prefix(store.root()).ok())
                .map(|relative| relative.to_string_lossy().to_string()),
            Some("plugin/lv2_http___example.com_plugin".into())
        );
        let (found, errors) = store.list();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(found.len(), 1);
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn presets_with_the_same_name_on_different_kinds_do_not_collide() {
        let store = store("collision");
        let eq = effect_preset(&BuiltinEffect::new(BuiltinEffectKind::Eq3), "Shared name");
        let delay = effect_preset(&BuiltinEffect::new(BuiltinEffectKind::Delay), "Shared name");
        let eq_path = store.save(&eq).unwrap();
        let delay_path = store.save(&delay).unwrap();
        assert_ne!(eq_path, delay_path);
        assert!(eq_path.starts_with(store.root().join("native_effect").join("eq3")));
        let (found, errors) = store.list();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(found.len(), 2);
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn saved_documents_are_json_with_the_contract_fields() {
        let store = store("shape");
        let preset = effect_preset(&BuiltinEffect::new(BuiltinEffectKind::Eq3), "Dub echo");
        let path = store.save(&preset).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for key in [
            "format_version",
            "device_kind",
            "name",
            "author",
            "tags",
            "params",
            "created",
        ] {
            assert!(value.get(key).is_some(), "missing {key}");
        }
        assert_eq!(value["device_kind"], "native_effect/eq3");
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("Dub echo.rustypreset")
        );
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn project_ab_sides_round_trip_and_default_to_a() {
        let mut project = Project::new("Song", Tempo::default());
        let mut track = crate::Track::new(1, "Track", crate::TrackKind::Audio);
        let effect = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        let uid = effect.uid;
        track.effects.push(effect);
        project.tracks.push(track);
        assert_eq!(project.ab_side(1, uid), crate::model::AbSide::A);
        assert!(project.set_ab_side(1, uid, crate::model::AbSide::B));
        assert!(!project.set_ab_side(1, uid, crate::model::AbSide::B));
        let bytes = crate::project_to_json(&project, true).unwrap();
        let reopened = crate::load_project_bytes(&bytes).unwrap();
        assert_eq!(reopened.project.ab_side(1, uid), crate::model::AbSide::B);
        let mut target = reopened.project;
        target.tracks[0].effects.clear();
        target.prune_ab_sides();
        assert!(target.ab_sides.is_empty());
    }

    #[test]
    fn utc_format_is_readable() {
        assert_eq!(utc_from_unix(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_from_unix(1_700_000_000), "2023-11-14T22:13:20Z");
    }
}
