// SPDX-License-Identifier: GPL-3.0-or-later
use super::instrument_rack::{MidiRackRoute, MidiRackZone};
use super::{AudioGraph, GraphBuilder, NodeKind, NodeSpec, Source};
use crate::arrangement_schedule::AutomationSpan;
use daw_core::device_rack::{
    DeviceRack, MacroMapping, MacroTarget, RackChain, RackDevice, RackInstrument, RackKind,
    SELECTOR_PARAM,
};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Internal nodes are derived from the owning graph node and saved IDs.
/// The builder's duplicate-ID check is still the final collision guard.
fn rack_node(owner: u32, uid: u64, role: NodeRole) -> u32 {
    let mut hasher = DefaultHasher::new();
    (owner, uid, role).hash(&mut hasher);
    // Keep out of the application's track, monitor, and hardware node IDs.
    0x8000_0000 | (hasher.finish() as u32 & 0x7fff_ffff)
}

#[derive(Hash)]
enum NodeRole {
    Unit,
    Branch,
    Sum,
    Instrument,
    InstrumentPreFx,
}

/// The location of each prepared insert, for existing automation and
/// external sidechain routing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RackInsertNode {
    pub node: u32,
    pub device: u64,
    pub plugin: bool,
}

pub struct PreparedRack {
    pub output: u32,
    pub insert_nodes: Vec<RackInsertNode>,
}

impl GraphBuilder {
    /// Stable graph address of an effect in an expanded rack chain.
    pub fn rack_insert_node(owner: u32, uid: u64) -> u32 {
        rack_node(owner, uid, NodeRole::Unit)
    }

    pub fn rack_instrument_pre_fx_node(owner: u32, uid: u64) -> u32 {
        rack_node(owner, uid, NodeRole::InstrumentPreFx)
    }

    /// Expand an audio rack into the existing routing graph. Every branch
    /// stays connected through PDC even when its current contribution is zero.
    /// The caller prepares each effect with its existing live or offline path.
    pub fn add_audio_rack(
        &mut self,
        owner: u32,
        input: u32,
        rack: &DeviceRack,
        prepare: &mut impl FnMut(&RackDevice, u32) -> Result<NodeSpec, String>,
    ) -> Result<PreparedRack, String> {
        rack.validate().map_err(str::to_owned)?;
        let mut pending = RackNodes::default();
        let output = pending.compile_audio(owner, input, rack, prepare)?;
        self.add_prepared_rack(owner, rack, output, pending)
    }

    /// Expand every instrument and audio-effect branch using one performance
    /// lane. Key/velocity zones are intersected for nested instruments.
    pub fn add_instrument_rack(
        &mut self,
        input: u32,
        rack: &DeviceRack,
        prepare_instrument: &mut impl FnMut(&RackInstrument, u32) -> Result<NodeSpec, String>,
        prepare_effect: &mut impl FnMut(&RackDevice, u32) -> Result<NodeSpec, String>,
    ) -> Result<PreparedRack, String> {
        rack.validate().map_err(str::to_owned)?;
        if !self
            .nodes
            .iter()
            .any(|node| node.id == input && matches!(node.source, Source::RackMidi(_)))
        {
            return Err("instrument rack needs a MIDI rack input node".into());
        }
        let mut pending = RackNodes::default();
        let output = pending.compile_instrument(
            input,
            rack,
            MidiRackZone::default(),
            prepare_instrument,
            prepare_effect,
        )?;
        self.add_prepared_rack(input, rack, output, pending)
    }

    /// Apply the Session performance lane's gate after the rack and track inserts.
    pub fn gate_with_midi_rack(&mut self, input: u32, output: u32) -> &mut Self {
        self.midi_rack_routes
            .push((input, output, MidiRackRoute::Gate));
        self
    }

