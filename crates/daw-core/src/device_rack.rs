// SPDX-License-Identifier: GPL-3.0-or-later
//! Saved device racks. Order is defined by the track's chain and each branch's devices.
use crate::instruments::BuiltinInstrument;
use crate::model::{
    BuiltinEffect, ClapLiveInsert, Project, Track, TrackEffectRef, TrackEffectSlot, TrackKind,
    fresh_effect_uid,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MAX_RACK_DEPTH: usize = 2;
pub const MAX_RACK_CHAINS: usize = 8;
pub const MAX_RACK_ENTRIES: usize = 64;
pub const MACRO_COUNT: usize = 8;
pub const MAX_MACRO_DESTINATIONS: usize = 8;
pub const SELECTOR_PARAM: u16 = MACRO_COUNT as u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RackKind {
    Audio,
    Instrument,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceRack {
    pub uid: u64,
    pub kind: RackKind,
    #[serde(default)]
    pub selector: u8,
    pub chains: Vec<RackChain>,
    pub macros: [RackMacro; MACRO_COUNT],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RackChain {
    pub uid: u64,
    pub name: String,
    #[serde(default = "unity")]
    pub volume: f32,
    #[serde(default)]
    pub pan: f32,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector_zone: Option<[u8; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_zone: Option<[u8; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity_zone: Option<[u8; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<RackInstrument>,
    #[serde(default)]
    pub devices: Vec<RackDevice>,
}

fn unity() -> f32 {
    1.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RackInstrument {
    Native(Box<BuiltinInstrument>),
    Plugin(Box<ClapLiveInsert>),
    Rack(Box<DeviceRack>),
    Sine,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RackDevice {
    Builtin(Box<BuiltinEffect>),
    Plugin(Box<ClapLiveInsert>),
    Rack(Box<DeviceRack>),
}

impl RackDevice {
    pub fn uid(&self) -> u64 {
        match self {
            Self::Builtin(device) => device.uid,
            Self::Plugin(device) => device.uid,
            Self::Rack(rack) => rack.uid,
        }
    }
}

/// A part of a rack that can be removed by itself. Its id is unique on its
/// track.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RackPart {
    /// A chain with everything in it.
    Chain(u64),
    /// The instrument of the chain with this id. The chain plays the sine
    /// again.
    Instrument(u64),
    /// An effect, a plug-in or a rack in a chain.
    Device(u64),
}

/// Why the only chain of a rack can't be removed.
pub const LAST_RACK_CHAIN: &str = "a rack keeps one chain. remove the rack with its x.";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RackMacro {
    pub value: f32,
    #[serde(default)]
    pub mappings: Vec<MacroMapping>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MacroMapping {
    pub target: MacroTarget,
    pub min: f32,
    pub max: f32,
}

impl MacroMapping {
    pub fn map(self, value: f32) -> f32 {
        if value <= 0.0 {
            self.min
        } else if value >= 1.0 {
            self.max
        } else {
            self.min + value * (self.max - self.min)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MacroTarget {
    Native { uid: u64, param: u16 },
    Plugin { uid: u64, param: u32 },
}

impl RackChain {
    pub fn new(uid: u64) -> Self {
        Self {
            uid,
            name: "Chain 1".into(),
            volume: 1.0,
            pan: 0.0,
            mute: false,
            solo: false,
            selector_zone: None,
            key_zone: None,
            velocity_zone: None,
            instrument: None,
            devices: Vec::new(),
        }
    }

    fn transparent(&self) -> bool {
        self.volume == 1.0
            && self.pan == 0.0
            && !self.mute
            && !self.solo
            && [self.selector_zone, self.key_zone, self.velocity_zone]
                .iter()
                .all(|zone| zone.is_none_or(|zone| zone == [0, 127]))
    }
}

impl DeviceRack {
    fn new(uid: u64, chain_uid: u64, kind: RackKind) -> Self {
        Self {
            uid,
            kind,
            selector: 0,
            chains: vec![RackChain::new(chain_uid)],
            macros: Default::default(),
        }
    }

    pub fn contains_device(&self, uid: u64) -> bool {
        self.uid == uid
            || self.chains.iter().any(|chain| {
                chain
                    .instrument
                    .as_ref()
                    .is_some_and(|instrument| match instrument {
                        RackInstrument::Native(device) => device.uid != 0 && device.uid == uid,
                        RackInstrument::Plugin(device) => device.uid == uid,
                        RackInstrument::Rack(rack) => rack.contains_device(uid),
                        RackInstrument::Sine => false,
                    })
                    || chain.devices.iter().any(|device| match device {
                        RackDevice::Builtin(device) => device.uid == uid,
                        RackDevice::Plugin(device) => device.uid == uid,
                        RackDevice::Rack(rack) => rack.contains_device(uid),
                    })
            })
    }

    fn visit_native_ids(&self, visit: &mut impl FnMut(u64)) {
        visit(self.uid);
        for chain in &self.chains {
            match &chain.instrument {
                Some(RackInstrument::Native(device)) if device.uid != 0 => visit(device.uid),
                Some(RackInstrument::Rack(rack)) => rack.visit_native_ids(visit),
                _ => {}
            }
            for device in &chain.devices {
                match device {
                    RackDevice::Builtin(device) => visit(device.uid),
                    RackDevice::Rack(rack) => rack.visit_native_ids(visit),
                    RackDevice::Plugin(_) => {}
                }
            }
        }
    }

    /// Whether `part` is one of this rack's own chains, or sits in one. A
    /// chain that plays the sine has no instrument to remove.
    pub fn holds_part(&self, part: RackPart) -> bool {
        self.chains.iter().any(|chain| match part {
            RackPart::Chain(uid) => chain.uid == uid,
            RackPart::Instrument(uid) => {
                chain.uid == uid
                    && chain
                        .instrument
                        .as_ref()
                        .is_some_and(|instrument| *instrument != RackInstrument::Sine)
            }
            RackPart::Device(uid) => chain.devices.iter().any(|device| device.uid() == uid),
        })
    }

    pub fn nested_racks(&self) -> impl Iterator<Item = &DeviceRack> {
        self.chains.iter().flat_map(|chain| {
            let instrument = match &chain.instrument {
                Some(RackInstrument::Rack(rack)) => Some(rack.as_ref()),
                _ => None,
            };
            instrument
                .into_iter()
                .chain(chain.devices.iter().filter_map(|device| match device {
                    RackDevice::Rack(rack) => Some(rack.as_ref()),
                    _ => None,
                }))
        })
    }

    pub fn visit_native_instruments(&self, visit: &mut impl FnMut(&BuiltinInstrument)) {
        for chain in &self.chains {
            if let Some(RackInstrument::Native(device)) = &chain.instrument {
                visit(device);
            }
        }
        for rack in self.nested_racks() {
            rack.visit_native_instruments(visit);
        }
    }

    pub fn try_visit_native_instruments_mut<E>(
        &mut self,
        visit: &mut impl FnMut(&mut BuiltinInstrument) -> Result<(), E>,
    ) -> Result<(), E> {
        for chain in &mut self.chains {
            match &mut chain.instrument {
                Some(RackInstrument::Native(device)) => visit(device)?,
                Some(RackInstrument::Rack(rack)) => rack.try_visit_native_instruments_mut(visit)?,
                _ => {}
            }
            for device in &mut chain.devices {
                if let RackDevice::Rack(rack) = device {
                    rack.try_visit_native_instruments_mut(visit)?;
                }
            }
        }
        Ok(())
    }

    pub fn visit_plugins<'a>(&'a self, visit: &mut impl FnMut(&'a ClapLiveInsert, bool)) {
        for chain in &self.chains {
            match &chain.instrument {
                Some(RackInstrument::Plugin(insert)) => visit(insert, true),
                Some(RackInstrument::Rack(rack)) => rack.visit_plugins(visit),
                _ => {}
            }
            for device in &chain.devices {
                match device {
                    RackDevice::Plugin(insert) => visit(insert, false),
                    RackDevice::Rack(rack) => rack.visit_plugins(visit),
                    RackDevice::Builtin(_) => {}
                }
            }
        }
    }

    pub fn visit_plugins_mut(&mut self, visit: &mut impl FnMut(&mut ClapLiveInsert, bool)) {
        for chain in &mut self.chains {
            match &mut chain.instrument {
                Some(RackInstrument::Plugin(insert)) => visit(insert, true),
                Some(RackInstrument::Rack(rack)) => rack.visit_plugins_mut(visit),
                _ => {}
            }
            for device in &mut chain.devices {
                match device {
                    RackDevice::Plugin(insert) => visit(insert, false),
                    RackDevice::Rack(rack) => rack.visit_plugins_mut(visit),
                    RackDevice::Builtin(_) => {}
                }
            }
        }
    }

    /// Compose nested macro endpoints off the render thread.
    pub fn macro_destinations(&self, param: u16) -> Vec<MacroMapping> {
        let mut result = Vec::new();
        if let Some(control) = self.macros.get(usize::from(param)) {
            for mapping in &control.mappings {
                if let MacroTarget::Native { uid, param } = mapping.target
                    && param < SELECTOR_PARAM
                    && let Some(nested) = self.nested_racks().find(|rack| rack.uid == uid)
                {
                    for destination in nested.macro_destinations(param) {
                        result.push(MacroMapping {
                            target: destination.target,
                            min: destination.map(mapping.min),
                            max: destination.map(mapping.max),
                        });
                    }
                    continue;
                }
                // Legacy saved mappings to structural parameters stay in the
                // file and validate, but never become compiled destinations.
                if !self.has_assignable_target(mapping.target) {
                    continue;
                }
                result.push(*mapping);
            }
        }
        result
    }

    pub(crate) fn visit_ids(&self, visit: &mut impl FnMut(u64)) {
        visit(self.uid);
        for chain in &self.chains {
            visit(chain.uid);
            if let Some(instrument) = &chain.instrument {
                match instrument {
                    RackInstrument::Native(device) if device.uid != 0 => visit(device.uid),
                    RackInstrument::Plugin(device) => visit(device.uid),
                    RackInstrument::Rack(rack) => rack.visit_ids(visit),
                    RackInstrument::Native(_) | RackInstrument::Sine => {}
                }
            }
            for device in &chain.devices {
                match device {
                    RackDevice::Builtin(device) => visit(device.uid),
                    RackDevice::Plugin(device) => visit(device.uid),
                    RackDevice::Rack(rack) => rack.visit_ids(visit),
                }
            }
        }
    }

    pub(crate) fn rekey(&mut self, remap: &std::collections::HashMap<u64, u64>) {
        self.uid = remap[&self.uid];
        for chain in &mut self.chains {
            chain.uid = remap[&chain.uid];
            if let Some(instrument) = &mut chain.instrument {
                match instrument {
                    RackInstrument::Native(device) if device.uid != 0 => {
                        device.uid = remap[&device.uid]
                    }
                    RackInstrument::Plugin(device) => device.uid = remap[&device.uid],
                    RackInstrument::Rack(rack) => rack.rekey(remap),
                    RackInstrument::Native(_) | RackInstrument::Sine => {}
                }
            }
            for device in &mut chain.devices {
                match device {
                    RackDevice::Builtin(device) => device.uid = remap[&device.uid],
                    RackDevice::Plugin(device) => device.uid = remap[&device.uid],
                    RackDevice::Rack(rack) => rack.rekey(remap),
                }
            }
        }
        for mapping in self
            .macros
            .iter_mut()
            .flat_map(|control| &mut control.mappings)
        {
            let uid = match &mut mapping.target {
                MacroTarget::Native { uid, .. } | MacroTarget::Plugin { uid, .. } => uid,
            };
            *uid = remap[uid];
        }
    }

    /// The unchanged group shape can use the original serial DSP path.
    pub fn transparent_audio_chain(&self) -> Option<&[RackDevice]> {
        let [chain] = self.chains.as_slice() else {
            return None;
        };
        (self.kind == RackKind::Audio
            && chain.transparent()
            && self
                .macros
                .iter()
                .all(|control| control.mappings.is_empty()))
        .then_some(chain.devices.as_slice())
    }

    pub fn visit_audio_effects<'a>(&'a self, visit: &mut impl FnMut(&'a BuiltinEffect)) {
        for chain in &self.chains {
            if let Some(RackInstrument::Rack(rack)) = &chain.instrument {
                rack.visit_audio_effects(visit);
            }
            for device in &chain.devices {
                match device {
                    RackDevice::Builtin(effect) => visit(effect),
                    RackDevice::Rack(rack) => rack.visit_audio_effects(visit),
                    RackDevice::Plugin(_) => {}
                }
            }
        }
    }

    pub fn visit_audio_effects_mut<'a>(
        &'a mut self,
        visit: &mut impl FnMut(&'a mut BuiltinEffect),
    ) {
        for chain in &mut self.chains {
            if let Some(RackInstrument::Rack(rack)) = &mut chain.instrument {
                rack.visit_audio_effects_mut(visit);
            }
            for device in &mut chain.devices {
                match device {
                    RackDevice::Builtin(effect) => visit(effect),
                    RackDevice::Rack(rack) => rack.visit_audio_effects_mut(visit),
                    RackDevice::Plugin(_) => {}
                }
            }
        }
    }

    pub fn has_mapping(&self, target: MacroTarget) -> bool {
        self.macros.iter().any(|control| {
            control
                .mappings
                .iter()
                .any(|mapping| mapping.target == target)
        }) || self.nested_racks().any(|rack| rack.has_mapping(target))
    }

    pub fn audio_effect(&self, uid: u64) -> Option<&BuiltinEffect> {
        self.chains
            .iter()
            .flat_map(|chain| &chain.devices)
            .find_map(|device| match device {
                RackDevice::Builtin(effect) if effect.uid == uid => Some(effect.as_ref()),
                _ => None,
            })
            .or_else(|| self.nested_racks().find_map(|rack| rack.audio_effect(uid)))
    }

    pub fn rack(&self, uid: u64) -> Option<&DeviceRack> {
        if self.uid == uid {
            Some(self)
        } else {
            self.nested_racks().find_map(|rack| rack.rack(uid))
        }
    }

    pub fn rack_mut(&mut self, uid: u64) -> Option<&mut DeviceRack> {
        if self.uid == uid {
            return Some(self);
        }
        for chain in &mut self.chains {
            if let Some(RackInstrument::Rack(rack)) = &mut chain.instrument
                && let Some(nested) = rack.rack_mut(uid)
            {
                return Some(nested);
            }
            for device in &mut chain.devices {
                if let RackDevice::Rack(rack) = device
                    && let Some(nested) = rack.rack_mut(uid)
                {
                    return Some(nested);
                }
            }
        }
        None
    }

    pub fn control_value(&self, param: u16) -> Option<f32> {
        if param == SELECTOR_PARAM {
            Some(f32::from(self.selector) / 127.0)
        } else {
            self.macros
                .get(usize::from(param))
                .map(|control| control.value)
        }
    }

    pub fn set_control_value(&mut self, param: u16, value: f32) -> bool {
        if !value.is_finite() {
            return false;
        }
        let value = value.clamp(0.0, 1.0);
        if param == SELECTOR_PARAM {
            let selector = (value * 127.0).round() as u8;
            if self.selector != selector {
                self.selector = selector;
                return true;
            }
        } else if let Some(control) = self.macros.get_mut(usize::from(param))
            && control.value != value
        {
            control.value = value;
            return true;
        }
        false
    }

    pub fn has_target(&self, target: MacroTarget) -> bool {
        use crate::params::instrument_param_info;
        if let MacroTarget::Native { uid, param } = target
            && uid == self.uid
        {
            return param <= SELECTOR_PARAM;
        }
        self.chains.iter().any(|chain| {
            chain
                .instrument
                .as_ref()
                .is_some_and(|instrument| match (instrument, target) {
                    (RackInstrument::Native(device), MacroTarget::Native { uid, param }) => {
                        device.uid == uid && instrument_param_info(device, param).is_some()
                    }
                    (RackInstrument::Plugin(device), MacroTarget::Plugin { uid, .. }) => {
                        device.uid == uid
                    }
                    (RackInstrument::Rack(rack), target) => rack.has_target(target),
                    _ => false,
                })
                || chain.devices.iter().any(|device| match (device, target) {
                    (RackDevice::Builtin(device), MacroTarget::Native { uid, param }) => {
                        device.uid == uid
                            && crate::params::effect_param_info(device.kind, param).is_some()
                    }
                    (RackDevice::Plugin(device), MacroTarget::Plugin { uid, .. }) => {
                        device.uid == uid
                    }
                    (RackDevice::Rack(rack), target) => rack.has_target(target),
                    _ => false,
                })
        })
    }

    /// Whether a saved or new mapping target currently supports automation
    /// through a rack macro. Structural native-effect parameters remain valid
    /// contained targets for loading old projects and presets, while new
    /// assignments and runtime macro dispatch ignore them.
    pub fn has_assignable_target(&self, target: MacroTarget) -> bool {
        use crate::params::instrument_param_info;
        if let MacroTarget::Native { uid, param } = target
            && uid == self.uid
        {
            return param <= SELECTOR_PARAM;
        }
        self.chains.iter().any(|chain| {
            chain
                .instrument
                .as_ref()
                .is_some_and(|instrument| match (instrument, target) {
                    (RackInstrument::Native(device), MacroTarget::Native { uid, param }) => {
                        device.uid == uid && instrument_param_info(device, param).is_some()
                    }
                    (RackInstrument::Plugin(device), MacroTarget::Plugin { uid, .. }) => {
                        device.uid == uid
                    }
                    (RackInstrument::Rack(rack), target) => rack.has_assignable_target(target),
                    _ => false,
                })
                || chain.devices.iter().any(|device| match (device, target) {
                    (RackDevice::Builtin(device), MacroTarget::Native { uid, param }) => {
                        device.uid == uid
                            && crate::params::effect_param_supports_automation(device.kind, param)
                    }
                    (RackDevice::Plugin(device), MacroTarget::Plugin { uid, .. }) => {
                        device.uid == uid
                    }
                    (RackDevice::Rack(rack), target) => rack.has_assignable_target(target),
                    _ => false,
                })
        })
    }

    /// Presets cannot carry project-local source track IDs into another project.
    pub(crate) fn for_preset(&self) -> Self {
        let mut rack = self.clone();
        rack.clear_sidechains();
        rack
    }

    fn clear_sidechains(&mut self) {
        for chain in &mut self.chains {
            match &mut chain.instrument {
                Some(RackInstrument::Plugin(device)) => device.sidechain = None,
                Some(RackInstrument::Rack(rack)) => rack.clear_sidechains(),
                _ => {}
            }
            for device in &mut chain.devices {
                match device {
                    RackDevice::Builtin(device) => device.sidechain = None,
                    RackDevice::Plugin(device) => device.sidechain = None,
                    RackDevice::Rack(rack) => rack.clear_sidechains(),
                }
            }
        }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        RackValidation::default().rack(self, self.kind, 1)
    }
}

#[derive(Default)]
struct RackValidation {
    ids: HashSet<u64>,
    mapped: HashSet<MacroTarget>,
    entries: usize,
}

impl RackValidation {
    fn id(&mut self, uid: u64) -> Result<(), &'static str> {
        if uid == 0 || !self.ids.insert(uid) {
            return Err("rack ownership requires unique nonzero IDs");
        }
        self.entries += 1;
        if self.entries > MAX_RACK_ENTRIES {
            return Err("a track has too many rack entries");
        }
        Ok(())
    }

    fn rack(
        &mut self,
        rack: &DeviceRack,
        kind: RackKind,
        depth: usize,
    ) -> Result<(), &'static str> {
        if depth > MAX_RACK_DEPTH {
            return Err("racks may be nested to depth 2");
        }
        if rack.kind != kind {
            return Err("rack kind does not match its device chain");
        }
        self.id(rack.uid)?;
        if rack.selector > 127 || !(1..=MAX_RACK_CHAINS).contains(&rack.chains.len()) {
            return Err("invalid rack selector or chain count");
        }
        for chain in &rack.chains {
            self.id(chain.uid)?;
            if chain.name.trim().is_empty() || chain.name.chars().count() > 120 {
                return Err("rack chain names must contain 1–120 characters");
            }
            if !(0.0..=2.0).contains(&chain.volume) || !(-1.0..=1.0).contains(&chain.pan) {
                return Err("invalid rack chain gain or pan");
            }
            for [start, end] in [chain.selector_zone, chain.key_zone, chain.velocity_zone]
                .into_iter()
                .flatten()
            {
                if start > end || end > 127 {
                    return Err("invalid rack chain zone");
                }
            }
            match (&chain.instrument, kind) {
                (None, RackKind::Audio)
                    if chain.key_zone.is_none() && chain.velocity_zone.is_none() => {}
                (Some(RackInstrument::Sine), RackKind::Instrument) => {}
                (Some(RackInstrument::Native(device)), RackKind::Instrument) => {
                    // Legacy SoundFont assignments use zero and own no native parameters.
                    if device.uid != 0 || device.native_device().is_some() {
                        self.id(device.uid)?;
                    }
                }
                (Some(RackInstrument::Plugin(device)), RackKind::Instrument) => {
                    self.id(device.uid)?
                }
                (Some(RackInstrument::Rack(nested)), RackKind::Instrument) => {
                    self.rack(nested, RackKind::Instrument, depth + 1)?;
                }
                _ => return Err("rack branch has an incompatible instrument or split"),
            }
            for device in &chain.devices {
                match device {
                    RackDevice::Builtin(device) => self.id(device.uid)?,
                    RackDevice::Plugin(device) => self.id(device.uid)?,
                    RackDevice::Rack(nested) => self.rack(nested, RackKind::Audio, depth + 1)?,
                }
            }
        }
        for control in &rack.macros {
            if !(0.0..=1.0).contains(&control.value)
                || control.mappings.len() > MAX_MACRO_DESTINATIONS
            {
                return Err("invalid rack macro value or destination count");
            }
            for mapping in &control.mappings {
                if !(0.0..=1.0).contains(&mapping.min) || !(0.0..=1.0).contains(&mapping.max) {
                    return Err("rack macro endpoints must be between 0 and 1");
                }
                // A rack may map to its own selector, but not its own macros.
                if matches!(mapping.target, MacroTarget::Native { uid, param } if uid == rack.uid && param != SELECTOR_PARAM)
                    || !rack.has_target(mapping.target)
                {
                    return Err("rack macro destination must refer to a contained parameter");
                }
                if !self.mapped.insert(mapping.target) {
                    return Err("a rack parameter may be mapped only once");
                }
            }
        }
        Ok(())
    }
}

impl Track {
    pub fn validate_racks(&self) -> Result<(), &'static str> {
        let Some(order) = &self.device_chain else {
            return if self.racks.is_empty() {
                Ok(())
            } else {
                Err("rack is missing its device order")
            };
        };
        let rack_refs = order
            .effects
            .iter()
            .filter_map(|reference| match reference {
                TrackEffectRef::Rack(uid) => Some(*uid),
                _ => None,
            });
        let mut placed = HashSet::new();
        if order.instrument_rack.is_some()
            && (self.kind != TrackKind::Midi
                || order.instrument.is_some()
                || self.instrument.is_some())
        {
            return Err("instrument rack requires the sole MIDI instrument position");
        }
        for (uid, expected) in rack_refs
            .map(|uid| (uid, RackKind::Audio))
            .chain(order.instrument_rack.map(|uid| (uid, RackKind::Instrument)))
        {
            if !placed.insert(uid)
                || !self
                    .racks
                    .iter()
                    .any(|rack| rack.uid == uid && rack.kind == expected)
            {
                return Err("rack device order contains a duplicate or missing rack");
            }
        }
        if placed.len() != self.racks.len() {
            return Err("every track rack must have exactly one device position");
        }
        let mut validation = RackValidation::default();
        for rack in &self.racks {
            validation.rack(rack, rack.kind, 1)?;
        }
        if self
            .effects
            .iter()
            .map(|device| device.uid)
            .chain(self.live_inserts.iter().map(|device| device.uid))
            .chain(self.midi_effects.iter().map(|device| device.uid))
            .chain(self.instrument.iter().map(|device| device.uid))
            .any(|uid| validation.ids.contains(&uid))
        {
            return Err("a flat device and a rack entry share an ID");
        }
        Ok(())
    }
}

pub(crate) fn validate_project_racks<'a>(
    tracks: impl Iterator<Item = &'a Track> + Clone,
    master: &crate::model::MasterChannel,
) -> Result<(), &'static str> {
    let mut rack_uids = HashSet::new();
    for track in tracks.clone() {
        track.validate_racks()?;
        let mut unique = true;
        for rack in &track.racks {
            rack.visit_native_ids(&mut |uid| unique &= rack_uids.insert(uid));
        }
        if !unique {
            return Err("native rack device IDs must be unique in the project");
        }
    }
    if !rack_uids.is_empty()
        && tracks
            .flat_map(Track::native_device_uids)
            .chain(master.effects.iter().map(|device| device.uid))
            .any(|uid| rack_uids.contains(&uid))
    {
        return Err("a rack and a flat native device share a project ID");
    }
    Ok(())
}

impl Project {
    pub fn validate_racks(&self) -> Result<(), &'static str> {
        validate_project_racks(self.tracks.iter(), &self.master)
    }

    fn validate_rack_edit(&self, candidate: &Track) -> Result<(), &'static str> {
        validate_project_racks(
            self.tracks.iter().map(|track| {
                if track.id == candidate.id {
                    candidate
                } else {
                    track
                }
            }),
            &self.master,
        )
    }

    /// Validate a structural rack edit before changing the project.
    pub fn edit_rack(
        &mut self,
        track_id: u64,
        rack_uid: u64,
        edit: impl FnOnce(&mut DeviceRack) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        let track = self
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .ok_or("track not found")?;
        if track.frozen.is_some() {
            return Err("unfreeze the track before editing its rack");
        }
        let mut candidate = track.clone();
        let rack = candidate
            .racks
            .iter_mut()
            .find_map(|rack| rack.rack_mut(rack_uid))
            .ok_or("rack not found")?;
        edit(rack)?;
        self.validate_rack_edit(&candidate)?;
        *self.track_mut(track_id).expect("existing track") = candidate;
        Ok(())
    }

    pub fn add_rack_chain(&mut self, track_id: u64, rack_uid: u64) -> Result<(), &'static str> {
        let uid = self.fresh_rack_uid(&[]);
        self.edit_rack(track_id, rack_uid, |rack| {
            let mut chain = RackChain::new(uid);
            chain.name = format!("Chain {}", rack.chains.len() + 1);
            if rack.kind == RackKind::Instrument {
                chain.instrument = Some(RackInstrument::Sine);
            }
            rack.chains.push(chain);
            Ok(())
        })
    }

    pub fn insert_rack_plugin(
        &mut self,
        track_id: u64,
        rack_uid: u64,
        chain_uid: u64,
        mut insert: ClapLiveInsert,
        instrument: bool,
    ) -> Result<u64, &'static str> {
        let uid = self.fresh_rack_uid(&[]);
        insert.uid = uid;
        self.edit_rack(track_id, rack_uid, |rack| {
            let chain = rack
                .chains
                .iter_mut()
                .find(|chain| chain.uid == chain_uid)
                .ok_or("rack chain not found")?;
            if instrument {
                if !matches!(chain.instrument, Some(RackInstrument::Sine)) {
                    return Err("the branch already has an instrument");
                }
                chain.instrument = Some(RackInstrument::Plugin(Box::new(insert)));
            } else {
                chain.devices.push(RackDevice::Plugin(Box::new(insert)));
            }
            Ok(())
        })?;
        Ok(uid)
    }

    /// The track as it is without `part` of one of its racks. Macro
    /// destinations inside the part go with it. Nothing changes here: the
    /// caller reads what goes and puts the track in place.
    pub fn without_rack_part(
        &self,
        track_id: u64,
        part: RackPart,
    ) -> Result<Track, &'static str> {
        let track = self
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .ok_or("track not found")?;
        if track.frozen.is_some() {
            return Err("unfreeze the track before editing its rack");
        }
        let mut candidate = track.clone();
        let rack = candidate
            .racks
            .iter_mut()
            .find(|rack| rack.holds_part(part))
            .ok_or("rack part not found")?;
        match part {
            RackPart::Chain(uid) => {
                if rack.chains.len() == 1 {
                    return Err(LAST_RACK_CHAIN);
                }
                rack.chains.retain(|chain| chain.uid != uid);
            }
            RackPart::Instrument(uid) => {
                for chain in &mut rack.chains {
                    if chain.uid == uid {
                        chain.instrument = Some(RackInstrument::Sine);
                    }
                }
            }
            RackPart::Device(uid) => {
                for chain in &mut rack.chains {
                    chain.devices.retain(|device| device.uid() != uid);
                }
            }
        }
        let mut macros = std::mem::take(&mut rack.macros);
        for control in &mut macros {
            control
                .mappings
                .retain(|mapping| rack.has_target(mapping.target));
        }
        rack.macros = macros;
        self.validate_rack_edit(&candidate)?;
        Ok(candidate)
    }

    /// Add one default sine branch in an empty MIDI instrument position.
    pub fn create_instrument_rack(&mut self, track_id: u64) -> Result<u64, &'static str> {
        // These are template IDs. Preset insertion assigns project IDs.
        let mut rack = DeviceRack::new(1, 2, RackKind::Instrument);
        rack.chains[0].instrument = Some(RackInstrument::Sine);
        self.insert_rack_preset(track_id, &rack)
    }

    /// Assign a destination to one macro. Reassigning it within this rack keeps
    /// the endpoints, and the complete edit is rejected if the target is invalid.
    pub fn map_rack_parameter(
        &mut self,
        track: u64,
        rack: u64,
        param: usize,
        target: MacroTarget,
    ) -> Result<(), &'static str> {
        if param >= MACRO_COUNT {
            return Err("macro not found");
        }
        use crate::model::AutomationTarget;
        let lane = match target {
            MacroTarget::Native { uid, param } => AutomationTarget::DeviceParam {
                device_uid: uid,
                param,
            },
            MacroTarget::Plugin { uid, param } => AutomationTarget::PluginParam {
                insert_uid: uid,
                param_id: param,
            },
        };
        let track_has_lane = self
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .is_some_and(|track| {
                track.automation.iter().any(|entry| entry.target == lane)
                    || track
                        .all_clips()
                        .any(|clip| clip.envelopes.iter().any(|entry| entry.lane.target == lane))
            });
        if track_has_lane
            || self
                .midi_mappings
                .iter()
                .any(|mapping| mapping.target == crate::midi_map::MidiTarget::Param(lane))
        {
            return Err(
                "remove the parameter's automation or MIDI mapping before assigning a macro",
            );
        }
        self.edit_rack(track, rack, |rack| {
            if !rack.has_assignable_target(target) {
                return Err("rack macro destination does not support automation");
            }
            if rack.macros[param]
                .mappings
                .iter()
                .any(|mapping| mapping.target == target)
            {
                return Ok(());
            }
            let previous = rack.macros.iter_mut().find_map(|control| {
                let at = control
                    .mappings
                    .iter()
                    .position(|mapping| mapping.target == target)?;
                Some(control.mappings.remove(at))
            });
            rack.macros[param]
                .mappings
                .push(previous.unwrap_or(MacroMapping {
                    target,
                    min: 0.0,
                    max: 1.0,
                }));
            Ok(())
        })
    }

    /// Move a contiguous range in the effective device order into a unity branch.
    pub fn group_effects(
        &mut self,
        track_id: u64,
        selected: &[TrackEffectRef],
    ) -> Result<u64, &'static str> {
        let track = self
            .tracks
            .iter()
            .find(|t| t.id == track_id)
            .ok_or("track not found")?;
        if track.kind == TrackKind::Master || track.frozen.is_some() {
            return Err("this track's devices cannot be grouped");
        }
        let mut candidate = track.clone();
        let ordered = candidate.resolved_device_chain();
        let selection: HashSet<_> = selected.iter().copied().collect();
        let slots = candidate.effect_slots();
        let Some(first) = ordered
            .effects
            .iter()
            .position(|entry| selection.contains(entry))
        else {
            return Err("select at least one device");
        };
        // A legacy chain resolver tolerates stale entries. An edit must not
        // move or remove multiple payloads that share one selected identity.
        for reference in &selection {
            let count = match *reference {
                TrackEffectRef::Builtin(uid) => candidate
                    .effects
                    .iter()
                    .filter(|device| device.uid == uid)
                    .count(),
                TrackEffectRef::Plugin(uid) => candidate
                    .live_inserts
                    .iter()
                    .filter(|device| device.uid == uid)
                    .count(),
                TrackEffectRef::Rack(uid) => candidate
                    .racks
                    .iter()
                    .filter(|device| device.uid == uid)
                    .count(),
            };
            if count != 1 {
                return Err("select devices with unique identities before grouping");
            }
        }
        let end = first + selected.len();
        if selection.len() != selected.len()
            || end > slots.len()
            || !ordered.effects[first..end]
                .iter()
                .all(|entry| selection.contains(entry))
        {
            return Err("select contiguous devices from the same chain");
        }
        let uid = self.fresh_rack_uid(&[]);
        let mut rack = DeviceRack::new(uid, self.fresh_rack_uid(&[uid]), RackKind::Audio);
        // Keep vector indices stable until all selected payloads have been copied.
        for slot in &slots[first..end] {
            rack.chains[0].devices.push(match *slot {
                TrackEffectSlot::Builtin(i) => {
                    RackDevice::Builtin(Box::new(candidate.effects[i].clone()))
                }
                TrackEffectSlot::Plugin(i) => {
                    RackDevice::Plugin(Box::new(candidate.live_inserts[i].clone()))
                }
                TrackEffectSlot::Rack(i) => RackDevice::Rack(Box::new(candidate.racks[i].clone())),
            });
        }
        candidate
            .effects
            .retain(|d| !selection.contains(&TrackEffectRef::Builtin(d.uid)));
        candidate
            .live_inserts
            .retain(|d| !selection.contains(&TrackEffectRef::Plugin(d.uid)));
        candidate
            .racks
            .retain(|d| !selection.contains(&TrackEffectRef::Rack(d.uid)));
        let mut ordered = ordered;
        ordered
            .effects
            .splice(first..end, [TrackEffectRef::Rack(uid)]);
        candidate.device_chain = Some(ordered);
        candidate.racks.push(rack);
        self.validate_rack_edit(&candidate)?;
        *self.track_mut(track_id).expect("existing track") = candidate;
        Ok(uid)
    }

    pub fn ungroup_effect_rack(&mut self, track_id: u64, uid: u64) -> Result<(), &'static str> {
        use crate::midi_map::MidiTarget;
        use crate::model::AutomationTarget;
        let track = self
            .tracks
            .iter()
            .find(|t| t.id == track_id)
            .ok_or("track not found")?;
        if track.frozen.is_some() {
            return Err("unfreeze the track before ungrouping");
        }
        let is_rack_control = |target| matches!(target, AutomationTarget::DeviceParam { device_uid, .. } if device_uid == uid);
        if track.automation.iter().any(|lane| is_rack_control(lane.target))
            || track.all_clips().any(|clip| clip.envelopes.iter().any(|entry| is_rack_control(entry.lane.target)))
            || self.midi_mappings.iter().any(|mapping| matches!(mapping.target, MidiTarget::Param(target) if is_rack_control(target)))
            || self.ab_sides.iter().any(|side| side.track == track_id && side.device == uid)
        {
            return Err("remove the rack's automation, MIDI mapping or active A/B side before ungrouping");
        }
        let mut candidate = track.clone();
        let mut order = candidate.resolved_device_chain();
        let index = candidate
            .racks
            .iter()
            .position(|rack| rack.uid == uid)
            .ok_or("rack not found")?;
        let rack = candidate.racks.remove(index);
        let [chain]: [RackChain; 1] = rack
            .chains
            .try_into()
            .map_err(|_| "a parallel rack cannot be ungrouped without changing its sound")?;
        if !chain.transparent()
            || rack
                .macros
                .iter()
                .any(|control| control.value != 0.0 || !control.mappings.is_empty())
        {
            return Err("reset the rack mixer, zones and macros before ungrouping");
        }
        let at = order
            .effects
            .iter()
            .position(|entry| *entry == TrackEffectRef::Rack(uid))
            .ok_or("the rack is not in the audio device chain")?;
        let effects = chain.devices.into_iter().map(|device| match device {
            RackDevice::Builtin(device) => {
                let key = TrackEffectRef::Builtin(device.uid);
                candidate.effects.push(*device);
                key
            }
            RackDevice::Plugin(device) => {
                let key = TrackEffectRef::Plugin(device.uid);
                candidate.live_inserts.push(*device);
                key
            }
            RackDevice::Rack(rack) => {
                let key = TrackEffectRef::Rack(rack.uid);
                candidate.racks.push(*rack);
                key
            }
        });
        order.effects.splice(at..=at, effects);
        candidate.device_chain = Some(order);
        self.validate_rack_edit(&candidate)?;
        *self.track_mut(track_id).expect("existing track") = candidate;
        Ok(())
    }

    /// Insert a validated rack preset without adopting any of its local IDs.
    pub fn insert_rack_preset(
        &mut self,
        track_id: u64,
        rack: &DeviceRack,
    ) -> Result<u64, &'static str> {
        rack.validate()?;
        let track = self
            .tracks
            .iter()
            .find(|t| t.id == track_id)
            .ok_or("track not found")?;
        if track.kind == TrackKind::Master || track.frozen.is_some() {
            return Err("this track cannot accept a rack");
        }
        let mut candidate = track.clone();
        let mut order = track.resolved_device_chain();
        if rack.kind == RackKind::Instrument
            && (track.kind != TrackKind::Midi
                || track.instrument.is_some()
                || order.instrument.is_some()
                || order.instrument_rack.is_some())
        {
            return Err("an instrument rack preset needs an empty MIDI instrument slot");
        }

        let mut imported = rack.for_preset();
        let mut remap = std::collections::HashMap::new();
        let mut reserved = Vec::new();
        rack.visit_ids(&mut |uid| reserved.push(uid));
        rack.visit_ids(&mut |uid| {
            let fresh = self.fresh_rack_uid(&reserved);
            remap.insert(uid, fresh);
            reserved.push(fresh);
        });
        imported.rekey(&remap);
        let uid = imported.uid;
        match imported.kind {
            RackKind::Audio => order.effects.push(TrackEffectRef::Rack(uid)),
            RackKind::Instrument => order.instrument_rack = Some(uid),
        }
        candidate.device_chain = Some(order);
        candidate.racks.push(imported);
        self.validate_rack_edit(&candidate)?;
        *self.track_mut(track_id).expect("existing track") = candidate;
        Ok(uid)
    }

    fn fresh_rack_uid(&self, reserved: &[u64]) -> u64 {
        std::iter::repeat_with(fresh_effect_uid)
            .find(|uid| {
                !reserved.contains(uid)
                    && !self.master.effects.iter().any(|device| device.uid == *uid)
                    && !self.tracks.iter().any(|track| {
                        track.effects.iter().any(|device| device.uid == *uid)
                            || track.live_inserts.iter().any(|device| device.uid == *uid)
                            || track.midi_effects.iter().any(|device| device.uid == *uid)
                            || track
                                .instrument
                                .as_ref()
                                .is_some_and(|device| device.uid == *uid)
                            || track.racks.iter().any(|rack| {
                                let mut used = false;
                                rack.visit_ids(&mut |id| used |= id == *uid);
                                used
                            })
                    })
            })
            .expect("an unused device ID")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AbSide, AutomationLane, AutomationTarget, BuiltinEffectKind, Tempo, load_project_bytes,
        project_to_json,
    };
    use std::path::PathBuf;

    fn effect(uid: u64) -> BuiltinEffect {
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::Filter);
        effect.uid = uid;
        effect
    }

    fn insert(uid: u64) -> ClapLiveInsert {
        ClapLiveInsert {
            uid,
            bundle: PathBuf::from("fixture.clap"),
            class_id: "fixture".into(),
            enabled: false,
            state: Some(
                crate::plugin_state::PluginStateBlob::from_bytes(
                    "clap",
                    "fixture",
                    48_000,
                    &[1, 2, 3],
                )
                .unwrap(),
            ),
            sidechain: Some(crate::model::SidechainConfig::new(2)),
            last_touched: Some(31),
        }
    }

    fn project() -> Project {
        let mut project = Project::new("Racks", Tempo::default());
        let mut track = Track::new(1, "Audio", TrackKind::Audio);
        track.effects.extend([effect(10), effect(12)]);
        track.live_inserts.push(insert(11));
        track.device_chain = Some(crate::TrackDeviceChain {
            effects: vec![
                TrackEffectRef::Builtin(10),
                TrackEffectRef::Plugin(11),
                TrackEffectRef::Builtin(12),
            ],
            ..Default::default()
        });
        track
            .automation
            .push(AutomationLane::new(AutomationTarget::PluginParam {
                insert_uid: 11,
                param_id: 31,
            }));
        project.tracks.push(track);
        project.set_ab_side(1, 11, AbSide::B);
        project
    }

    #[test]
    fn mixed_group_and_ungroup_keep_order_state_automation_and_child_ab() {
        let mut project = project();
        let original = project.clone();
        let ordered = original.tracks[0].resolved_device_chain().effects;
        let uid = project.group_effects(1, &ordered).unwrap();
        assert_eq!(
            project.tracks[0].resolved_device_chain().effects,
            [TrackEffectRef::Rack(uid)]
        );
        assert_eq!(project.tracks[0].automation, original.tracks[0].automation);
        let reopened = load_project_bytes(&project_to_json(&project, true).unwrap()).unwrap();
        assert_eq!(reopened.project, project);
        assert_eq!(reopened.project.ab_side(1, 11), AbSide::B);
        project.ungroup_effect_rack(1, uid).unwrap();
        assert_eq!(project, original);
    }

    #[test]
    fn ungroup_and_invalid_group_leave_the_project_untouched() {
        let mut project = project();
        let original = project.clone();
        assert!(
            project
                .group_effects(
                    1,
                    &[TrackEffectRef::Builtin(10), TrackEffectRef::Builtin(12)]
                )
                .is_err()
        );
        assert_eq!(project, original);
        let uid = project
            .group_effects(1, &[TrackEffectRef::Builtin(10)])
            .unwrap();
        project.tracks[0].racks[0].chains.push(RackChain::new(45));
        let branched = project.clone();
        assert!(project.ungroup_effect_rack(1, uid).is_err());
        assert_eq!(project, branched);
    }

    #[test]
    fn validation_rejects_repeated_ids_outside_targets_and_third_level() {
        let mut rack = DeviceRack::new(1, 2, RackKind::Audio);
        rack.chains[0]
            .devices
            .push(RackDevice::Builtin(Box::new(effect(3))));
        let mapping = MacroMapping {
            target: MacroTarget::Native {
                uid: 3,
                param: crate::params::EffectParam::Cutoff as u16,
            },
            min: 0.8,
            max: 0.2,
        };
        assert_eq!(mapping.map(0.0), 0.8);
        assert_eq!(mapping.map(1.0), 0.2);
        assert!((mapping.map(0.5) - 0.5).abs() < 1e-6);
        rack.macros[0].mappings.push(mapping);
        rack.validate().unwrap();
        rack.macros[1].mappings.push(mapping);
        assert!(rack.validate().is_err());
        rack.macros[1].mappings.clear();
        let mut nested = DeviceRack::new(4, 5, RackKind::Audio);
        nested.chains[0]
            .devices
            .push(RackDevice::Builtin(Box::new(effect(3))));
        rack.chains[0]
            .devices
            .push(RackDevice::Rack(Box::new(nested.clone())));
        assert!(rack.validate().is_err());
        nested.chains[0].devices.clear();
        nested.chains[0]
            .devices
            .push(RackDevice::Rack(Box::new(DeviceRack::new(
                6,
                7,
                RackKind::Audio,
            ))));
        rack.chains[0].devices[1] = RackDevice::Rack(Box::new(nested));
        assert!(rack.validate().is_err());
        rack.chains[0].devices.pop();
        rack.macros[0].mappings[0].target = MacroTarget::Native { uid: 9, param: 0 };
        assert!(rack.validate().is_err());
    }

    #[test]
    fn rack_structural_mappings_validate_but_cannot_be_newly_assigned() {
        for (kind, param) in [
            (
                BuiltinEffectKind::Flanger,
                crate::params::EffectParam::FlangerThroughZero,
            ),
            (
                BuiltinEffectKind::Gate,
                crate::params::EffectParam::GateLookahead,
            ),
        ] {
            let mut rack = DeviceRack::new(1, 2, RackKind::Audio);
            let mut device = BuiltinEffect::new(kind);
            device.uid = 3;
            rack.chains[0]
                .devices
                .push(RackDevice::Builtin(Box::new(device)));
            let target = MacroTarget::Native {
                uid: 3,
                param: param as u16,
            };
            rack.macros[0].mappings.push(MacroMapping {
                target,
                min: 0.0,
                max: 1.0,
            });
            assert!(
                rack.validate().is_ok(),
                "legacy saved {kind:?} {param:?} mapping must still validate"
            );
            assert!(rack.has_target(target), "parameter remains contained");
            assert!(
                !rack.has_assignable_target(target),
                "{kind:?} {param:?} must not be assignable to a macro"
            );
            assert!(
                rack.macro_destinations(0).is_empty(),
                "unsupported legacy mapping must not compile a destination"
            );
        }
        let mut rack = DeviceRack::new(1, 2, RackKind::Audio);
        let mut device = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        device.uid = 3;
        rack.chains[0]
            .devices
            .push(RackDevice::Builtin(Box::new(device)));
        let target = MacroTarget::Native {
            uid: 3,
            param: crate::params::EffectParam::FlangerDelay as u16,
        };
        rack.macros[0].mappings.push(MacroMapping {
            target,
            min: 0.0,
            max: 1.0,
        });
        rack.validate().unwrap();
        assert!(rack.has_assignable_target(target));
        assert_eq!(rack.macro_destinations(0).len(), 1);
    }

    fn legacy_structural_mapping_project(kind: BuiltinEffectKind, param: u16) -> Project {
        let mut project = Project::new("legacy", Tempo::default());
        let mut track = Track::new(1, "Audio", TrackKind::Audio);
        let mut rack = DeviceRack::new(10, 11, RackKind::Audio);
        let mut device = BuiltinEffect::new(kind);
        device.uid = 12;
        rack.chains[0]
            .devices
            .push(RackDevice::Builtin(Box::new(device)));
        rack.macros[0].mappings.push(MacroMapping {
            target: MacroTarget::Native { uid: 12, param },
            min: 0.0,
            max: 1.0,
        });
        track.device_chain = Some(crate::TrackDeviceChain {
            effects: vec![TrackEffectRef::Rack(10)],
            ..Default::default()
        });
        track.racks.push(rack);
        project.tracks.push(track);
        project
    }

    #[test]
    fn legacy_saved_project_structural_mappings_load_and_resave() {
        for (kind, param) in [
            (BuiltinEffectKind::Gate, 60_u16),
            (BuiltinEffectKind::Flanger, 90_u16),
        ] {
            let project = legacy_structural_mapping_project(kind, param);
            let bytes = serde_json::to_vec(&project).unwrap();
            let loaded = crate::migrate::load_project_bytes(&bytes).expect("legacy project loads");
            assert_eq!(
                loaded.project.tracks[0].racks[0].macros[0].mappings.len(),
                1
            );
            assert_eq!(
                loaded.project.tracks[0].racks[0].macros[0].mappings[0].target,
                MacroTarget::Native { uid: 12, param }
            );
            let saved = project_to_json(&loaded.project, true).expect("resave succeeds");
            let reloaded = crate::migrate::load_project_bytes(&saved).expect("resaved file loads");
            assert_eq!(reloaded.project, loaded.project);
        }
    }

    #[test]
    fn new_structural_assignments_remain_rejected_while_eligible_targets_accept() {
        for (kind, unsupported, supported) in [
            (BuiltinEffectKind::Gate, 60_u16, 11_u16),
            (BuiltinEffectKind::Flanger, 90_u16, 88_u16),
        ] {
            let mut project = legacy_structural_mapping_project(kind, 0);
            project.tracks[0].racks[0].macros[0].mappings.clear();
            let rejected = project
                .map_rack_parameter(
                    1,
                    10,
                    0,
                    MacroTarget::Native {
                        uid: 12,
                        param: unsupported,
                    },
                )
                .is_err();
            assert!(
                rejected,
                "{kind:?} param {unsupported} must reject new assignment"
            );
            assert!(project.tracks[0].racks[0].macros[0].mappings.is_empty());
            project
                .map_rack_parameter(
                    1,
                    10,
                    0,
                    MacroTarget::Native {
                        uid: 12,
                        param: supported,
                    },
                )
                .expect("eligible automation target accepts");
            assert_eq!(
                project.tracks[0].racks[0].macros[0].mappings[0].target,
                MacroTarget::Native {
                    uid: 12,
                    param: supported
                }
            );
            project.validate_racks().unwrap();
        }
    }

    #[test]
    fn rack_preset_recalls_remapped_targets_and_plugin_state() {
        let mut project = project();
        let first = project
            .group_effects(1, &[TrackEffectRef::Plugin(11)])
            .unwrap();
        project.tracks[0].racks[0].macros[0]
            .mappings
            .push(MacroMapping {
                target: MacroTarget::Plugin { uid: 11, param: 31 },
                min: 0.8,
                max: 0.1,
            });
        let saved = crate::preset::rack_preset(&project.tracks[0].racks[0], "Rack");
        let recalled: crate::preset::DevicePreset =
            serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(saved, recalled);
        assert_eq!(
            recalled.validate().unwrap(),
            crate::preset::PresetFamily::Rack(RackKind::Audio)
        );
        let uid = project
            .insert_rack_preset(1, recalled.rack.as_ref().unwrap())
            .unwrap();
        assert_ne!(uid, first);
        let rack = &project.tracks[0].racks[1];
        let RackDevice::Plugin(plugin) = &rack.chains[0].devices[0] else {
            panic!("expected plug-in");
        };
        assert_ne!(plugin.uid, 11);
        assert_eq!(plugin.state, insert(11).state);
        assert!(plugin.sidechain.is_none());
        assert_eq!(
            rack.macros[0].mappings[0].target,
            MacroTarget::Plugin {
                uid: plugin.uid,
                param: 31
            }
        );
        assert_eq!(project.ab_side(1, 11), AbSide::B);
    }

    #[test]
    fn undo_labels_tell_grouping_from_inserting_racks() {
        use crate::snapshot::ProjectSnapshot;
        let label = |before: &Project, after: &Project| {
            ProjectSnapshot::new(before).change_label(&ProjectSnapshot::new(after))
        };
        let mut grouped = project();
        let before = grouped.clone();
        let uid = grouped
            .group_effects(1, &[TrackEffectRef::Builtin(10)])
            .unwrap();
        assert_eq!(label(&before, &grouped), "Group devices");
        let preset = grouped.tracks[0]
            .racks
            .iter()
            .find(|r| r.uid == uid)
            .unwrap()
            .clone();
        let mut inserted = grouped.clone();
        inserted.insert_rack_preset(1, &preset).unwrap();
        assert_eq!(label(&grouped, &inserted), "Insert rack");
        let mut keys = Project::new("Keys", Tempo::default());
        keys.tracks.push(Track::new(1, "Keys", TrackKind::Midi));
        let before = keys.clone();
        keys.create_instrument_rack(1).unwrap();
        assert_eq!(label(&before, &keys), "Add instrument rack");
    }

    #[test]
    fn a_newer_schema_file_with_unknown_rack_fields_opens_read_only() {
        let mut project = project();
        project
            .group_effects(1, &[TrackEffectRef::Builtin(10)])
            .unwrap();
        let mut value = serde_json::to_value(&project).unwrap();
        value["schema_version"] = serde_json::Value::from(crate::CURRENT_SCHEMA_VERSION + 1);
        let rack = &mut value["tracks"][0]["racks"][0];
        rack["future_rack_field"] = true.into();
        rack["chains"][0]["future_chain_field"] = 1.into();
        rack["macros"][0]["future_macro_field"] = 1.into();
        let loaded = crate::load_project_bytes(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(loaded.read_only.is_some());
        assert_eq!(loaded.project.tracks[0].racks.len(), 1);
    }

    #[test]
    fn a_damaged_rack_refuses_the_project_with_a_plain_message() {
        let mut project = project();
        project
            .group_effects(1, &[TrackEffectRef::Builtin(10)])
            .unwrap();
        project.tracks[0].device_chain = None;
        let bytes = serde_json::to_vec(&project).unwrap();
        let error = crate::load_project_bytes(&bytes).expect_err("must refuse");
        assert!(error.contains("damaged device rack"), "{error}");
    }

    #[test]
    fn rack_native_ids_are_global_and_instrument_positions_are_exclusive() {
        let mut project = project();
        let uid = project
            .group_effects(1, &[TrackEffectRef::Builtin(10)])
            .unwrap();
        let mut other = Track::new(2, "Other track", TrackKind::Audio);
        other.effects.push(effect(uid));
        other.live_inserts.push(insert(11));
        project.tracks.push(other);
        assert!(project.validate_racks().is_err());
        project.tracks[1].effects.clear();
        // Existing external insert IDs stay track-local.
        project.validate_racks().unwrap();

        let mut rack = DeviceRack::new(40, 41, RackKind::Instrument);
        rack.chains[0].instrument = Some(RackInstrument::Sine);
        let mut track = Track::new(3, "Keys", TrackKind::Midi);
        track.instrument = Some(BuiltinInstrument::new("SoundFont.sf2", "Grand"));
        track.racks.push(rack);
        track.device_chain = Some(crate::TrackDeviceChain {
            instrument_rack: Some(40),
            ..Default::default()
        });
        assert!(track.validate_racks().is_err());
        track.instrument = None;
        track.validate_racks().unwrap();
    }

    #[test]
    fn copied_track_remaps_local_rack_targets_and_lanes() {
        let mut project = project();
        let uid = project
            .group_effects(1, &[TrackEffectRef::Plugin(11)])
            .unwrap();
        project.tracks[0].racks[0].macros[0]
            .mappings
            .push(MacroMapping {
                target: MacroTarget::Plugin { uid: 11, param: 31 },
                min: 0.0,
                max: 1.0,
            });
        let mut copy = project.tracks[0].clone();
        project.rekey_copied_devices(&mut copy);
        copy.validate_racks().unwrap();
        let rack = &copy.racks[0];
        assert_ne!(rack.uid, uid);
        let RackDevice::Plugin(plugin) = &rack.chains[0].devices[0] else {
            panic!("expected plug-in");
        };
        assert_ne!(plugin.uid, 11);
        assert_eq!(
            rack.macros[0].mappings[0].target,
            MacroTarget::Plugin {
                uid: plugin.uid,
                param: 31
            }
        );
        assert_eq!(
            copy.automation[0].target,
            AutomationTarget::PluginParam {
                insert_uid: plugin.uid,
                param_id: 31
            }
        );
    }

    fn cutoff(uid: u64) -> MacroMapping {
        MacroMapping {
            target: MacroTarget::Native {
                uid,
                param: crate::params::EffectParam::Cutoff as u16,
            },
            min: 0.0,
            max: 1.0,
        }
    }

    /// Track 1 holds rack 10. Chain 11: filters 12 and 13. Chain 14: rack 15
    /// with filter 17. Macros 1 and 2 move 12 and 13; macro 4 moves macro 1 of
    /// rack 15, which moves 17.
    fn parts_project() -> Project {
        let mut project = Project::new("Parts", Tempo::default());
        let mut track = Track::new(1, "Audio", TrackKind::Audio);
        let mut rack = DeviceRack::new(10, 11, RackKind::Audio);
        for uid in [12, 13] {
            rack.chains[0]
                .devices
                .push(RackDevice::Builtin(Box::new(effect(uid))));
        }
        let mut inner = DeviceRack::new(15, 16, RackKind::Audio);
        inner.chains[0]
            .devices
            .push(RackDevice::Builtin(Box::new(effect(17))));
        inner.macros[0].mappings.push(cutoff(17));
        let mut second = RackChain::new(14);
        second.name = "Chain 2".into();
        second.devices.push(RackDevice::Rack(Box::new(inner)));
        rack.chains.push(second);
        rack.macros[0].mappings.push(cutoff(12));
        rack.macros[1].mappings.push(cutoff(13));
        rack.macros[3].mappings.push(MacroMapping {
            target: MacroTarget::Native { uid: 15, param: 0 },
            min: 0.0,
            max: 1.0,
        });
        track.device_chain = Some(crate::TrackDeviceChain {
            effects: vec![TrackEffectRef::Rack(10)],
            ..Default::default()
        });
        track.racks.push(rack);
        project.tracks.push(track);
        project.validate_racks().unwrap();
        project
    }

    fn without(project: &Project, part: RackPart) -> DeviceRack {
        let track = project.without_rack_part(1, part).unwrap();
        let mut after = project.clone();
        after.tracks[0] = track;
        after.validate_racks().unwrap();
        after.tracks.remove(0).racks.remove(0)
    }

    #[test]
    fn removing_a_chain_device_takes_its_macro_mappings_along() {
        let project = parts_project();
        let before = project.tracks[0].racks[0].clone();
        let rack = without(&project, RackPart::Device(12));
        let left = |rack: &DeviceRack| -> Vec<u64> {
            let devices = rack.chains[0].devices.iter();
            devices.map(RackDevice::uid).collect()
        };
        assert_eq!(left(&rack), [13]);
        assert!(rack.macros[0].mappings.is_empty());
        assert_eq!(rack.macros[1..], before.macros[1..]);
        assert_eq!(rack.chains[1], before.chains[1]);
        assert_eq!(project.tracks[0].racks[0], before, "only a copy changes");
    }

    #[test]
    fn a_rack_inside_takes_the_outer_mappings_to_it_along() {
        let project = parts_project();
        let before = project.tracks[0].racks[0].clone();
        let rack = without(&project, RackPart::Device(15));
        assert!(rack.chains[1].devices.is_empty());
        assert!(rack.macros[3].mappings.is_empty());
        assert_eq!(rack.macros[..3], before.macros[..3]);
        assert_eq!(rack.chains[0], before.chains[0]);
    }

    #[test]
    fn a_chain_goes_with_all_that_is_in_it_and_the_last_chain_stays() {
        let project = parts_project();
        let before = project.tracks[0].racks[0].clone();
        let rack = without(&project, RackPart::Chain(11));
        assert_eq!(rack.chains, [before.chains[1].clone()]);
        assert!(rack.macros[0].mappings.is_empty() && rack.macros[1].mappings.is_empty());
        assert_eq!(rack.macros[3], before.macros[3]);

        let mut one = project.clone();
        one.tracks[0] = project.without_rack_part(1, RackPart::Chain(11)).unwrap();
        assert_eq!(
            one.without_rack_part(1, RackPart::Chain(14)),
            Err(LAST_RACK_CHAIN)
        );
        assert!(project.without_rack_part(1, RackPart::Chain(99)).is_err());
        assert!(project.without_rack_part(1, RackPart::Device(17)).is_err());
    }

    #[test]
    fn a_chain_instrument_leaves_the_sine() {
        let mut project = Project::new("Synths", Tempo::default());
        project.tracks.push(Track::new(1, "Keys", TrackKind::Midi));
        let uid = project.create_instrument_rack(1).unwrap();
        let chain = project.tracks[0].racks[0].chains[0].uid;
        assert!(
            project
                .without_rack_part(1, RackPart::Instrument(chain))
                .is_err(),
            "the sine is no instrument to remove"
        );
        let piano = BuiltinInstrument::native(crate::instruments::PNO1_BANK, "Grand", vec![0.5]);
        let piano_uid = piano.uid;
        project
            .edit_rack(1, uid, |rack| {
                rack.chains[0].instrument = Some(RackInstrument::Native(Box::new(piano)));
                rack.macros[0].mappings.push(MacroMapping {
                    target: MacroTarget::Native {
                        uid: piano_uid,
                        param: 0,
                    },
                    min: 0.0,
                    max: 1.0,
                });
                Ok(())
            })
            .unwrap();
        let rack = without(&project, RackPart::Instrument(chain));
        assert_eq!(rack.chains[0].instrument, Some(RackInstrument::Sine));
        assert!(rack.macros[0].mappings.is_empty());
    }

    #[test]
    fn a_frozen_track_keeps_its_rack() {
        let mut project = parts_project();
        project.tracks[0].frozen = Some(crate::FrozenRender {
            path: "frozen.wav".into(),
            frames: 100,
        });
        assert!(project.without_rack_part(1, RackPart::Device(12)).is_err());
    }
}