    fn add_prepared_rack(
        &mut self,
        owner: u32,
        rack: &DeviceRack,
        output: u32,
        pending: RackNodes,
    ) -> Result<PreparedRack, String> {
        if pending.nodes.len() + self.nodes.len() > super::MAX_NODES {
            return Err("device rack exceeds the audio graph node budget".into());
        }
        let mut ids: HashSet<_> = self.nodes.iter().map(|node| node.id).collect();
        if pending.nodes.iter().any(|node| !ids.insert(node.id)) {
            return Err("device rack node identity collides with an existing node".into());
        }
        for node in pending.nodes {
            self.add_node(node);
        }
        for (from, to) in pending.routes {
            self.route(from, to, 1.0);
        }
        self.rack_selectors.extend(pending.selectors);
        self.midi_rack_routes.extend(pending.midi_routes);
        register_macros(&mut self.rack_macros, owner, rack, &pending.insert_nodes);
        Ok(PreparedRack {
            output,
            insert_nodes: pending.insert_nodes,
        })
    }
}

fn register_macros(
    registrations: &mut Vec<CompiledMacro>,
    owner: u32,
    rack: &DeviceRack,
    insert_nodes: &[RackInsertNode],
) {
    for nested in rack.nested_racks() {
        register_macros(registrations, owner, nested, insert_nodes);
    }
    let is_selector = |uid| uid == rack.uid || rack.nested_racks().any(|nested| nested.uid == uid);
    for (param, control) in rack.macros.iter().enumerate() {
        let destinations = rack
            .macro_destinations(param as u16)
            .into_iter()
            .filter_map(|mapping| {
                let (uid, plugin) = match mapping.target {
                    MacroTarget::Native { uid, param }
                        if param == SELECTOR_PARAM && is_selector(uid) =>
                    {
                        return Some(MacroDestination::Selector { rack: uid, mapping });
                    }
                    MacroTarget::Native { uid, .. } => (uid, false),
                    MacroTarget::Plugin { uid, .. } => (uid, true),
                };
                let insert = insert_nodes
                    .iter()
                    .find(|insert| insert.device == uid && insert.plugin == plugin)?;
                Some(MacroDestination::Insert {
                    node: insert.node,
                    mapping,
                })
            })
            .collect::<Vec<_>>();
        if !destinations.is_empty() {
            registrations.push(CompiledMacro {
                owner,
                device: rack.uid,
                param: param as u16,
                value: RackControlValue::new(control.value),
                destinations,
            });
        }
    }
}

pub(super) struct CompiledMacro {
    owner: u32,
    device: u64,
    param: u16,
    value: RackControlValue,
    destinations: Vec<MacroDestination>,
}

#[derive(Clone, Copy)]
enum MacroDestination {
    Insert { node: u32, mapping: MacroMapping },
    Selector { rack: u64, mapping: MacroMapping },
}

impl MacroDestination {
    fn apply(
        self,
        nodes: &mut [NodeSpec],
        edges: &mut [super::Edge],
        owner: u32,
        change: MacroChange,
    ) {
        match self {
            Self::Insert { node, mapping } => {
                let Some(spec) = nodes.iter_mut().find(|spec| spec.id == node) else {
                    return;
                };
                match (mapping.target, change) {
                    (MacroTarget::Native { uid, param }, MacroChange::Value(value, frames)) => {
                        if let Source::SoundFont { instrument } = &mut spec.source {
                            instrument.automate_native_parameter(
                                uid,
                                param,
                                mapping.map(value),
                                frames,
                            );
                        }
                        spec.effects
                            .automate_native_effect(uid, param, mapping.map(value), frames);
                    }
                    (MacroTarget::Plugin { uid, param }, MacroChange::Value(value, frames)) => {
                        spec.effects.mark_session_plugin_automation(uid);
                        spec.effects
                            .plugin_param(uid, param, mapping.map(value), frames);
                    }
                    (MacroTarget::Native { uid, param }, MacroChange::Curve(span)) => {
                        let span = span.map_endpoints(|value| mapping.map(value));
                        if let Source::SoundFont { instrument } = &mut spec.source {
                            instrument.curve_native_parameter(uid, param, span);
                        }
                        spec.effects.curve_native_parameter(uid, param, span);
                    }
                    (MacroTarget::Plugin { uid, param }, MacroChange::Curve(span)) => {
                        spec.effects.mark_session_plugin_automation(uid);
                        spec.effects.curve_plugin_parameter(
                            uid,
                            param,
                            span.map_endpoints(|value| mapping.map(value)),
                        );
                    }
                }
            }
            Self::Selector { rack, mapping } => {
                for edge in edges {
                    if let Some(selector) = &mut edge.rack_selector
                        && (selector.owner, selector.rack) == (owner, rack)
                    {
                        selector.set(change.map(mapping));
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum MacroChange {
    Value(f32, u32),
    Curve(AutomationSpan),
}

#[derive(Clone, Copy)]
enum RackControlUpdate {
    Manual(f32),
    Automation(MacroChange),
    Restore,
}

#[derive(Debug)]
struct RackControlValue {
    manual: f32,
    automated: bool,
}

impl RackControlValue {
    fn new(manual: f32) -> Self {
        Self {
            manual,
            automated: false,
        }
    }

    fn update(&mut self, update: RackControlUpdate) -> Option<MacroChange> {
        match update {
            RackControlUpdate::Manual(value) => self.manual = value,
            RackControlUpdate::Automation(change) => {
                self.automated = true;
                return Some(change);
            }
            RackControlUpdate::Restore => self.automated = false,
        }
        (!self.automated).then_some(MacroChange::Value(self.manual, 0))
    }
}

impl MacroChange {
    fn map(self, mapping: MacroMapping) -> Self {
        match self {
            Self::Value(value, frames) => Self::Value(mapping.map(value), frames),
            Self::Curve(span) => Self::Curve(span.map_endpoints(|value| mapping.map(value))),
        }
    }
}

#[derive(Debug)]
pub(super) struct RackSelector {
    owner: u32,
    rack: u64,
    value: RackControlValue,
    current: f32,
    target: f32,
    ramp_step: f32,
    remaining: u32,
    curve: Option<AutomationSpan>,
    zone: [u8; 2],
}

impl RackSelector {
    fn new(owner: u32, rack: &DeviceRack, zone: [u8; 2]) -> Self {
        let saved = f32::from(rack.selector) / 127.0;
        Self {
            owner,
            rack: rack.uid,
            value: RackControlValue::new(saved),
            current: saved,
            target: saved,
            ramp_step: 0.0,
            remaining: 0,
            curve: None,
            zone,
        }
    }

    fn update(&mut self, update: RackControlUpdate) {
        if let Some(change) = self.value.update(update) {
            self.set(change);
        }
    }

    fn set(&mut self, change: MacroChange) {
        match change {
            MacroChange::Value(value, frames) => {
                let value = value.clamp(0.0, 1.0);
                self.curve = None;
                self.target = value;
                self.remaining = frames;
                if frames == 0 {
                    self.current = value;
                } else {
                    self.ramp_step = (value - self.current) / frames as f32;
                }
            }
            MacroChange::Curve(span) => {
                self.curve = Some(span);
                self.remaining = 0;
            }
        }
    }

    #[inline]
    pub(super) fn selected(&mut self) -> bool {
        if let Some(span) = &mut self.curve {
            self.current = span.next();
        }
        let value = self.current;
        if self.remaining != 0 {
            self.remaining -= 1;
            self.current = if self.remaining == 0 {
                self.target
            } else {
                value + self.ramp_step
            };
        }
        let step = (value * 127.0).round() as u8;
        (self.zone[0]..=self.zone[1]).contains(&step)
    }
}

impl AudioGraph {
    pub(super) fn restore_rack_values(&mut self) {
        for edge in &mut self.edges {
            if let Some(selector) = &mut edge.rack_selector {
                selector.update(RackControlUpdate::Restore);
            }
        }
        // Registrations are children-first so a parent binding takes precedence.
        for control in &mut self.rack_macros {
            control.update(&mut self.nodes, &mut self.edges, RackControlUpdate::Restore);
        }
    }

    pub(crate) fn set_manual_rack_control(
        &mut self,
        node: u32,
        device: u64,
        param: u16,
        value: f32,
    ) {
        if value.is_finite() {
            self.apply_rack_change(
                node,
                device,
                param,
                RackControlUpdate::Manual(value.clamp(0.0, 1.0)),
            );
        }
    }

    pub(super) fn release_rack_control(&mut self, node: u32, device: u64, param: u16) -> bool {
        self.apply_rack_change(node, device, param, RackControlUpdate::Restore)
    }

    pub(super) fn set_rack_macro(
        &mut self,
        node: u32,
        device: u64,
        param: u16,
        value: f32,
        frames: u32,
    ) -> bool {
        value.is_finite()
            && self.apply_rack_change(
                node,
                device,
                param,
                RackControlUpdate::Automation(MacroChange::Value(value, frames)),
            )
    }

    pub(super) fn curve_rack_macro(
        &mut self,
        node: u32,
        device: u64,
        param: u16,
        span: AutomationSpan,
    ) -> bool {
        self.apply_rack_change(
            node,
            device,
            param,
            RackControlUpdate::Automation(MacroChange::Curve(span)),
        )
    }

    fn apply_rack_change(
        &mut self,
        node: u32,
        device: u64,
        param: u16,
        update: RackControlUpdate,
    ) -> bool {
        if param == SELECTOR_PARAM {
            let mut found = false;
            for edge in &mut self.edges {
                if let Some(selector) = &mut edge.rack_selector
                    && (selector.owner, selector.rack) == (node, device)
                {
                    selector.update(update);
                    found = true;
                }
            }
            if found {
                return true;
            }
        }
        let Some(control) = self
            .rack_macros
            .iter_mut()
            .find(|route| (route.owner, route.device, route.param) == (node, device, param))
        else {
            return false;
        };
        control.update(&mut self.nodes, &mut self.edges, update);
        true
    }
}

impl CompiledMacro {
    pub(super) fn owns_plugin_parameter(&self, node: u32, insert: u64, param: u32) -> bool {
        self.destinations
            .iter()
            .any(|destination| match destination {
                MacroDestination::Insert {
                    node: destination,
                    mapping,
                } => {
                    *destination == node
                        && mapping.target == MacroTarget::Plugin { uid: insert, param }
                }
                MacroDestination::Selector { .. } => false,
            })
    }

    fn update(
        &mut self,
        nodes: &mut [NodeSpec],
        edges: &mut [super::Edge],
        update: RackControlUpdate,
    ) {
        if let Some(change) = self.value.update(update) {
            for destination in &self.destinations {
                destination.apply(nodes, edges, self.owner, change);
            }
        }
    }
}

#[derive(Default)]
struct RackNodes {
    nodes: Vec<NodeSpec>,
    routes: Vec<(u32, u32)>,
    insert_nodes: Vec<RackInsertNode>,
    selectors: Vec<(u32, u32, RackSelector)>,
    midi_routes: Vec<(u32, u32, MidiRackRoute)>,
}

impl RackNodes {
    fn compile_audio(
        &mut self,
        owner: u32,
        input: u32,
        rack: &DeviceRack,
        prepare: &mut impl FnMut(&RackDevice, u32) -> Result<NodeSpec, String>,
    ) -> Result<u32, String> {
        if rack.kind != RackKind::Audio {
            return Err("audio rack expansion requires an audio rack".into());
        }
        let sum = rack_node(owner, rack.uid, NodeRole::Sum);
        let any_solo = rack.chains.iter().any(|chain| chain.solo);
        for chain in &rack.chains {
            let last = self.compile_effects(owner, input, &chain.devices, prepare)?;
            self.add_branch(owner, rack, chain, last, sum, any_solo);
        }
        self.nodes.push(NodeSpec::returns(sum));
        Ok(sum)
    }

    fn compile_instrument(
        &mut self,
        owner: u32,
        rack: &DeviceRack,
        zone: MidiRackZone,
        prepare_instrument: &mut impl FnMut(&RackInstrument, u32) -> Result<NodeSpec, String>,
        prepare_effect: &mut impl FnMut(&RackDevice, u32) -> Result<NodeSpec, String>,
    ) -> Result<u32, String> {
        if rack.kind != RackKind::Instrument {
            return Err("instrument rack expansion requires an instrument rack".into());
        }
        let sum = rack_node(owner, rack.uid, NodeRole::Sum);
        let any_solo = rack.chains.iter().any(|chain| chain.solo);
        for chain in &rack.chains {
            let zone = zone.with_chain(chain);
            let instrument = chain
                .instrument
                .as_ref()
                .expect("validated instrument rack");
            let source = if let RackInstrument::Rack(nested) = instrument {
                self.compile_instrument(owner, nested, zone, prepare_instrument, prepare_effect)?
            } else {
                let (uid, plugin) = match instrument {
                    RackInstrument::Native(device) if device.uid != 0 => (Some(device.uid), false),
                    RackInstrument::Plugin(device) => (Some(device.uid), true),
                    _ => (None, false),
                };
                let id = uid.map_or_else(
                    || rack_node(owner, chain.uid, NodeRole::Instrument),
                    |uid| rack_node(owner, uid, NodeRole::Unit),
                );
                let mut node = prepare_instrument(instrument, id)?;
                if matches!(node.source, Source::RackMidi(_))
                    || node.session.is_some()
                    || node.midi_fx.is_some()
                {
                    return Err("instrument branches share the rack's MIDI source".into());
                }
                node.kind = NodeKind::MidiTrack;
                node.id = id;
                self.nodes.push(node);
                self.midi_routes
                    .push((owner, id, MidiRackRoute::Instrument(zone)));
                if let Some(device) = uid {
                    self.insert_nodes.push(RackInsertNode {
                        node: id,
                        device,
                        plugin,
                    });
                }
                id
            };
            let last = self.compile_effects(owner, source, &chain.devices, prepare_effect)?;
            self.add_branch(owner, rack, chain, last, sum, any_solo);
        }
        self.nodes.push(NodeSpec::returns(sum));
        Ok(sum)
    }

    fn compile_effects(
        &mut self,
        owner: u32,
        mut last: u32,
        devices: &[RackDevice],
        prepare: &mut impl FnMut(&RackDevice, u32) -> Result<NodeSpec, String>,
    ) -> Result<u32, String> {
        for device in devices {
            let (uid, plugin) = match device {
                RackDevice::Builtin(effect) => (effect.uid, false),
                RackDevice::Plugin(plugin) => (plugin.uid, true),
                RackDevice::Rack(nested) => {
                    last = self.compile_audio(owner, last, nested, prepare)?;
                    continue;
                }
            };
            let node = rack_node(owner, uid, NodeRole::Unit);
            let mut spec = prepare(device, node)?;
            spec.id = node;
            self.nodes.push(spec);
            self.routes.push((last, node));
            self.insert_nodes.push(RackInsertNode {
                node,
                device: uid,
                plugin,
            });
            last = node;
        }
        Ok(last)
    }

    fn add_branch(
        &mut self,
        owner: u32,
        rack: &DeviceRack,
        chain: &RackChain,
        last: u32,
        sum: u32,
        any_solo: bool,
    ) {
        let branch = rack_node(owner, chain.uid, NodeRole::Branch);
        let mut spec = NodeSpec::returns(branch);
        spec.gain = if !chain.mute && (!any_solo || chain.solo) {
            chain.volume
        } else {
            0.0
        };
        spec.pan = chain.pan;
        self.nodes.push(spec);
        self.routes.push((last, branch));
        self.routes.push((branch, sum));
        self.selectors.push((
            branch,
            sum,
            RackSelector::new(owner, rack, chain.selector_zone.unwrap_or([0, 127])),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Source, StereoFrame};
    use daw_core::device_rack::{RackChain, RackMacro};
    use daw_core::{BuiltinEffect, BuiltinEffectKind};

    fn branch(uid: u64) -> RackChain {
        RackChain {
            uid,
            name: format!("Chain {uid}"),
            volume: 0.5,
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

    fn two_branches() -> DeviceRack {
        DeviceRack {
            uid: 3,
            kind: RackKind::Audio,
            selector: 0,
            chains: vec![branch(4), branch(5)],
            macros: Default::default(),
        }
    }

    #[test]
    fn nested_reversed_macro_uses_the_normal_automation_curve() {
        use crate::arrangement_schedule::{ArrangementAction, AutomationCurve, AutomationParam};
        use daw_core::AutomationSegment;
        use daw_core::params::{EffectParam, effect_param_info};
        let parameter = EffectParam::UtilityGain as u16;
        let info = effect_param_info(BuiltinEffectKind::Utility, parameter).unwrap();
        let lower = info.normalize(-12.0);
        let upper = info.normalize(0.0);
        let mut rack = two_branches();
        rack.chains.pop();
        rack.chains[0].volume = 1.0;
        let mut inner_branch = branch(7);
        inner_branch.volume = 1.0;
        let mut utility = BuiltinEffect::new(BuiltinEffectKind::Utility);
        utility.uid = 8;
        inner_branch
            .devices
            .push(RackDevice::Builtin(Box::new(utility)));
        let mut nested = DeviceRack {
            uid: 6,
            kind: RackKind::Audio,
            selector: 0,
            chains: vec![inner_branch],
            macros: Default::default(),
        };
        nested.macros[0].mappings.push(MacroMapping {
            target: MacroTarget::Native {
                uid: 8,
                param: parameter,
            },
            min: lower,
            max: upper,
        });
        rack.macros[0].mappings.push(MacroMapping {
            target: MacroTarget::Native { uid: 6, param: 0 },
            min: 1.0,
            max: 0.0,
        });
        rack.chains[0]
            .devices
            .push(RackDevice::Rack(Box::new(nested)));

        let test_signal = vec![
            StereoFrame {
                left: 0.25,
                right: -0.5
            };
            64
        ]
        .into();
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::audio(
            1,
            Source::Samples {
                frames: test_signal,
                start_frame: 0,
            },
        ));
        let prepared = builder
            .add_audio_rack(1, 1, &rack, &mut |device, id| {
                let RackDevice::Builtin(effect) = device else {
                    unreachable!()
                };
                let mut node = NodeSpec::returns(id);
                node.effects =
                    crate::effects::EffectRack::prepare(std::slice::from_ref(effect), 48_000);
                Ok(node)
            })
            .unwrap();
        builder
            .add_node(NodeSpec::master(2))
            .route(prepared.output, 2, 1.0);
        let mut graph = builder.build().unwrap();
        let bend = AutomationSegment::Curve {
            bend: 0.6.try_into().unwrap(),
        };
        let curve = AutomationCurve {
            node: 1,
            param: AutomationParam::NativeEffect {
                device: rack.uid,
                param: 0,
            },
            points: vec![(0, 0.0), (32, 1.0)],
            segments: vec![bend],
        };
        let mut at = None;
        curve.chase(8, |action| {
            if let ArrangementAction::Curve { span, .. } = action {
                at = Some(span);
            }
        });
        let mut output = [StereoFrame::ZERO; 24];
        assert_no_alloc::assert_no_alloc(|| {
            graph.automate_native_effect(1, rack.uid, 0, 0.0, 0);
            assert!((graph.render_frame(0).left - 0.25).abs() < 1e-6);
            graph.automate_native_effect(1, rack.uid, 0, 1.0, 0);
            assert!((graph.render_frame(1).left - 0.25 * 10_f32.powf(-12.0 / 20.0)).abs() < 1e-6);
            graph.curve_native_parameter(1, rack.uid, 0, at.unwrap());
            graph.render_block(8, &mut output);
        });
        for (frame, sample) in (8_u64..).zip(output) {
            let target = upper + curve.value_at(frame).unwrap() * (lower - upper);
            let expected = 0.25 * 10_f32.powf(info.denormalize(target) / 20.0);
            assert!(
                (sample.left - expected).abs() < 1e-6,
                "frame {frame}: {sample:?} != {expected}"
            );
        }
    }

    #[test]
    fn selector_macro_chases_and_restores_its_saved_value() {
        let signal = StereoFrame {
            left: 0.125,
            right: -0.25,
        };
        let mut rack = two_branches();
        rack.chains[0].volume = 0.5;
        rack.chains[0].selector_zone = Some([0, 63]);
        rack.chains[1].volume = 2.0;
        rack.chains[1].selector_zone = Some([64, 127]);
        rack.macros[0].value = 1.0;
        rack.macros[0].mappings.push(MacroMapping {
            target: MacroTarget::Native {
                uid: rack.uid,
                param: SELECTOR_PARAM,
            },
            min: 0.0,
            max: 1.0,
        });
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::audio(
            1,
            Source::Samples {
                frames: vec![signal; 16].into(),
                start_frame: 0,
            },
        ));
        let prepared = builder
            .add_audio_rack(1, 1, &rack, &mut |_, _| unreachable!())
            .unwrap();
        builder
            .add_node(NodeSpec::master(2))
            .route(prepared.output, 2, 1.0);
        let mut graph = builder.build().unwrap();
        assert_no_alloc::assert_no_alloc(|| {
            assert_eq!(graph.render_frame(0), signal.scaled(2.0));
            graph.automate_native_effect(1, rack.uid, 0, 0.0, 4);
            let mut output = [StereoFrame::ZERO; 5];
            graph.render_block(1, &mut output);
            assert_eq!(
                output,
                [
                    signal.scaled(2.0),
                    signal.scaled(2.0),
                    signal.scaled(2.0),
                    signal.scaled(0.5),
                    signal.scaled(0.5)
                ]
            );
            graph.clear_native_effect_automation();
            assert_eq!(graph.render_frame(8), signal.scaled(2.0));

            // A hardware move during the envelope is the new manual value.
            graph.automate_native_effect(1, rack.uid, 0, 0.0, 0);
            graph.set_manual_rack_control(1, rack.uid, 0, 0.7);
            assert_eq!(graph.render_frame(9), signal.scaled(0.5));
            graph.release_session_native_parameter(1, rack.uid, 0);
            assert_eq!(graph.render_frame(10), signal.scaled(2.0));
            graph.set_manual_rack_control(1, rack.uid, 0, 0.2);
            assert_eq!(graph.render_frame(11), signal.scaled(0.5));
        });
    }

    #[test]
    fn selector_switches_aligned_branches_without_a_gap_or_double_sum() {
        let dry = StereoFrame {
            left: 0.125,
            right: -0.25,
        };
        let make_graph = || {
            let mut rack = two_branches();
            rack.chains[0].volume = 1.0;
            rack.chains[0].selector_zone = Some([0, 63]);
            rack.chains[1].volume = 1.0;
            rack.chains[1].selector_zone = Some([64, 127]);
            let mut limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
            limiter.uid = 6;
            rack.chains[1]
                .devices
                .push(RackDevice::Builtin(Box::new(limiter)));
            let mut builder = GraphBuilder::new(48_000);
            builder.add_node(NodeSpec::audio(
                1,
                Source::Samples {
                    frames: vec![dry; 4096].into(),
                    start_frame: 0,
                },
            ));
            let prepared = builder
                .add_audio_rack(1, 1, &rack, &mut |device, id| {
                    let RackDevice::Builtin(effect) = device else {
                        unreachable!()
                    };
                    let mut node = NodeSpec::returns(id);
                    node.effects =
                        crate::effects::EffectRack::prepare(std::slice::from_ref(effect), 48_000);
                    Ok(node)
                })
                .unwrap();
            builder
                .add_node(NodeSpec::master(2))
                .route(prepared.output, 2, 1.0);
            builder.build().unwrap()
        };

        let mut frame = make_graph();
        let mut block = make_graph();
        let delay = frame.node_output_latency(2).unwrap();
        assert!(delay > 0);
        let mut samples = [StereoFrame::ZERO; super::super::MAX_BLOCK];
        let mut start = 0;
        for selected in [0.0, 1.0, 0.0, 1.0] {
            frame.automate_native_effect(1, 3, SELECTOR_PARAM, selected, 0);
            block.automate_native_effect(1, 3, SELECTOR_PARAM, selected, 0);
            let end = if start == 0 { delay + 64 } else { start + 64 };
            while start < end {
                let count = (end - start).min(samples.len() as u64) as usize;
                block.render_block(start, &mut samples[..count]);
                for (offset, sample) in samples[..count].iter().enumerate() {
                    let at = start + offset as u64;
                    assert_eq!(*sample, frame.render_frame(at));
                    assert_eq!(
                        *sample,
                        if at < delay { StereoFrame::ZERO } else { dry },
                        "frame {at}"
                    );
                }
                start += count as u64;
            }
        }
    }

    #[test]
    fn parallel_rack_sums_branches_and_preserves_level() {
        let mut rack = two_branches();
        let input: std::sync::Arc<[StereoFrame]> = vec![
            StereoFrame {
                left: 0.25,
                right: -0.5
            };
            64
        ]
        .into();
        for (gain, expected) in [(0.5, 1.0), (10.0_f32.powf(-6.0 / 20.0), 1.0023745)] {
            for branch in &mut rack.chains {
                branch.volume = gain;
            }
            let mut builder = GraphBuilder::new(48_000);
            builder.add_node(NodeSpec::audio(
                1,
                Source::Samples {
                    frames: input.clone(),
                    start_frame: 0,
                },
            ));
            let rack = builder
                .add_audio_rack(1, 1, &rack, &mut |_, _| unreachable!())
                .unwrap();
            builder
                .add_node(NodeSpec::master(2))
                .route(rack.output, 2, 1.0);
            let mut graph = builder.build().unwrap();
            let mut output = [StereoFrame::ZERO; 64];
            assert_no_alloc::assert_no_alloc(|| graph.render_block(0, &mut output));
            for sample in output {
                assert!((sample.left - 0.25 * expected).abs() <= 1e-7);
                assert!((sample.right + 0.5 * expected).abs() <= 1e-7);
            }
        }
    }

    #[test]
    fn nested_parallel_rack_aligns_an_actual_delayed_insert() {
        let mut rack = two_branches();
        let mut limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        limiter.uid = 8;
        let mut inner_branch = branch(7);
        inner_branch.volume = 1.0;
        inner_branch
            .devices
            .push(RackDevice::Builtin(Box::new(limiter)));
        rack.chains[1]
            .devices
            .push(RackDevice::Rack(Box::new(DeviceRack {
                uid: 6,
                kind: RackKind::Audio,
                selector: 0,
                chains: vec![inner_branch],
                macros: std::array::from_fn(|_| RackMacro::default()),
            })));
        let mut impulse = vec![StereoFrame::ZERO; 4096];
        impulse[0] = StereoFrame {
            left: 0.25,
            right: -0.125,
        };
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::audio(
            1,
            Source::Samples {
                frames: impulse.into(),
                start_frame: 0,
            },
        ));
        let prepared = builder
            .add_audio_rack(1, 1, &rack, &mut |device, id| {
                let RackDevice::Builtin(effect) = device else {
                    unreachable!()
                };
                let mut node = NodeSpec::returns(id);
                node.effects =
                    crate::effects::EffectRack::prepare(std::slice::from_ref(effect), 48_000);
                Ok(node)
            })
            .unwrap();
        builder
            .add_node(NodeSpec::master(2))
            .route(prepared.output, 2, 1.0);
        let mut graph = builder.build().unwrap();
        let latency = graph.output_latency[graph.master];
        assert!((1..4096).contains(&latency));
        let mut output = [StereoFrame::ZERO; 4096];
        assert_no_alloc::assert_no_alloc(|| graph.render_block(0, &mut output));
        assert_eq!(
            output.iter().position(|sample| sample.left != 0.0),
            Some(latency)
        );
        assert_eq!(
            output[latency],
            StereoFrame {
                left: 0.25,
                right: -0.125
            }
        );
        assert!(
            output[latency + 1..]
                .iter()
                .all(|sample| *sample == StereoFrame::ZERO)
        );
    }
}
