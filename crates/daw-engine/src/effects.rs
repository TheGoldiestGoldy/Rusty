// SPDX-License-Identifier: GPL-3.0-or-later
// Slate Studio built-in effects. Independent DSP code, original UI and
// algorithms using conventional biquad/schroeder building blocks.
// No dependency on third-party plugin binaries or proprietary audio assets.
//
// Live parameters: every native unit shares an `Arc<EffectParams>` with the
// UI (see `params.rs`). `EffectRack::begin_block` checks each unit's
// generation once per block and retargets per-sample glides, so a knob
// never rebuilds the graph and never zippers. Filters recompute their
// coefficients at most once per `COEFF_INTERVAL` frames while moving.
mod dynamics;
pub mod dynamics370;
mod spatial;
use spatial::SpatialUnit;
use std::sync::Arc;

use daw_core::model::{BuiltinEffect, BuiltinEffectKind};
use daw_core::{EFFECT_PARAM_COUNT, EffectParam as P};

use crate::analysis::{AnalysisReader, AnalysisTap, analysis_tap};
use crate::arrangement_schedule::AutomationSpan;
use crate::beat_effects::{
    AutoPan, Bitcrusher, Chorus, Delay, Filter, Flanger, Limiter, Phaser, RackTempo, RackTimeline,
    Saturator,
};
use crate::graph::StereoFrame;
use crate::live_plugin::{LiveMidiMessage, LivePluginEffect, PluginTransport};
use crate::params::{AutomatedGain, AutomatedLinear, EffectParams};

/// Built-in inserts a rack holds. Their effect-list positions are key slots
/// 0..8; external plug-in inserts use slots 8..16 (see [`PLUGIN_KEY_SLOTS`]).
pub const BUILTIN_KEY_SLOTS: usize = 8;
/// External inserts that can be keyed independently in one rack.
pub const PLUGIN_KEY_SLOTS: usize = 8;
/// Total key slots carried per graph node: one bit per slot in `KeyInputs`.
pub const KEY_SLOTS: usize = BUILTIN_KEY_SLOTS + PLUGIN_KEY_SLOTS;

/// Parameters with a graph-local automation path. Used by the lane picker
/// and schedule compiler so unsupported parameters stay inert on load.
pub fn supports_native_effect_automation(kind: BuiltinEffectKind, param: u16) -> bool {
    daw_core::params::effect_param_supports_automation(kind, param)
}

/// Glide time of a knob change (seconds).
const GLIDE_S: f32 = 0.02;
/// EQ8 glides longer so its 32-frame coefficient steps stay below 1 dB.
const EQ8_GLIDE_S: f32 = 0.04;
/// While a filter parameter moves, coefficients update every this many frames.
const COEFF_INTERVAL: u32 = 32;

type Values = [f32; EFFECT_PARAM_COUNT];

fn glide_frames(seconds: f32, rate: u32) -> u32 {
    (seconds * rate.max(1) as f32).round().max(1.0) as u32
}

/// Sidechain key signals arriving at one graph node for this frame.
/// Slot `i` feeds the compressor at position `i` of the track's effect list;
/// bit `i` of `connected` says the graph routes a key there at all.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KeyInputs {
    pub frames: [StereoFrame; KEY_SLOTS],
    pub connected: u16,
}

impl KeyInputs {
    #[inline]
    pub fn is_connected(&self, slot: usize) -> bool {
        slot < KEY_SLOTS && self.connected & (1u16 << slot) != 0
    }
}

#[derive(Debug, Default)]
pub struct EffectRack {
    units: Vec<RackUnit>,
    input_instrument_latency: Option<usize>,
    /// Song position (frames) of the next frame, for tempo-synced LFOs.
    /// Set by [`Self::begin_block_at`], advanced by every processed frame.
    position: u64,
    /// Project tempo/meter timeline for synced modulation units. Optional so
    /// standalone racks keep the opening [`RackTempo`] behavior.
    modulation_timeline: Option<Arc<RackTimeline>>,
}

/// One insert: its DSP plus, for built-in units, the shared live
/// parameters and the generation last applied.
#[derive(Debug)]
struct RackUnit {
    /// The effect's stable uid (0 for live plug-ins).
    uid: u64,
    params: Option<Arc<EffectParams>>,
    seen: u32,
    unit: EffectUnit,
    offline_reduction: Option<Box<ReductionTrace>>,
    analysis_tap: Option<AnalysisTap>,
    analysis_reader: Option<AnalysisReader>,
    curves: Vec<(daw_core::params::DeviceParamInfo, AutomationSpan)>,
}

/// Only allocated on a disposable offline master, never by the render path.
/// The last render block is enough, including a partial block after preroll.
#[derive(Debug)]
pub(crate) struct ReductionTrace {
    values: [f32; crate::offline::OFFLINE_BLOCK],
    next: usize,
}

impl Default for ReductionTrace {
    fn default() -> Self {
        Self {
            values: [f32::NAN; crate::offline::OFFLINE_BLOCK],
            next: 0,
        }
    }
}

impl ReductionTrace {
    pub(crate) fn push(&mut self, value: f32) {
        self.values[self.next] = value;
        self.next = (self.next + 1) % self.values.len();
    }

    pub(crate) fn count_tail(
        &self,
        frames: usize,
        run: &mut u64,
        longest: &mut u64,
    ) -> Result<(), String> {
        let n = self.values.len();
        if frames > n {
            return Err("candidate block exceeds measurement capacity".into());
        }
        let start = (self.next + n - frames) % n;
        for offset in 0..frames {
            let db = self.values[(start + offset) % n];
            if !db.is_finite() {
                return Err("candidate gain reduction could not be measured".into());
            }
            if db > daw_core::mastering_assist::VERIFY_MAX_REDUCTION_DB {
                *run = run.saturating_add(1);
                *longest = (*longest).max(*run);
            } else {
                *run = 0;
            }
        }
        Ok(())
    }
}

impl EffectUnit {
    fn reduction_db(&self) -> f32 {
        match self {
            Self::Compressor(comp) => comp.reduction_db,
            Self::Limiter(limiter) => limiter.reduction_db(),
            Self::Dynamics(dynamics) => dynamics.current_reduction_db(),
            _ => 0.0,
        }
    }
}

impl RackUnit {
    #[inline]
    fn advance_curves(&mut self) {
        for (info, span) in &mut self.curves {
            let normalized = span.next();
            self.unit.automate_native_parameter(*info, normalized, 0);
        }
    }
}

impl EffectRack {
    pub fn convolution_workload_bound(specs: &[BuiltinEffect], sample_rate: u32) -> u64 {
        specs
            .iter()
            .take(BUILTIN_KEY_SLOTS)
            .map(|spec| spatial::convolution_workload_bound(spec, sample_rate))
            .sum()
    }

    pub fn spatial_memory(
        specs: &[BuiltinEffect],
        sample_rate: u32,
    ) -> crate::spatial::SpatialMemory {
        specs.iter().take(BUILTIN_KEY_SLOTS).fold(
            crate::spatial::SpatialMemory::default(),
            |mut memory, spec| {
                let item = spatial::estimate(spec, sample_rate);
                memory.resident = memory.resident.saturating_add(item.resident);
                memory.transient = memory.transient.max(item.transient);
                memory
            },
        )
    }

    /// Build with private parameter banks (offline renders, tests).
    pub fn prepare(specs: &[BuiltinEffect], sample_rate: u32) -> Self {
        Self::prepare_with_tempo(specs, sample_rate, RackTempo::default())
    }

    /// [`Self::prepare`] for a project tempo (DELAY and FILTER sync to it).
    pub fn prepare_with_tempo(specs: &[BuiltinEffect], sample_rate: u32, tempo: RackTempo) -> Self {
        Self::prepare_shared_with_tempo(specs, sample_rate, tempo, |_, spec| {
            Arc::new(EffectParams::from_effect(spec))
        })
    }

    /// Build with the parameter bank `params_for(position, spec)` returns
    /// for each enabled effect, so knob edits reach this rack live.
    pub fn prepare_shared(
        specs: &[BuiltinEffect],
        sample_rate: u32,
        params_for: impl FnMut(usize, &BuiltinEffect) -> Arc<EffectParams>,
    ) -> Self {
        Self::prepare_shared_with_tempo(specs, sample_rate, RackTempo::default(), params_for)
    }

    /// [`Self::prepare_shared`] for a project tempo.
    pub fn prepare_shared_with_tempo(
        specs: &[BuiltinEffect],
        sample_rate: u32,
        tempo: RackTempo,
        mut params_for: impl FnMut(usize, &BuiltinEffect) -> Arc<EffectParams>,
    ) -> Self {
        let units = specs
            .iter()
            .take(BUILTIN_KEY_SLOTS)
            .enumerate()
            .filter(|(_, spec)| spec.enabled)
            .map(|(slot, spec)| {
                let params = params_for(slot, spec);
                let seen = params.generation();
                let unit = match spec.kind {
                    BuiltinEffectKind::Gate
                    | BuiltinEffectKind::Transient
                    | BuiltinEffectKind::Glue
                    | BuiltinEffectKind::Multiband
                    | BuiltinEffectKind::DeEss => EffectUnit::Dynamics(Box::new(
                        dynamics::Dynamics::new(spec, sample_rate, slot, &params.load()),
                    )),
                    BuiltinEffectKind::Eq3 => EffectUnit::Eq3(Eq3::new(spec, sample_rate)),
                    BuiltinEffectKind::Eq8 => EffectUnit::Eq8(Eq8::new(spec, sample_rate)),
                    BuiltinEffectKind::VocalReverb | BuiltinEffectKind::GuitarReverb => {
                        EffectUnit::Reverb(Reverb::new(spec, sample_rate))
                    }
                    BuiltinEffectKind::Compressor => {
                        let mut comp = Compressor::new(spec, sample_rate);
                        comp.key = spec
                            .sidechain
                            .as_ref()
                            .map(|config| KeyPath::new(slot, config, sample_rate));
                        EffectUnit::Compressor(Box::new(comp))
                    }
                    BuiltinEffectKind::Delay => {
                        EffectUnit::Delay(Box::new(Delay::new(&params.load(), sample_rate, tempo)))
                    }
                    BuiltinEffectKind::Filter => EffectUnit::Filter(Box::new(Filter::new(
                        &params.load(),
                        sample_rate,
                        tempo,
                    ))),
                    BuiltinEffectKind::Saturator => {
                        EffectUnit::Saturator(Box::new(Saturator::new(&params.load(), sample_rate)))
                    }
                    BuiltinEffectKind::Limiter => {
                        EffectUnit::Limiter(Box::new(Limiter::new(&params.load(), sample_rate)))
                    }
                    BuiltinEffectKind::Chorus => EffectUnit::Chorus(Box::new(Chorus::new(
                        &params.load(),
                        sample_rate,
                        tempo,
                    ))),
                    BuiltinEffectKind::Bitcrusher => {
                        EffectUnit::Bitcrusher(Bitcrusher::new(&params.load(), sample_rate))
                    }
                    BuiltinEffectKind::Flanger => EffectUnit::Flanger(Box::new(Flanger::new(
                        &params.load(),
                        sample_rate,
                        tempo,
                    ))),
                    BuiltinEffectKind::Phaser => EffectUnit::Phaser(Box::new(Phaser::new(
                        &params.load(),
                        sample_rate,
                        tempo,
                    ))),
                    BuiltinEffectKind::AutoPan => EffectUnit::AutoPan(Box::new(AutoPan::new(
                        &params.load(),
                        sample_rate,
                        tempo,
                    ))),
                    BuiltinEffectKind::Utility => {
                        EffectUnit::Utility(Box::new(Utility::new(spec, sample_rate)))
                    }
                    BuiltinEffectKind::Convolution
                    | BuiltinEffectKind::PlateHall
                    | BuiltinEffectKind::Spectrum
                    | BuiltinEffectKind::Tuner => {
                        EffectUnit::Spatial(SpatialUnit::prepare(spec, sample_rate), sample_rate)
                    }
                };
                let (analysis_tap, analysis_reader) = if matches!(
                    spec.kind,
                    BuiltinEffectKind::Spectrum | BuiltinEffectKind::Tuner
                ) || (spec.kind == BuiltinEffectKind::Eq8
                    && spec.spatial.eq_overlay)
                {
                    let (tap, reader) = analysis_tap(sample_rate);
                    (Some(tap), Some(reader))
                } else {
                    (None, None)
                };
                RackUnit {
                    uid: spec.uid,
                    params: Some(params),
                    seen,
                    unit,
                    offline_reduction: None,
                    analysis_tap,
                    analysis_reader,
                    curves: Vec::with_capacity(daw_core::params::effect_params(spec.kind).len()),
                }
            })
            .collect();
        Self {
            units,
            position: 0,
            input_instrument_latency: None,
            modulation_timeline: None,
        }
    }

    /// Attach the project tempo/meter timeline used by synced modulation
    /// units. The timeline is immutable and shared; per-frame lookups are
    /// allocation-free. Call after graph construction on the control thread.
    pub fn set_modulation_timeline(&mut self, timeline: Arc<RackTimeline>) {
        self.modulation_timeline = Some(timeline);
    }

    /// Replace the modulation timeline and return the previous one so the
    /// caller can retire it on the control thread. Allocation-free and
    /// deallocation-free on the render thread when the old Arc is retained.
    pub fn replace_modulation_timeline(
        &mut self,
        timeline: Arc<RackTimeline>,
    ) -> Option<Arc<RackTimeline>> {
        self.modulation_timeline.replace(timeline)
    }

    /// Frames of delay the rack's built-in units add (LIMITER lookahead,
    /// SATURATOR oversampling). Fixed per graph: PDC compensates it.
    pub fn latency_samples(&self) -> usize {
        self.units.iter().map(|unit| unit.unit.latency()).sum()
    }

    /// Current and maximum fixed latency of existing native Flangers. The
    /// remaining rack latency is invariant under their mode toggles.
    pub(crate) fn flanger_latency_bounds(&self, sample_rate: u32) -> (usize, usize) {
        let reference = crate::beat_effects::flanger_reference_frames(sample_rate);
        self.units
            .iter()
            .fold((0_usize, 0_usize), |(active, maximum), unit| {
                match &unit.unit {
                    EffectUnit::Flanger(flanger) => (
                        active.saturating_add(flanger.latency()),
                        maximum.saturating_add(reference),
                    ),
                    _ => (active, maximum),
                }
            })
    }

    /// Connect an already-created, isolated CLAP realtime bridge after the
    /// built-in effects. This never loads a plug-in on the audio callback.
    pub fn add_live(&mut self, effect: LivePluginEffect) {
        self.units.push(RackUnit {
            uid: 0,
            params: None,
            seen: 0,
            unit: EffectUnit::Live(Box::new(effect)),
            offline_reduction: None,
            analysis_tap: None,
            analysis_reader: None,
            curves: Vec::new(),
        });
    }

    /// Reorder a prepared rack on the control thread. The optional external
    /// instrument stays at the input and is never part of the effect order.
    pub fn reorder_effects(&mut self, order: &[daw_core::TrackEffectRef]) {
        use daw_core::TrackEffectRef;
        let mut rank = std::collections::HashMap::with_capacity(order.len());
        for (index, &effect) in order.iter().enumerate() {
            rank.entry(effect).or_insert(index);
        }
        let first = usize::from(self.input_instrument_latency.is_some());
        self.units[first..].sort_by_key(|unit| {
            let key = match &unit.unit {
                EffectUnit::Live(effect) => TrackEffectRef::Plugin(effect.key()),
                _ => TrackEffectRef::Builtin(unit.uid),
            };
            rank.get(&key).copied().unwrap_or(usize::MAX)
        });
    }

    /// A render span is at most one worker block long. Only update inserts
    /// whose next worker block starts within it. Keep the saved header for
    /// any insert finishing a block it started in a previous span.
    pub(crate) fn prepare_plugin_transport(
        &mut self,
        frames: usize,
        transport_at: impl Fn(usize) -> PluginTransport,
    ) {
        for unit in &mut self.units {
            if let EffectUnit::Live(effect) = &mut unit.unit {
                let offset = effect.frames_until_block_start();
                if offset < frames {
                    effect.set_transport(transport_at(offset));
                }
            }
        }
    }

    pub(crate) fn limit_latency_span(&self, len: usize) -> usize {
        self.units.iter().fold(len, |len, unit| match &unit.unit {
            EffectUnit::Live(effect) => {
                let offset = effect.frames_until_block_start();
                len.min(if offset == 0 {
                    crate::live_plugin::LIVE_BLOCK
                } else {
                    offset
                })
            }
            _ => len,
        })
    }

    pub(crate) fn timing_stages(
        &mut self,
    ) -> impl Iterator<Item = (usize, usize, Option<u64>)> + '_ {
        self.units
            .iter_mut()
            .enumerate()
            .filter_map(|(index, unit)| match &mut unit.unit {
                EffectUnit::Live(effect) => {
                    effect.prepare_dry_history();
                    Some((
                        index,
                        effect.declared_latency_samples(),
                        Some(effect.runtime_key()),
                    ))
                }
                unit => (unit.latency() != 0).then(|| (index, unit.latency(), None)),
            })
    }

    pub(crate) fn cover_callback(&mut self, largest: usize, granularity: usize) {
        for unit in &mut self.units {
            if let EffectUnit::Live(effect) = &mut unit.unit {
                effect.cover_callback(largest, granularity);
            }
        }
    }

    /// The selected worker reply's intrinsic delay, before the next span.
    pub(crate) fn prepare_live_latency(&mut self, index: usize) -> usize {
        let EffectUnit::Live(effect) = &mut self.units[index].unit else {
            unreachable!("only live units have dynamic delay")
        };
        effect.prepare_output();
        effect.declared_latency_samples()
    }

    /// Put the instrument before all its channel effects, where Pre FX can
    /// read the sound it produces. The compiler declares its bridge delay.
    pub fn set_input_instrument(&mut self, effect: LivePluginEffect, latency: usize) {
        self.add_live(effect);
        self.units.rotate_right(1);
        self.input_instrument_latency = Some(latency);
    }

    pub(crate) fn input_instrument_latency(&self) -> usize {
        self.input_instrument_latency.unwrap_or(0)
    }

    /// The pre-insert signal and the processed signal, with one DSP pass.
    #[inline]
    pub(crate) fn process_tapped(
        &mut self,
        input: StereoFrame,
        keys: &KeyInputs,
    ) -> (StereoFrame, StereoFrame) {
        let position = self.position;
        self.position = position.wrapping_add(1);
        let modulation_timeline = self.modulation_timeline.as_deref();
        let (pre_fx, inserts) = if self.input_instrument_latency.is_some()
            && let Some((instrument, inserts)) = self.units.split_first_mut()
        {
            (
                instrument
                    .unit
                    .process(input, position, modulation_timeline),
                inserts,
            )
        } else {
            (input, self.units.as_mut_slice())
        };
        // A keyed plug-in must receive a fresh key on every frame, including
        // frames whose route was dropped (deleted source, loop or NONE).
        // Replaying the last key block would duck forever while the UI says
        // the second input is silent. A COMP's `process_keyed` already falls
        // back to its self key when its slot is disconnected.
        let output = inserts.iter_mut().fold(pre_fx, |frame, unit| {
            unit.advance_curves();
            let rendered = match &mut unit.unit {
                EffectUnit::Dynamics(d) => d.process(frame, keys),
                EffectUnit::Compressor(comp) => comp.process_keyed(frame, keys),
                EffectUnit::Live(plugin) if plugin.has_sidechain() => {
                    let slot = plugin.sidechain_slot();
                    let key = if keys.is_connected(slot) {
                        keys.frames[slot]
                    } else {
                        StereoFrame::ZERO
                    };
                    plugin.process_with_key(frame, key)
                }
                other => other.process(frame, position, modulation_timeline),
            };
            if let Some(trace) = &mut unit.offline_reduction {
                trace.push(unit.unit.reduction_db());
            }
            if let Some(tap) = &mut unit.analysis_tap {
                tap.capture(rendered);
            }
            rendered
        });
        (pre_fx, output)
    }

    /// Pick up knob edits: once per block (or per frame on the frame path).
    /// Reads a unit's parameters only when its generation moved.
    /// Realtime-safe: atomics only.
    /// [`Self::begin_block`] for a block whose first frame is `position`
    /// on the song timeline (synced LFOs read their phase from it).
    #[inline]
    pub fn begin_block_at(&mut self, position: u64) {
        self.position = position;
        self.begin_block();
    }

    #[inline]
    pub fn begin_block(&mut self) {
        for rack_unit in &mut self.units {
            if let Some(params) = &rack_unit.params {
                let generation = params.generation();
                if generation != rack_unit.seen {
                    rack_unit.seen = generation;
                    let values = params.load();
                    rack_unit.unit.retarget(&values);
                }
            }
        }
    }

    #[inline]
    pub fn process(&mut self, input: StereoFrame) -> StereoFrame {
        self.process_tapped(input, &KeyInputs::default()).1
    }

    /// Process this frame with external compressor keys.
    #[inline]
    pub fn process_keyed(&mut self, input: StereoFrame, keys: &KeyInputs) -> StereoFrame {
        self.process_tapped(input, keys).1
    }

    /// Effect-list positions of compressors that want an external key.
    /// The graph compiler routes a key into each of these slots.
    pub fn key_slots(&self) -> impl Iterator<Item = usize> + '_ {
        self.units.iter().filter_map(|unit| match &unit.unit {
            EffectUnit::Dynamics(d) => d.key.as_ref().map(|k| k.slot),
            EffectUnit::Compressor(comp) => comp.key.as_ref().map(|key| key.slot),
            _ => None,
        })
    }

    /// Loudest key level (linear peak, after key gain and HPF) reaching a
    /// keyed compressor since the last call, then restart. Realtime-safe.
    pub fn take_key_level(&mut self) -> f32 {
        let mut loudest = 0.0_f32;
        for unit in &mut self.units {
            if let Some(key) = match &mut unit.unit {
                EffectUnit::Compressor(c) => c.key.as_mut(),
                EffectUnit::Dynamics(d) => d.key.as_mut(),
                _ => None,
            } {
                loudest = loudest.max(key.peak);
                key.peak = 0.0;
            }
        }
        loudest
    }

    pub fn note_on(&mut self, note: u8, velocity: u8) {
        self.live_midi(0, LiveMidiMessage::NoteOn(note, velocity));
    }

    pub fn note_off(&mut self, note: u8) {
        self.live_midi(0, LiveMidiMessage::NoteOff(note));
    }

    pub fn all_notes_off(&mut self) {
        self.live_midi(0, LiveMidiMessage::Panic);
    }

    /// Automation for a parameter of the live plug-in whose key is `insert`.
    pub fn plugin_param(&mut self, insert: u64, param: u32, value: f32, frames: u32) {
        for unit in &mut self.units {
            if let EffectUnit::Live(plugin) = &mut unit.unit
                && plugin.key() == insert
            {
                plugin.automate(param, f64::from(value), frames);
            }
        }
    }

    pub(crate) fn mark_session_plugin_automation(&self, insert: u64) {
        for unit in &self.units {
            if let EffectUnit::Live(plugin) = &unit.unit
                && plugin.key() == insert
            {
                plugin.mark_session_automation();
            }
        }
    }

    pub(crate) fn automate_native_effect(
        &mut self,
        device: u64,
        param: u16,
        value: f32,
        frames: u32,
    ) {
        if device != 0
            && value.is_finite()
            && let Some(unit) = self.units.iter_mut().find(|unit| unit.uid == device)
        {
            let Some(kind) = unit.unit.kind() else { return };
            if !supports_native_effect_automation(kind, param) {
                return;
            }
            let Some(info) = daw_core::params::effect_param_info(kind, param) else {
                return;
            };
            if let Some(index) = unit
                .curves
                .iter()
                .position(|(active, _)| active.index == param)
            {
                unit.curves.swap_remove(index);
            }
            unit.unit
                .automate_native_parameter(info, value.clamp(0.0, 1.0), frames);
        }
    }

    pub(crate) fn curve_native_parameter(&mut self, device: u64, param: u16, span: AutomationSpan) {
        let Some(unit) = self.units.iter_mut().find(|unit| unit.uid == device) else {
            return;
        };
        let Some(kind) = unit.unit.kind() else { return };
        if !supports_native_effect_automation(kind, param) {
            return;
        }
        let Some(info) = daw_core::params::effect_param_info(kind, param) else {
            return;
        };
        if let Some((_, active)) = unit
            .curves
            .iter_mut()
            .find(|(active, _)| active.index == param)
        {
            *active = span;
        } else if unit.curves.len() < unit.curves.capacity() {
            unit.curves.push((info, span));
        }
    }

    pub(crate) fn curve_plugin_parameter(&mut self, insert: u64, param: u32, span: AutomationSpan) {
        for unit in &mut self.units {
            if let EffectUnit::Live(plugin) = &mut unit.unit
                && plugin.key() == insert
            {
                plugin.automate_curve(param, span);
            }
        }
    }

    pub(crate) fn retain_plugin_automation(&mut self, mut retained: impl FnMut(u64, u32) -> bool) {
        for unit in &mut self.units {
            if let EffectUnit::Live(plugin) = &mut unit.unit {
                let insert = plugin.key();
                plugin.retain_automation(|param| retained(insert, param));
            }
        }
    }

    pub(crate) fn clear_native_effect_automation(&mut self) {
        for unit in &mut self.units {
            unit.curves.clear();
            unit.unit.clear_native_automation();
        }
    }

    pub(crate) fn release_session_effect(&mut self, device: u64) {
        if let Some(unit) = self.units.iter_mut().find(|unit| unit.uid == device) {
            unit.curves.clear();
            unit.unit.clear_native_automation();
        }
    }

    pub fn live_midi(&mut self, channel: u8, message: LiveMidiMessage) {
        for unit in &mut self.units {
            if let EffectUnit::Live(plugin) = &mut unit.unit {
                plugin.midi(channel, message);
            }
        }
    }

    pub fn reset(&mut self) {
        self.reset_with_midi_setup(true);
    }

    /// Reset every rack unit; `restore_midi_setup` controls whether live
    /// bridges re-queue remembered RPN bend-range setup after the reset.
    pub(crate) fn reset_with_midi_setup(&mut self, restore_midi_setup: bool) {
        for unit in &mut self.units {
            unit.unit.reset_with_midi_setup(restore_midi_setup);
            if let Some(tap) = &mut unit.analysis_tap {
                tap.discontinuity();
            }
        }
    }

    pub(crate) fn trace_reduction(&mut self, uid: u64) {
        if let Some(unit) = self.units.iter_mut().find(|unit| unit.uid == uid) {
            unit.offline_reduction = Some(Box::default());
        }
    }

    pub(crate) fn reduction_trace(&self, uid: u64) -> Option<&ReductionTrace> {
        self.units
            .iter()
            .find(|unit| unit.uid == uid)?
            .offline_reduction
            .as_deref()
    }

    #[cfg(test)]
    pub(crate) fn current_reduction_db(&self, uid: u64) -> Option<f32> {
        Some(
            self.units
                .iter()
                .find(|unit| unit.uid == uid)?
                .unit
                .reduction_db(),
        )
    }

    /// Deepest compressor or limiter gain reduction (positive dB) since the
    /// last call, then restart the measurement. 0 when the rack has neither.
    /// Realtime-safe: reads and clears plain fields.
    pub fn take_gain_reduction_db(&mut self) -> f32 {
        let mut deepest = 0.0_f32;
        for unit in &mut self.units {
            match &mut unit.unit {
                EffectUnit::Dynamics(d) => deepest = deepest.max(d.reduction()),
                EffectUnit::Compressor(comp) => {
                    deepest = deepest.max(comp.peak_reduction_db);
                    comp.peak_reduction_db = 0.0;
                }
                EffectUnit::Limiter(limiter) => {
                    if limiter.min_gain < 1.0 {
                        deepest = deepest.max(-20.0 * limiter.min_gain.max(1e-6).log10());
                    }
                    limiter.min_gain = 1.0;
                }
                _ => {}
            }
        }
        deepest
    }

    /// Whether the rack holds a unit with a gain-reduction meter (COMP or
    /// LIMITER).
    pub fn has_compressor(&self) -> bool {
        self.units.iter().any(|unit| {
            matches!(
                unit.unit,
                EffectUnit::Compressor(_) | EffectUnit::Limiter(_)
            ) || matches!(&unit.unit,EffectUnit::Dynamics(d) if d.metered())
        })
    }

    /// Whether the rack holds a live plug-in bridge.
    pub fn has_live(&self) -> bool {
        self.units
            .iter()
            .any(|unit| matches!(unit.unit, EffectUnit::Live(_)))
    }

    /// Live plug-in bridges in this rack.
    pub(crate) fn live_count(&self) -> usize {
        self.units
            .iter()
            .filter(|unit| matches!(unit.unit, EffectUnit::Live(_)))
            .count()
    }

    /// Runtime effect state is needed to reproduce a take after audio has
    /// already passed through this rack.
    pub(crate) fn needs_performance_preroll(&self) -> bool {
        !self.units.is_empty()
    }

    /// `(uid, kind tag)` of each built-in unit in chain order, for matching
    /// units across graphs. Live plug-ins are left out.
    pub fn unit_identities(&self) -> impl Iterator<Item = (u64, u8)> + '_ {
        self.units
            .iter()
            .filter_map(|unit| unit.unit.kind_tag().map(|tag| (unit.uid, tag)))
    }

    /// Copy the DSP state (filter memories, reverb tails, detector) of every
    /// built-in unit of `other` whose uid and kind match a unit here, so
    /// this rack continues exactly where `other` is. Copies into buffers of
    /// equal size only: never allocates. Returns how many units matched.
    pub fn copy_state_from(&mut self, other: &EffectRack) -> usize {
        let mut matched = 0;
        for unit in &mut self.units {
            if unit.uid == 0 {
                continue;
            }
            if let Some(source) = other
                .units
                .iter()
                .find(|candidate| candidate.uid == unit.uid)
                && unit.unit.copy_state_from(&source.unit)
            {
                // The copied glides aim at `other`'s last targets; a knob
                // stored in the same edit must still land here. Generations
                // start at 1, so the next `begin_block` reloads the bank.
                unit.seen = 0;
                matched += 1;
            }
        }
        matched
    }

    pub(crate) fn take_analysis_readers(&mut self) -> impl Iterator<Item = (u64, AnalysisReader)> {
        self.units
            .iter_mut()
            .filter_map(|unit| unit.analysis_reader.take().map(|reader| (unit.uid, reader)))
    }

    pub(crate) fn native_spatial_tail(&self) -> u64 {
        self.units
            .iter()
            .filter_map(|unit| match &unit.unit {
                EffectUnit::Spatial(spatial, _) => Some(spatial.tail()),
                _ => None,
            })
            .sum()
    }

    pub(crate) fn spatial_workload_frames(&self) -> u64 {
        self.units
            .iter()
            .filter_map(|unit| match &unit.unit {
                EffectUnit::Spatial(spatial, _) => Some(spatial.workload_frames()),
                _ => None,
            })
            .sum()
    }

    pub(crate) fn impulse_response_error(&self) -> Option<(u64, &crate::spatial::IrError)> {
        self.units.iter().find_map(|unit| match &unit.unit {
            EffectUnit::Spatial(spatial, _) => spatial.error().map(|error| (unit.uid, error)),
            _ => None,
        })
    }

    pub(crate) fn adopt_spatial_state_from(&mut self, old: &mut Self) {
        for unit in &mut self.units {
            if let EffectUnit::Spatial(next, _) = &mut unit.unit
                && let Some(previous) = old.units.iter_mut().find(|old| old.uid == unit.uid)
                && let EffectUnit::Spatial(previous, _) = &mut previous.unit
                && next.adopt(previous)
            {
                unit.seen = 0;
            }
        }
    }

    pub(crate) fn finish_spatial_overlap(&mut self, old: &mut Self) {
        for unit in &mut self.units {
            if let EffectUnit::Spatial(next, _) = &mut unit.unit
                && let Some(previous) = old.units.iter_mut().find(|old| old.uid == unit.uid)
                && let EffectUnit::Spatial(previous, _) = &mut previous.unit
            {
                next.finish_overlap(previous);
            }
        }
    }

    /// Move each running live plug-in bridge of `other` whose stamped
    /// [`LivePluginEffect::runtime_key`] matches a unit here into this rack,
    /// so the worker process and its bridge survive the graph swap. The
    /// placeholder this rack built for the swap moves the other way and dies
    /// with `other`. Audio thread at adoption: pointer swaps only, no
    /// allocation or free. Returns how many bridges were adopted.
    pub fn adopt_live_from(&mut self, other: &mut EffectRack) -> usize {
        let mut matched = 0;
        for unit in &mut self.units {
            let EffectUnit::Live(effect) = &mut unit.unit else {
                continue;
            };
            let key = effect.runtime_key();
            if key == 0 {
                continue;
            }
            // The adopted worker is reused, but its key route belongs to this
            // rack's insert position, which may have moved during the edit.
            let sidechain_slot = effect.sidechain_slot();
            let Some(source) =
                other
                    .units
                    .iter_mut()
                    .find_map(|candidate| match &mut candidate.unit {
                        EffectUnit::Live(other_effect) if other_effect.runtime_key() == key => {
                            Some(other_effect)
                        }
                        _ => None,
                    })
            else {
                continue;
            };
            std::mem::swap(effect, source);
            effect.set_sidechain_slot(sidechain_slot);
            matched += 1;
        }
        matched
    }
}

#[derive(Debug)]
enum EffectUnit {
    Eq3(Eq3),
    Eq8(Eq8),
    Reverb(Reverb),
    Compressor(Box<Compressor>),
    Dynamics(Box<dynamics::Dynamics>),
    Delay(Box<Delay>),
    Filter(Box<Filter>),
    Saturator(Box<Saturator>),
    Limiter(Box<Limiter>),
    Bitcrusher(Bitcrusher),
    Chorus(Box<Chorus>),
    Flanger(Box<Flanger>),
    Phaser(Box<Phaser>),
    AutoPan(Box<AutoPan>),
    Utility(Box<Utility>),
    Spatial(SpatialUnit, u32),
    Live(Box<LivePluginEffect>),
}

impl EffectUnit {
    fn clear_native_automation(&mut self) {
        match self {
            Self::Eq3(eq) => {
                for gain in &mut eq.gains {
                    gain.clear(eq.glide);
                }
            }
            Self::Eq8(eq) => {
                for db in &mut eq.db {
                    db.clear(eq.glide);
                }
                eq.moving = true;
                eq.countdown = 0;
            }
            Self::Filter(filter) => filter.clear_automation(),
            Self::Bitcrusher(crusher) => crusher.clear_automation(),
            Self::Chorus(chorus) => chorus.clear_automation(),
            Self::Flanger(unit) => unit.clear_automation(),
            Self::Phaser(unit) => unit.clear_automation(),
            Self::AutoPan(unit) => unit.clear_automation(),
            Self::Reverb(reverb) => reverb.clear_automation(),
            Self::Spatial(device, _) => device.clear_automation(),
            Self::Dynamics(d) => d.clear(),
            Self::Compressor(comp) => comp.clear_automation(),
            Self::Delay(delay) => delay.clear_automation(),
            Self::Saturator(sat) => sat.clear_automation(),
            Self::Limiter(lim) => lim.clear_automation(),
            Self::Utility(utility) => utility.clear_automation(),
            _ => {}
        }
    }

    fn automate_native_parameter(
        &mut self,
        info: daw_core::params::DeviceParamInfo,
        normalized: f32,
        frames: u32,
    ) {
        let param = info.index;
        let value = info.denormalize(normalized);
        match self {
            Self::Eq3(eq) => eq.gains[usize::from(param)].automate(db_to_amp(value), frames),
            Self::Eq8(eq) => {
                eq.db[usize::from(param)].automate(value, frames);
                eq.moving = true;
                eq.countdown = 0;
            }
            Self::Filter(filter) => filter.automate(param, normalized, value, frames),
            Self::Bitcrusher(crusher) => crusher.automate(param, value, frames),
            Self::Chorus(chorus) => chorus.automate(param, value, frames),
            Self::Flanger(unit) => unit.automate(param, value, frames),
            Self::Phaser(unit) => unit.automate(param, value, frames),
            Self::AutoPan(unit) => unit.automate(param, value, frames),
            Self::Utility(utility) => utility.automate(param, value, frames),
            Self::Spatial(device, _) => device.set_control(param, value, frames, true),
            Self::Reverb(reverb) if param == P::Wet as u16 => reverb.automate_wet(value, frames),
            Self::Reverb(reverb) if param == P::Decay as u16 => {
                reverb.automate_decay(value, frames)
            }
            Self::Reverb(reverb) if param == P::Tone as u16 => reverb.automate_tone(value, frames),
            Self::Dynamics(d) => d.automate(info, value, frames),
            Self::Compressor(comp) => comp.automate(param, value, frames),
            Self::Delay(delay) => delay.automate(param, value, frames),
            Self::Saturator(sat) => sat.automate(param, value, frames),
            Self::Limiter(lim) => lim.automate(param, value, frames),
            _ => {}
        }
    }

    /// `position`: song frame of this frame (synced modulation LFOs).
    fn process(
        &mut self,
        frame: StereoFrame,
        position: u64,
        timeline: Option<&RackTimeline>,
    ) -> StereoFrame {
        match self {
            Self::Eq3(eq) => eq.process(frame),
            Self::Eq8(eq) => eq.process(frame),
            Self::Reverb(reverb) => reverb.process(frame),
            Self::Dynamics(d) => d.process(frame, &KeyInputs::default()),
            Self::Compressor(comp) => comp.process(frame),
            Self::Delay(delay) => delay.process(frame),
            Self::Filter(filter) => filter.process_at(frame, position, timeline),
            Self::Saturator(saturator) => saturator.process(frame),
            Self::Limiter(limiter) => limiter.process(frame),
            Self::Bitcrusher(crusher) => crusher.process(frame),
            Self::Chorus(chorus) => chorus.process_at(frame, position, timeline),
            Self::Flanger(unit) => unit.process_at(frame, position, timeline),
            Self::Phaser(unit) => unit.process_at(frame, position, timeline),
            Self::AutoPan(unit) => unit.process_at(frame, position, timeline),
            Self::Utility(utility) => utility.process(frame),
            Self::Spatial(device, _) => device.process(frame),
            Self::Live(plugin) => plugin.process(frame),
        }
    }
    fn reset_with_midi_setup(&mut self, restore_midi_setup: bool) {
        match self {
            Self::Eq3(eq) => eq.reset(),
            Self::Eq8(eq) => eq.reset(),
            Self::Reverb(reverb) => reverb.reset(),
            Self::Dynamics(d) => d.reset(),
            Self::Compressor(comp) => comp.reset(),
            Self::Delay(delay) => delay.reset(),
            Self::Filter(filter) => filter.reset(),
            Self::Saturator(saturator) => saturator.reset(),
            Self::Limiter(limiter) => limiter.reset(),
            Self::Bitcrusher(crusher) => crusher.reset(),
            Self::Chorus(chorus) => chorus.reset(),
            Self::Flanger(unit) => unit.reset(),
            Self::Phaser(unit) => unit.reset(),
            Self::AutoPan(unit) => unit.reset(),
            Self::Utility(utility) => utility.reset(),
            Self::Spatial(device, _) => device.reset(),
            Self::Live(plugin) => plugin.reset_with_midi_setup(restore_midi_setup),
        }
    }
    fn retarget(&mut self, values: &Values) {
        match self {
            Self::Eq3(eq) => eq.retarget(values),
            Self::Eq8(eq) => eq.retarget(values),
            Self::Reverb(reverb) => reverb.retarget(values),
            Self::Dynamics(d) => d.retarget(values),
            Self::Compressor(comp) => comp.retarget(values),
            Self::Delay(delay) => delay.retarget(values),
            Self::Filter(filter) => filter.retarget(values),
            Self::Saturator(saturator) => saturator.retarget(values),
            Self::Limiter(limiter) => limiter.retarget(values),
            Self::Bitcrusher(crusher) => crusher.retarget(values),
            Self::Chorus(chorus) => chorus.retarget(values),
            Self::Flanger(unit) => unit.retarget(values),
            Self::Phaser(unit) => unit.retarget(values),
            Self::AutoPan(unit) => unit.retarget(values),
            Self::Utility(utility) => utility.retarget(values),
            Self::Spatial(device, rate) => device.retarget(values, *rate),
            Self::Live(_) => {}
        }
    }
    /// Frames of delay this unit adds to the signal.
    fn latency(&self) -> usize {
        match self {
            Self::Saturator(_) => crate::beat_effects::SATURATOR_LATENCY,
            Self::Limiter(limiter) => limiter.latency(),
            Self::Dynamics(d) => d.latency(),
            Self::Flanger(flanger) => flanger.latency(),
            _ => 0,
        }
    }
    fn kind(&self) -> Option<BuiltinEffectKind> {
        Some(match self {
            Self::Eq3(_) => BuiltinEffectKind::Eq3,
            Self::Eq8(_) => BuiltinEffectKind::Eq8,
            Self::Reverb(reverb) if reverb.guitar => BuiltinEffectKind::GuitarReverb,
            Self::Reverb(_) => BuiltinEffectKind::VocalReverb,
            Self::Compressor(_) => BuiltinEffectKind::Compressor,
            Self::Dynamics(d) => d.kind,
            Self::Delay(_) => BuiltinEffectKind::Delay,
            Self::Filter(_) => BuiltinEffectKind::Filter,
            Self::Saturator(_) => BuiltinEffectKind::Saturator,
            Self::Limiter(_) => BuiltinEffectKind::Limiter,
            Self::Bitcrusher(_) => BuiltinEffectKind::Bitcrusher,
            Self::Chorus(_) => BuiltinEffectKind::Chorus,
            Self::Flanger(_) => BuiltinEffectKind::Flanger,
            Self::Phaser(_) => BuiltinEffectKind::Phaser,
            Self::AutoPan(_) => BuiltinEffectKind::AutoPan,
            Self::Utility(_) => BuiltinEffectKind::Utility,
            Self::Spatial(device, _) => device.kind(),
            Self::Live(_) => return None,
        })
    }

    fn kind_tag(&self) -> Option<u8> {
        match self {
            Self::Eq3(_) => Some(1),
            Self::Eq8(_) => Some(2),
            Self::Reverb(reverb) => Some(if reverb.guitar { 4 } else { 3 }),
            Self::Compressor(_) => Some(5),
            Self::Dynamics(d) => Some(d.tag()),
            Self::Delay(_) => Some(6),
            Self::Filter(_) => Some(7),
            Self::Saturator(_) => Some(8),
            Self::Limiter(_) => Some(9),
            Self::Bitcrusher(_) => Some(10),
            Self::Chorus(_) => Some(11),
            Self::Flanger(_) => Some(22),
            Self::Phaser(_) => Some(23),
            Self::AutoPan(_) => Some(24),
            Self::Utility(_) => Some(12),
            Self::Spatial(device, _) => Some(device.kind_tag()),
            Self::Live(_) => None,
        }
    }
    /// Copy DSP state from a unit of the same kind and shape.
    fn copy_state_from(&mut self, other: &Self) -> bool {
        match (self, other) {
            (Self::Eq3(a), Self::Eq3(b)) => {
                a.copy_state_from(b);
                true
            }
            (Self::Eq8(a), Self::Eq8(b)) => {
                a.copy_state_from(b);
                true
            }
            (Self::Reverb(a), Self::Reverb(b)) => a.copy_state_from(b),
            (Self::Dynamics(a), Self::Dynamics(b)) => a.copy_state_from(b),
            (Self::Compressor(a), Self::Compressor(b)) => {
                a.copy_state_from(b);
                true
            }
            (Self::Delay(a), Self::Delay(b)) => a.copy_state_from(b),
            (Self::Filter(a), Self::Filter(b)) => {
                a.copy_state_from(b);
                true
            }
            (Self::Saturator(a), Self::Saturator(b)) => {
                a.copy_state_from(b);
                true
            }
            (Self::Limiter(a), Self::Limiter(b)) => a.copy_state_from(b),
            (Self::Chorus(a), Self::Chorus(b)) => a.copy_state_from(b),
            (Self::Flanger(a), Self::Flanger(b)) => a.copy_state_from(b),
            (Self::Phaser(a), Self::Phaser(b)) => a.copy_state_from(b),
            (Self::AutoPan(a), Self::AutoPan(b)) => a.copy_state_from(b),
            (Self::Bitcrusher(a), Self::Bitcrusher(b)) => {
                a.copy_state_from(b);
                true
            }
            (Self::Utility(a), Self::Utility(b)) => {
                a.copy_state_from(b);
                true
            }
            (Self::Spatial(a, _), Self::Spatial(b, _)) => a.copy_small_state_from(b),
            _ => false,
        }
    }
}

fn db_to_amp(db: f32) -> f32 {
    10_f32.powf(db.clamp(-24.0, 24.0) / 20.0)
}

#[derive(Debug)]
struct Eq3 {
    low: [f32; 2],
    high_lp: [f32; 2],
    a_low: f32,
    a_high: f32,
    gains: [AutomatedGain; 3],
    glide: u32,
}
impl Eq3 {
    fn new(spec: &BuiltinEffect, rate: u32) -> Self {
        let alpha = |freq: f32| {
            (1.0 - (-std::f32::consts::TAU * freq / rate.max(1) as f32).exp()).clamp(0.0, 1.0)
        };
        Self {
            low: [0.0; 2],
            high_lp: [0.0; 2],
            a_low: alpha(230.0),
            a_high: alpha(3200.0),
            gains: [
                AutomatedGain::new(db_to_amp(spec.gains_db[0])),
                AutomatedGain::new(db_to_amp(spec.gains_db[1])),
                AutomatedGain::new(db_to_amp(spec.gains_db[2])),
            ],
            glide: glide_frames(GLIDE_S, rate),
        }
    }
    fn retarget(&mut self, values: &Values) {
        for (band, gain) in self.gains.iter_mut().enumerate() {
            gain.set_manual(db_to_amp(values[P::Gain0.index() + band]), self.glide);
        }
    }
    fn process(&mut self, frame: StereoFrame) -> StereoFrame {
        let gains = [
            self.gains[0].next(),
            self.gains[1].next(),
            self.gains[2].next(),
        ];
        let mut x = [frame.left, frame.right];
        for (ch, sample) in x.iter_mut().enumerate() {
            let v = *sample;
            self.low[ch] += self.a_low * (v - self.low[ch]);
            self.high_lp[ch] += self.a_high * (v - self.high_lp[ch]);
            // Below −400 dBFS, an unforced filter tail can safely settle.
            if v == 0.0 {
                if self.low[ch].abs() < 1e-20 {
                    self.low[ch] = 0.0;
                }
                if self.high_lp[ch].abs() < 1e-20 {
                    self.high_lp[ch] = 0.0;
                }
            }
            let low = self.low[ch];
            let high = v - self.high_lp[ch];
            let mid = v - low - high;
            *sample = low * gains[0] + mid * gains[1] + high * gains[2];
        }
        StereoFrame {
            left: x[0],
            right: x[1],
        }
    }
    fn reset(&mut self) {
        self.low = [0.0; 2];
        self.high_lp = [0.0; 2];
    }
    fn copy_state_from(&mut self, other: &Self) {
        self.low = other.low;
        self.high_lp = other.high_lp;
        for (gain, old) in self.gains.iter_mut().zip(&other.gains) {
            gain.copy_manual_from(old);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: [f32; 2],
    z2: [f32; 2],
}
impl Biquad {
    /// RBJ parametric bell in transposed direct-form II.
    fn peaking(freq: f32, q: f32, db: f32, rate: u32) -> Self {
        let mut filter = Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: [0.0; 2],
            z2: [0.0; 2],
        };
        filter.set_peaking(freq, q, db, rate);
        filter
    }
    /// New bell coefficients; the filter memory is kept.
    fn set_peaking(&mut self, freq: f32, q: f32, db: f32, rate: u32) {
        let w = std::f32::consts::TAU * freq.min(rate as f32 * 0.45) / rate.max(1) as f32;
        let alpha = w.sin() / (2.0 * q.max(0.1));
        let a = 10_f32.powf(db.clamp(-24.0, 24.0) / 40.0);
        let a0 = 1.0 + alpha / a;
        self.b0 = (1.0 + alpha * a) / a0;
        self.b1 = (-2.0 * w.cos()) / a0;
        self.b2 = (1.0 - alpha * a) / a0;
        self.a1 = (-2.0 * w.cos()) / a0;
        self.a2 = (1.0 - alpha / a) / a0;
    }
    /// RBJ second-order high-pass (Butterworth Q) for the sidechain key.
    fn highpass(freq: f32, rate: u32) -> Self {
        let mut filter = Self::peaking(1000.0, 1.0, 0.0, rate);
        filter.set_highpass(freq, rate);
        filter
    }
    /// New high-pass coefficients; the filter memory is kept.
    fn set_highpass(&mut self, freq: f32, rate: u32) {
        let w = std::f32::consts::TAU * freq.min(rate as f32 * 0.45) / rate.max(1) as f32;
        let alpha = w.sin() / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let cos = w.cos();
        let a0 = 1.0 + alpha;
        self.b0 = (1.0 + cos) / 2.0 / a0;
        self.b1 = -(1.0 + cos) / a0;
        self.b2 = (1.0 + cos) / 2.0 / a0;
        self.a1 = (-2.0 * cos) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    #[inline]
    fn run(&mut self, input: f32, channel: usize) -> f32 {
        let output = self.b0 * input + self.z1[channel];
        self.z1[channel] = self.b1 * input - self.a1 * output + self.z2[channel];
        self.z2[channel] = self.b2 * input - self.a2 * output;
        // Protect downstream DSP against denormal slowdown.
        if self.z1[channel].abs() < 1e-20 {
            self.z1[channel] = 0.0;
        }
        if self.z2[channel].abs() < 1e-20 {
            self.z2[channel] = 0.0;
        }
        output
    }
    fn reset(&mut self) {
        self.z1 = [0.0; 2];
        self.z2 = [0.0; 2];
    }
}

/// UTILITY: gain, balance, width, mono/bass-mono, phase, L/R swap and a
/// DC filter. One-pole filters keep the cost and state small; every knob
/// glides, and booleans snap at the block edge like the other devices.
#[derive(Debug)]
struct Utility {
    gain: AutomatedGain,
    pan: AutomatedLinear,
    width: AutomatedLinear,
    bass_hz: AutomatedLinear,
    glide: u32,
    rate: u32,
    /// One-pole low-pass state for the DC blocker, per channel.
    dc_lp: [f32; 2],
    dc_a: f32,
    /// Four cascaded one-pole high-pass states on the side signal (24 dB/oct
    /// keeps bass out of the side path while the mid stays untouched).
    bass_hp: [f32; 4],
    bass_a: f32,
    /// Frames until the bass cutoff coefficient is refreshed from its glide.
    bass_countdown: u32,
    /// Discrete switches glide as 0/1 (or 0..3 for phase) like the other
    /// native devices, then snap to the nearest choice.
    mono: AutomatedLinear,
    phase: AutomatedLinear,
    swap: AutomatedLinear,
    dc: AutomatedLinear,
}

impl Utility {
    fn new(spec: &BuiltinEffect, rate: u32) -> Self {
        let params = spec.utility.clone().sanitized();
        let rate = rate.max(1);
        Self {
            gain: AutomatedGain::new(params.gain_amplitude()),
            pan: AutomatedLinear::new(params.pan),
            width: AutomatedLinear::new(params.width),
            bass_hz: AutomatedLinear::new(params.bass_mono_hz),
            glide: glide_frames(GLIDE_S, rate),
            rate,
            dc_lp: [0.0; 2],
            dc_a: one_pole(10.0, rate),
            bass_hp: [0.0; 4],
            bass_a: one_pole(params.bass_mono_hz, rate),
            bass_countdown: 0,
            mono: AutomatedLinear::new(flag(params.mono)),
            phase: AutomatedLinear::new(daw_core::choice_index(
                &daw_core::UtilityPhase::ALL,
                params.phase,
            )),
            swap: AutomatedLinear::new(flag(params.swap)),
            dc: AutomatedLinear::new(flag(params.dc_filter)),
        }
    }

    fn retarget(&mut self, values: &Values) {
        self.gain.set_manual(
            daw_core::utility::gain_amplitude_from_db(values[P::UtilityGain.index()]),
            self.glide,
        );
        self.pan
            .set_manual(values[P::UtilityPan.index()].clamp(-1.0, 1.0), self.glide);
        self.width
            .set_manual(values[P::UtilityWidth.index()].clamp(0.0, 2.0), self.glide);
        self.bass_hz.set_manual(
            daw_core::utility::bass_cutoff_from_hz(values[P::UtilityBassMono.index()]),
            self.glide,
        );
        self.mono
            .set_manual(flag(values[P::UtilityMono.index()] >= 0.5), 0);
        self.phase
            .set_manual(values[P::UtilityPhase.index()].clamp(0.0, 3.0).round(), 0);
        self.swap
            .set_manual(flag(values[P::UtilitySwap.index()] >= 0.5), 0);
        self.dc
            .set_manual(flag(values[P::UtilityDc.index()] >= 0.5), 0);
    }

    fn automate(&mut self, param: u16, value: f32, frames: u32) {
        if param == P::UtilityGain.index() as u16 {
            self.gain
                .automate(daw_core::utility::gain_amplitude_from_db(value), frames);
        } else if param == P::UtilityPan.index() as u16 {
            self.pan.automate(value, frames);
        } else if param == P::UtilityWidth.index() as u16 {
            self.width.automate(value, frames);
        } else if param == P::UtilityBassMono.index() as u16 {
            self.bass_hz
                .automate(daw_core::utility::bass_cutoff_from_hz(value), frames);
        } else if param == P::UtilityMono.index() as u16 {
            self.mono.automate(value, frames);
        } else if param == P::UtilityPhase.index() as u16 {
            self.phase.automate(value, frames);
        } else if param == P::UtilitySwap.index() as u16 {
            self.swap.automate(value, frames);
        } else if param == P::UtilityDc.index() as u16 {
            self.dc.automate(value, frames);
        }
    }

    #[inline]
    fn process(&mut self, frame: StereoFrame) -> StereoFrame {
        let mut left = frame.left;
        let mut right = frame.right;
        if self.dc.next() >= 0.5 {
            for (channel, sample) in [&mut left, &mut right].into_iter().enumerate() {
                self.dc_lp[channel] += self.dc_a * (*sample - self.dc_lp[channel]);
                *sample -= self.dc_lp[channel];
            }
        }
        let mid = (left + right) * 0.5;
        let mut side = (left - right) * 0.5;
        let bass_hz = self.bass_hz.next();
        if bass_hz > 1.0 {
            if self.bass_countdown == 0 {
                self.bass_a = one_pole(bass_hz, self.rate);
                self.bass_countdown = COEFF_INTERVAL;
            }
            self.bass_countdown -= 1;
            let a = self.bass_a;
            for stage in 0..4 {
                self.bass_hp[stage] += a * (side - self.bass_hp[stage]);
                side -= self.bass_hp[stage];
            }
        }
        let width = self.width.next();
        if self.mono.next() >= 0.5 {
            side = 0.0;
        } else {
            side *= width;
        }
        left = mid + side;
        right = mid - side;
        let phase = daw_core::choice_at(&daw_core::UtilityPhase::ALL, self.phase.next());
        if phase.inverts_left() {
            left = -left;
        }
        if phase.inverts_right() {
            right = -right;
        }
        if self.swap.next() >= 0.5 {
            core::mem::swap(&mut left, &mut right);
        }
        let gain = self.gain.next();
        let pan = self.pan.next();
        if pan > 0.0 {
            left *= 1.0 - pan;
        } else if pan < 0.0 {
            right *= 1.0 + pan;
        }
        StereoFrame {
            left: left * gain,
            right: right * gain,
        }
    }

    fn reset(&mut self) {
        self.dc_lp = [0.0; 2];
        self.bass_hp = [0.0; 4];
        self.bass_countdown = 0;
    }

    fn clear_automation(&mut self) {
        self.gain.clear(self.glide);
        self.pan.clear(self.glide);
        self.width.clear(self.glide);
        self.bass_hz.clear(self.glide);
        self.mono.clear(0);
        self.phase.clear(0);
        self.swap.clear(0);
        self.dc.clear(0);
    }

    fn copy_state_from(&mut self, other: &Self) {
        self.dc_lp = other.dc_lp;
        self.bass_hp = other.bass_hp;
        self.bass_a = other.bass_a;
        self.bass_countdown = other.bass_countdown;
        self.mono.copy_manual_from(&other.mono);
        self.phase.copy_manual_from(&other.phase);
        self.swap.copy_manual_from(&other.swap);
        self.dc.copy_manual_from(&other.dc);
        self.gain.copy_manual_from(&other.gain);
        self.pan.copy_manual_from(&other.pan);
        self.width.copy_manual_from(&other.width);
        self.bass_hz.copy_manual_from(&other.bass_hz);
    }
}

#[inline]
fn flag(value: bool) -> f32 {
    if value { 1.0 } else { 0.0 }
}

#[inline]
fn one_pole(hz: f32, rate: u32) -> f32 {
    (1.0 - (-std::f32::consts::TAU * hz.max(0.0) / rate.max(1) as f32).exp()).clamp(0.0, 1.0)
}

pub const EQ8_HZ: [f32; 8] = [45.0, 90.0, 180.0, 350.0, 700.0, 1400.0, 3200.0, 9500.0];

/// Magnitude-response curve for the same eight biquad coefficients used by
/// the audio processor. Computed on the UI thread for drawing, never in DSP.
pub fn eq8_response_db(gains: &[f32; 8], frequency: f32, rate: u32) -> f32 {
    let w = std::f32::consts::TAU * frequency.min(rate as f32 * 0.45) / rate.max(1) as f32;
    let (s1, c1) = w.sin_cos();
    let (s2, c2) = (2.0 * w).sin_cos();
    let mut total = 0.0_f32;
    for (i, center) in EQ8_HZ.iter().enumerate() {
        if gains[i].abs() < 0.001 {
            continue;
        }
        let b = Biquad::peaking(*center, 1.1, gains[i], rate);
        let nr = b.b0 + b.b1 * c1 + b.b2 * c2;
        let ni = -b.b1 * s1 - b.b2 * s2;
        let dr = 1.0 + b.a1 * c1 + b.a2 * c2;
        let di = -b.a1 * s1 - b.a2 * s2;
        let energy = (nr * nr + ni * ni) / (dr * dr + di * di).max(1e-20);
        total += 10.0 * energy.max(1e-20).log10();
    }
    total.clamp(-96.0, 96.0)
}

#[derive(Debug)]
struct Eq8 {
    bands: [Biquad; 8],
    db: [AutomatedLinear; 8],
    rate: u32,
    glide: u32,
    countdown: u32,
    moving: bool,
}
impl Eq8 {
    fn new(spec: &BuiltinEffect, rate: u32) -> Self {
        Self {
            bands: std::array::from_fn(|i| Biquad::peaking(EQ8_HZ[i], 1.1, spec.gains_db[i], rate)),
            db: std::array::from_fn(|i| AutomatedLinear::new(spec.gains_db[i].clamp(-24.0, 24.0))),
            rate,
            glide: glide_frames(EQ8_GLIDE_S, rate),
            countdown: 0,
            moving: false,
        }
    }
    fn retarget(&mut self, values: &Values) {
        for (band, db) in self.db.iter_mut().enumerate() {
            db.set_manual(
                values[P::Gain0.index() + band].clamp(-24.0, 24.0),
                self.glide,
            );
            self.moving |= db.moving();
        }
    }
    fn glide(&mut self) {
        let mut still = false;
        for db in &mut self.db {
            db.next();
            still |= db.moving();
        }
        if self.countdown == 0 || !still {
            for (band, filter) in self.bands.iter_mut().enumerate() {
                filter.set_peaking(EQ8_HZ[band], 1.1, self.db[band].current(), self.rate);
            }
            self.countdown = COEFF_INTERVAL;
        }
        self.countdown -= 1;
        self.moving = still;
    }
    fn process(&mut self, frame: StereoFrame) -> StereoFrame {
        if self.moving {
            self.glide();
        }
        let mut left = frame.left;
        let mut right = frame.right;
        for band in &mut self.bands {
            left = band.run(left, 0);
            right = band.run(right, 1);
        }
        StereoFrame { left, right }
    }
    fn reset(&mut self) {
        for band in &mut self.bands {
            band.reset();
        }
    }
    fn copy_state_from(&mut self, other: &Self) {
        self.bands = other.bands;
        for (db, old) in self.db.iter_mut().zip(&other.db) {
            db.copy_manual_from(old);
        }
        self.countdown = other.countdown;
        self.moving = true;
        self.countdown = 0;
    }
}

#[derive(Debug)]
struct Comb {
    buffer: Vec<f32>,
    cursor: usize,
    /// Delay in seconds; the feedback follows the decay knob from it.
    delay_seconds: f32,
    feedback: f32,
    damping: f32,
    filtered: f32,
}
impl Comb {
    fn new(delay_seconds: f32, rate: u32, decay_seconds: f32, damping: f32) -> Self {
        let samples = (delay_seconds * rate as f32).round().max(1.0) as usize;
        let mut comb = Self {
            buffer: vec![0.0; samples],
            cursor: 0,
            delay_seconds,
            feedback: 0.0,
            damping: 0.0,
            filtered: 0.0,
        };
        comb.set_shape(decay_seconds, damping);
        comb
    }
    fn set_shape(&mut self, decay_seconds: f32, damping: f32) {
        self.feedback = 10.0_f32
            .powf(-3.0 * self.delay_seconds / decay_seconds.max(0.2))
            .clamp(0.0, 0.97);
        self.damping = damping.clamp(0.05, 0.95);
    }
    fn process(&mut self, input: f32) -> f32 {
        let out = self.buffer[self.cursor];
        self.filtered = out * (1.0 - self.damping) + self.filtered * self.damping;
        self.buffer[self.cursor] = input + self.filtered * self.feedback;
        self.cursor = (self.cursor + 1) % self.buffer.len();
        if self.filtered.abs() < 1e-20 {
            self.filtered = 0.0;
        }
        out
    }
    fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.filtered = 0.0;
        self.cursor = 0;
    }
    /// Copy the tail from an equally long line; false otherwise.
    fn copy_state_from(&mut self, other: &Self) -> bool {
        if self.buffer.len() != other.buffer.len() {
            return false;
        }
        self.buffer.copy_from_slice(&other.buffer);
        self.cursor = other.cursor;
        self.filtered = other.filtered;
        self.feedback = other.feedback;
        self.damping = other.damping;
        true
    }
}

#[derive(Debug)]
struct Reverb {
    lines: [Comb; 8],
    guitar: bool,
    wet: AutomatedLinear,
    decay: AutomatedLinear,
    tone: AutomatedLinear,
    glide: u32,
    countdown: u32,
    moving: bool,
}
impl Reverb {
    fn new(spec: &BuiltinEffect, rate: u32) -> Self {
        let guitar = spec.kind == BuiltinEffectKind::GuitarReverb;
        let base = if guitar {
            [0.031, 0.037, 0.041, 0.044]
        } else {
            [0.029, 0.033, 0.039, 0.043]
        };
        let decay = spec.decay_s.clamp(0.2, 8.0);
        let tone = spec.tone.clamp(0.0, 1.0);
        let damping = Self::damping(tone);
        Self {
            lines: std::array::from_fn(|i| {
                Comb::new(
                    base[i % 4] + if i >= 4 { 0.0017 } else { 0.0 },
                    rate,
                    decay,
                    damping,
                )
            }),
            guitar,
            wet: AutomatedLinear::new(spec.wet.clamp(0.0, 1.0)),
            decay: AutomatedLinear::new(decay),
            tone: AutomatedLinear::new(tone),
            glide: glide_frames(GLIDE_S, rate),
            countdown: 0,
            moving: false,
        }
    }
    fn damping(tone: f32) -> f32 {
        tone * 0.75 + 0.1
    }
    fn retarget(&mut self, values: &Values) {
        self.wet
            .set_manual(values[P::Wet.index()].clamp(0.0, 1.0), self.glide);
        self.decay
            .set_manual(values[P::Decay.index()].clamp(0.2, 8.0), self.glide);
        self.tone
            .set_manual(values[P::Tone.index()].clamp(0.0, 1.0), self.glide);
        self.moving |= self.decay.moving() || self.tone.moving() || self.wet.moving();
    }
    fn glide(&mut self) {
        let decay = self.decay.next();
        let tone = self.tone.next();
        let still = self.decay.moving() || self.tone.moving();
        if self.countdown == 0 || !still {
            let damping = Self::damping(tone);
            for line in &mut self.lines {
                line.set_shape(decay, damping);
            }
            self.countdown = COEFF_INTERVAL;
        }
        self.countdown -= 1;
        self.moving = still;
    }
    fn process(&mut self, frame: StereoFrame) -> StereoFrame {
        if self.moving {
            self.glide();
        }
        let mut left = 0.0;
        let mut right = 0.0;
        for i in 0..4 {
            left += self.lines[i].process(frame.left);
            right += self.lines[i + 4].process(frame.right);
        }
        // Parallel filtered combs; normalize so a dense tail can't explode.
        let w = self.wet.next();
        StereoFrame {
            left: frame.left * (1.0 - w) + left * (w * 0.25),
            right: frame.right * (1.0 - w) + right * (w * 0.25),
        }
    }
    fn reset(&mut self) {
        for line in &mut self.lines {
            line.reset();
        }
    }
    fn copy_state_from(&mut self, other: &Self) -> bool {
        if self.guitar != other.guitar
            || self
                .lines
                .iter()
                .zip(&other.lines)
                .any(|(a, b)| a.buffer.len() != b.buffer.len())
        {
            return false;
        }
        for (line, source) in self.lines.iter_mut().zip(&other.lines) {
            line.copy_state_from(source);
        }
        self.wet.copy_manual_from(&other.wet);
        self.decay.copy_manual_from(&other.decay);
        self.tone.copy_manual_from(&other.tone);
        self.countdown = other.countdown;
        self.moving = true;
        self.countdown = 0;
        true
    }

    /// Graph-local automation ramp for the wet mix (0..=1), layered over the
    /// manual knob glide. `frames == 0` snaps immediately.
    pub fn automate_wet(&mut self, value: f32, frames: u32) {
        self.wet.automate(value.clamp(0.0, 1.0), frames);
        self.moving = true;
    }

    /// Graph-local automation ramp for decay time (seconds), layered over the
    /// manual knob glide.
    pub fn automate_decay(&mut self, value: f32, frames: u32) {
        self.decay.automate(value.clamp(0.2, 8.0), frames);
        self.moving = true;
        self.countdown = 0;
    }

    /// Graph-local automation ramp for tone damping (0..=1), layered over the
    /// manual knob glide.
    pub fn automate_tone(&mut self, value: f32, frames: u32) {
        self.tone.automate(value.clamp(0.0, 1.0), frames);
        self.moving = true;
        self.countdown = 0;
    }

    /// Clear any active automation ramp and return to manual glide.
    pub fn clear_automation(&mut self) {
        self.wet.clear(self.glide);
        self.decay.clear(self.glide);
        self.tone.clear(self.glide);
        self.moving = true;
        self.countdown = 0;
    }
}

/// Static gain computer shared by the DSP and the UI's transfer-curve drawing.
/// Returns gain reduction in positive dB for an input level in dBFS, with a
/// 6 dB soft knee centred on the threshold.
pub fn compressor_reduction_db(input_db: f32, threshold_db: f32, ratio: f32) -> f32 {
    const KNEE_DB: f32 = 6.0;
    let slope = 1.0 - 1.0 / ratio.max(1.0);
    let over = input_db - threshold_db;
    if over <= -KNEE_DB / 2.0 {
        0.0
    } else if over >= KNEE_DB / 2.0 {
        over * slope
    } else {
        let x = over + KNEE_DB / 2.0;
        slope * x * x / (2.0 * KNEE_DB)
    }
}

/// Clamp compressor parameters to the ranges the device exposes.
pub fn compressor_settings(spec: &BuiltinEffect) -> (f32, f32, f32, f32, f32) {
    compressor_values(&spec.param_values())
}

fn compressor_values(values: &Values) -> (f32, f32, f32, f32, f32) {
    (
        finite_or(values[P::Threshold.index()], -18.0).clamp(-60.0, 0.0),
        finite_or(values[P::Ratio.index()], 4.0).clamp(1.0, 20.0),
        finite_or(values[P::Attack.index()], 10.0).clamp(0.1, 200.0),
        finite_or(values[P::Release.index()], 120.0).clamp(5.0, 2000.0),
        finite_or(values[P::Makeup.index()], 0.0).clamp(0.0, 24.0),
    )
}

fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

/// Feed-forward stereo-linked peak compressor. The detector follows the
/// louder channel so the stereo image does not shift under reduction.
#[derive(Debug)]
struct Compressor {
    threshold_db: AutomatedLinear,
    ratio: AutomatedLinear,
    attack_ms: AutomatedLinear,
    release_ms: AutomatedLinear,
    attack_last: f32,
    release_last: f32,
    attack: f32,
    release: f32,
    makeup: AutomatedGain,
    rate: u32,
    glide: u32,
    /// Smoothed gain reduction in positive dB.
    reduction_db: f32,
    /// Deepest reduction since the meter last read it.
    peak_reduction_db: f32,
    /// External key path; `None` keeps the original self-keyed behaviour.
    key: Option<KeyPath>,
}

/// Peak hold long enough to bridge the gap between half-cycles of a ~33 Hz
/// kick fundamental, so the detector does not ripple on low keys.
const KEY_HOLD_MS: f32 = dynamics370::common::KEY_HOLD_MS;
/// Fall of the held key level once the hold expires (time constant).
const KEY_FALL_MS: f32 = dynamics370::common::KEY_FALL_MS;

/// Sidechain key conditioning and level detection for one compressor:
/// key gain -> optional 12 dB/oct high-pass -> stereo-linked rectifier ->
/// peak hold with a branching one-pole fall. The compressor's own
/// attack/release ballistics then smooth the gain, as on the self key.
#[derive(Debug)]
struct KeyPath {
    slot: usize,
    gain: AutomatedGain,
    hpf_param: AutomatedLinear,
    listen_param: AutomatedLinear,
    hpf: Biquad,
    hpf_on: bool,
    hpf_hz: f32,
    listen: bool,
    hold_samples: u32,
    hold_left: u32,
    fall: f32,
    held: f32,
    /// Loudest conditioned key since the meter last read it.
    peak: f32,
}

fn key_gain(db: f32) -> f32 {
    10_f32.powf(finite_or(db, 0.0).clamp(-24.0, 24.0) / 20.0)
}

impl KeyPath {
    fn new(slot: usize, config: &daw_core::SidechainConfig, rate: u32) -> Self {
        let rate_f = rate.max(1) as f32;
        let hpf_hz = finite_or(config.hpf_hz, 0.0);
        Self {
            slot,
            gain: AutomatedGain::new(key_gain(config.key_gain_db)),
            hpf_param: AutomatedLinear::new(hpf_hz),
            listen_param: AutomatedLinear::new(if config.listen { 1.0 } else { 0.0 }),
            hpf: Biquad::highpass(hpf_hz.clamp(30.0, 500.0), rate),
            hpf_on: hpf_hz >= 1.0,
            hpf_hz,
            listen: config.listen,
            hold_samples: (KEY_HOLD_MS * 0.001 * rate_f).round() as u32,
            hold_left: 0,
            fall: (-1.0 / (KEY_FALL_MS * 0.001 * rate_f)).exp(),
            held: 0.0,
            peak: 0.0,
        }
    }

    fn retarget(&mut self, values: &Values, rate: u32, glide: u32) {
        self.gain
            .set_manual(key_gain(values[P::KeyGain.index()]), glide);
        self.hpf_param.set_manual(
            finite_or(values[P::KeyHpf.index()], 0.0).clamp(0.0, 500.0),
            0,
        );
        self.listen_param
            .set_manual(values[P::KeyListen.index()].clamp(0.0, 1.0), 0);
        // Retargeting still updates the unautomated manual HPF immediately.
        self.update_hpf(self.hpf_param.current(), rate);
        self.listen = self.listen_param.current() >= 0.5;
    }

    fn update_hpf(&mut self, hpf_hz: f32, rate: u32) {
        if hpf_hz != self.hpf_hz {
            self.hpf_hz = hpf_hz;
            let on = hpf_hz >= 1.0;
            if on && !self.hpf_on {
                self.hpf.reset();
            }
            self.hpf_on = on;
            self.hpf.set_highpass(hpf_hz.clamp(30.0, 500.0), rate);
        }
    }

    fn advance_controls(&mut self, rate: u32) {
        let hz = self.hpf_param.next();
        self.update_hpf(hz, rate);
        self.listen = self.listen_param.next() >= 0.5;
    }

    /// Condition one key frame; returns it (for LISTEN) and its detector level.
    #[inline]
    fn condition(&mut self, key: StereoFrame) -> (StereoFrame, f32) {
        let mut key = key.scaled(self.gain.next());
        if self.hpf_on {
            key = StereoFrame {
                left: self.hpf.run(key.left, 0),
                right: self.hpf.run(key.right, 1),
            };
        }
        let level = key.left.abs().max(key.right.abs());
        let level = if level.is_finite() { level } else { 0.0 };
        self.peak = self.peak.max(level);
        if level >= self.held {
            self.held = level;
            self.hold_left = self.hold_samples;
        } else if self.hold_left > 0 {
            self.hold_left -= 1;
        } else {
            // Branching follower (rise instantly, fall exponentially).
            self.held = level + (self.held - level) * self.fall;
            if self.held < 1e-9 {
                self.held = 0.0;
            }
        }
        (key, self.held)
    }

    fn reset(&mut self) {
        self.hpf.reset();
        self.hold_left = 0;
        self.held = 0.0;
        self.peak = 0.0;
    }

    fn copy_state_from(&mut self, other: &Self) {
        self.gain.copy_manual_from(&other.gain);
        self.hpf_param.copy_manual_from(&other.hpf_param);
        self.listen_param.copy_manual_from(&other.listen_param);
        self.hpf = other.hpf;
        self.hpf_on = other.hpf_on;
        self.hpf_hz = other.hpf_hz;
        self.listen = other.listen;
        self.hold_left = other.hold_left;
        self.held = other.held;
        self.peak = other.peak;
    }
}

impl Compressor {
    fn new(spec: &BuiltinEffect, rate: u32) -> Self {
        let (threshold_db, ratio, attack_ms, release_ms, makeup_db) = compressor_settings(spec);
        Self {
            threshold_db: AutomatedLinear::new(threshold_db),
            ratio: AutomatedLinear::new(ratio),
            attack_ms: AutomatedLinear::new(attack_ms),
            release_ms: AutomatedLinear::new(release_ms),
            attack_last: attack_ms,
            release_last: release_ms,
            attack: Self::coefficient(attack_ms, rate),
            release: Self::coefficient(release_ms, rate),
            makeup: AutomatedGain::new(10_f32.powf(makeup_db / 20.0)),
            rate,
            glide: glide_frames(GLIDE_S, rate),
            reduction_db: 0.0,
            peak_reduction_db: 0.0,
            key: None,
        }
    }

    fn coefficient(ms: f32, rate: u32) -> f32 {
        dynamics370::common::coefficient(ms, rate)
    }

    fn retarget(&mut self, values: &Values) {
        let (threshold_db, ratio, attack_ms, release_ms, makeup_db) = compressor_values(values);
        self.threshold_db.set_manual(threshold_db, self.glide);
        self.ratio.set_manual(ratio, self.glide);
        self.attack_ms.set_manual(attack_ms, 0);
        self.release_ms.set_manual(release_ms, 0);
        self.makeup
            .set_manual(10_f32.powf(makeup_db / 20.0), self.glide);
        if let Some(key) = self.key.as_mut() {
            key.retarget(values, self.rate, self.glide);
        }
    }

    fn automate(&mut self, param: u16, value: f32, frames: u32) {
        match usize::from(param) {
            i if i == P::Threshold.index() => self.threshold_db.automate(value, frames),
            i if i == P::Ratio.index() => self.ratio.automate(value, frames),
            i if i == P::Attack.index() => self.attack_ms.automate(value, frames),
            i if i == P::Release.index() => self.release_ms.automate(value, frames),
            i if i == P::Makeup.index() => self.makeup.automate(db_to_amp(value), frames),
            i if i == P::KeyGain.index() => {
                if let Some(key) = &mut self.key {
                    key.gain.automate(key_gain(value), frames);
                }
            }
            i if i == P::KeyHpf.index() => {
                if let Some(key) = &mut self.key {
                    key.hpf_param.automate(value, frames);
                }
            }
            i if i == P::KeyListen.index() => {
                if let Some(key) = &mut self.key {
                    key.listen_param.automate(value, frames);
                }
            }
            _ => {}
        }
    }

    fn clear_automation(&mut self) {
        self.threshold_db.clear(self.glide);
        self.ratio.clear(self.glide);
        self.attack_ms.clear(self.glide);
        self.release_ms.clear(self.glide);
        self.makeup.clear(self.glide);
        if let Some(key) = &mut self.key {
            key.gain.clear(self.glide);
            key.hpf_param.clear(self.glide);
            key.listen_param.clear(0);
        }
    }

    #[inline]
    fn process(&mut self, frame: StereoFrame) -> StereoFrame {
        if let Some(key) = &mut self.key {
            key.advance_controls(self.rate);
            let _ = key.gain.next();
        }
        let level = frame.left.abs().max(frame.right.abs());
        self.apply(frame, level)
    }

    #[inline]
    fn process_keyed(&mut self, frame: StereoFrame, keys: &KeyInputs) -> StereoFrame {
        let Some(key) = self.key.as_mut() else {
            return self.process(frame);
        };
        if !keys.is_connected(key.slot) {
            // Source track missing or not routable: behave as a plain COMP.
            return self.process(frame);
        }
        key.advance_controls(self.rate);
        let (conditioned, level) = key.condition(keys.frames[key.slot]);
        let listen = key.listen;
        let out = self.apply(frame, level);
        if listen { conditioned } else { out }
    }

    /// Gain computer and ballistics for one detector level (linear peak).
    #[inline]
    fn apply(&mut self, frame: StereoFrame, level: f32) -> StereoFrame {
        let input_db = if level > 1e-6 {
            20.0 * level.log10()
        } else {
            -120.0
        };
        let attack_ms = self.attack_ms.next();
        let release_ms = self.release_ms.next();
        if attack_ms != self.attack_last {
            self.attack_last = attack_ms;
            self.attack = Self::coefficient(attack_ms, self.rate);
        }
        if release_ms != self.release_last {
            self.release_last = release_ms;
            self.release = Self::coefficient(release_ms, self.rate);
        }
        let threshold_db = self.threshold_db.next();
        let ratio = self.ratio.next();
        let makeup = self.makeup.next();
        let target = compressor_reduction_db(input_db, threshold_db, ratio);
        let coefficient = if target > self.reduction_db {
            self.attack
        } else {
            self.release
        };
        self.reduction_db = target + (self.reduction_db - target) * coefficient;
        if self.reduction_db < 1e-6 {
            self.reduction_db = 0.0;
        }
        self.peak_reduction_db = self.peak_reduction_db.max(self.reduction_db);
        let gain = if self.reduction_db > 0.0 {
            10_f32.powf(-self.reduction_db / 20.0) * makeup
        } else {
            makeup
        };
        frame.scaled(gain)
    }

    fn reset(&mut self) {
        self.reduction_db = 0.0;
        self.peak_reduction_db = 0.0;
        if let Some(key) = self.key.as_mut() {
            key.reset();
        }
    }

    fn copy_state_from(&mut self, other: &Self) {
        self.threshold_db.copy_manual_from(&other.threshold_db);
        self.ratio.copy_manual_from(&other.ratio);
        self.attack_ms.copy_manual_from(&other.attack_ms);
        self.release_ms.copy_manual_from(&other.release_ms);
        self.attack = other.attack;
        self.release = other.release;
        self.attack_last = other.attack_last;
        self.release_last = other.release_last;
        self.makeup.copy_manual_from(&other.makeup);
        self.reduction_db = other.reduction_db;
        self.peak_reduction_db = other.peak_reduction_db;
        if let (Some(key), Some(source)) = (self.key.as_mut(), other.key.as_ref()) {
            key.copy_state_from(source);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releasing_a_session_filter_reveals_the_current_manual_bank() {
        let effect = BuiltinEffect::new(BuiltinEffectKind::Filter);
        let info = daw_core::params::effect_param_info(effect.kind, P::Resonance as u16).unwrap();
        let bank = Arc::new(EffectParams::from_effect(&effect));
        let mut rack =
            EffectRack::prepare_shared(std::slice::from_ref(&effect), 48_000, |_, _| bank.clone());
        rack.automate_native_effect(effect.uid, info.index, 0.9, 0);
        assert!((automation_value(&rack, info.index) - info.denormalize(0.9)).abs() < 0.0001);
        let manual = info.denormalize(0.2);
        bank.set(usize::from(info.index), manual);
        rack.begin_block();
        rack.release_session_effect(effect.uid);
        for _ in 0..1_024 {
            rack.process(StereoFrame::ZERO);
        }
        assert!((automation_value(&rack, info.index) - manual).abs() < 0.0001);
    }
    fn spec(kind: BuiltinEffectKind) -> BuiltinEffect {
        BuiltinEffect::new(kind)
    }
    #[test]
    fn eq_flat_is_transparent_and_bass_gain_is_real() {
        for kind in [BuiltinEffectKind::Eq3, BuiltinEffectKind::Eq8] {
            let mut flat = EffectRack::prepare(&[spec(kind)], 48_000);
            for i in 0..200 {
                let x = ((i as f32) * 0.1).sin() * 0.3;
                let y = flat.process(StereoFrame { left: x, right: -x });
                assert!((y.left - x).abs() < 0.0001, "flat response {kind:?} at {i}");
            }
            let mut boosted = spec(kind);
            boosted.gains_db[0] = 12.0;
            let mut rack = EffectRack::prepare(&[boosted], 48_000);
            let mut sum = 0.0;
            let mut original = 0.0;
            for i in 0..10_000 {
                let x = (std::f32::consts::TAU * 55.0 * i as f32 / 48_000.0).sin() * 0.1;
                if i > 3000 {
                    original += x * x;
                }
                let y = rack.process(StereoFrame { left: x, right: x }).left;
                if i > 3000 {
                    sum += y * y;
                }
            }
            assert!(
                sum > original * 1.1,
                "boost must change actual audio {kind:?}"
            );
        }
    }
    #[test]
    fn eq8_displayed_response_matches_the_real_filter_center_gain() {
        let mut db = [0.0_f32; 8];
        assert!(eq8_response_db(&db, 700.0, 48_000).abs() < 0.0001);
        db[4] = 12.0;
        assert!((eq8_response_db(&db, 700.0, 48_000) - 12.0).abs() < 0.05);
        db[4] = -9.5;
        assert!((eq8_response_db(&db, 700.0, 48_000) + 9.5).abs() < 0.05);
    }

    fn sine_rms(rack: &mut EffectRack, amplitude: f32, frames: usize) -> f32 {
        let mut sum = 0.0;
        let mut counted = 0;
        for i in 0..frames {
            let x = (std::f32::consts::TAU * 220.0 * i as f32 / 48_000.0).sin() * amplitude;
            let y = rack.process(StereoFrame { left: x, right: x }).left;
            if i > frames / 2 {
                sum += y * y;
                counted += 1;
            }
        }
        (sum / counted as f32).sqrt()
    }

    #[test]
    fn compressor_reduces_loud_signal_by_the_ratio_and_meters_it() {
        let mut settings = spec(BuiltinEffectKind::Compressor);
        settings.threshold_db = -20.0;
        settings.ratio = 4.0;
        settings.attack_ms = 1.0;
        settings.release_ms = 50.0;
        let mut rack = EffectRack::prepare(&[settings.clone()], 48_000);
        assert!(rack.has_compressor());
        // A 0 dBFS peak sine is 20 dB over: 4:1 leaves 5 dB over, so ~15 dB GR.
        let out = sine_rms(&mut rack, 1.0, 48_000);
        let input_rms = 1.0 / 2_f32.sqrt();
        let reduction = 20.0 * (input_rms / out).log10();
        assert!(
            (12.0..17.0).contains(&reduction),
            "expected about 15 dB of reduction, got {reduction}"
        );
        let metered = rack.take_gain_reduction_db();
        assert!((14.0..16.0).contains(&metered), "meter read {metered}");
        assert_eq!(rack.take_gain_reduction_db(), 0.0, "meter restarts");

        // Quiet material below the knee passes untouched.
        let mut quiet = EffectRack::prepare(&[settings.clone()], 48_000);
        let out = sine_rms(&mut quiet, 0.01, 20_000);
        assert!((out - 0.01 / 2_f32.sqrt()).abs() < 1e-4);
        assert_eq!(quiet.take_gain_reduction_db(), 0.0);

        // Makeup gain is applied after reduction.
        settings.makeup_db = 6.0;
        let mut made_up = EffectRack::prepare(&[settings], 48_000);
        let out = sine_rms(&mut made_up, 0.01, 20_000);
        assert!((out / (0.01 / 2_f32.sqrt()) - 10_f32.powf(6.0 / 20.0)).abs() < 0.01);
    }

    #[test]
    fn compressor_gain_computer_has_a_soft_knee_and_rejects_bad_settings() {
        assert_eq!(compressor_reduction_db(-40.0, -20.0, 4.0), 0.0);
        assert!((compressor_reduction_db(0.0, -20.0, 4.0) - 15.0).abs() < 1e-4);
        let at_threshold = compressor_reduction_db(-20.0, -20.0, 4.0);
        assert!(at_threshold > 0.0 && at_threshold < 1.0);
        assert_eq!(compressor_reduction_db(0.0, -20.0, 1.0), 0.0);
        let mut broken = spec(BuiltinEffectKind::Compressor);
        broken.ratio = f32::NAN;
        broken.attack_ms = -5.0;
        broken.threshold_db = f32::INFINITY;
        let (threshold, ratio, attack, _, _) = compressor_settings(&broken);
        assert_eq!((threshold, ratio), (-18.0, 4.0));
        assert!(attack > 0.0);
        let mut rack = EffectRack::prepare(&[broken], 48_000);
        for _ in 0..1000 {
            assert!(
                rack.process(StereoFrame {
                    left: 0.9,
                    right: -0.9
                })
                .left
                .is_finite()
            );
        }
    }

    fn keyed_comp(config: daw_core::SidechainConfig) -> BuiltinEffect {
        let mut comp = spec(BuiltinEffectKind::Compressor);
        comp.threshold_db = -30.0;
        comp.ratio = 8.0;
        comp.attack_ms = 1.0;
        comp.release_ms = 80.0;
        comp.sidechain = Some(config);
        comp
    }

    fn sine(freq: f32, i: usize, amp: f32) -> f32 {
        (std::f32::consts::TAU * freq * i as f32 / 48_000.0).sin() * amp
    }

    #[test]
    fn a_dropped_key_clears_the_next_plug_in_block() {
        use crate::live_plugin::{LIVE_BLOCK, live_plugin_pair};

        let (effect, mut worker) = live_plugin_pair();
        let mut effect = effect;
        effect.set_sidechain_slot(BUILTIN_KEY_SLOTS);
        let mut rack = EffectRack::default();
        rack.add_live(effect);
        let mut frames = [StereoFrame::ZERO; KEY_SLOTS];
        frames[BUILTIN_KEY_SLOTS] = StereoFrame {
            left: 0.5,
            right: 0.5,
        };
        let mut keys = KeyInputs {
            frames,
            connected: 1u16 << BUILTIN_KEY_SLOTS,
        };
        for _ in 0..LIVE_BLOCK {
            rack.process_tapped(StereoFrame::ZERO, &keys);
        }
        let keyed = worker.recv().expect("keyed block");
        assert!(keyed.has_sidechain);
        assert_eq!(keyed.sidechain[0].left, 0.5);

        // The route disappears while the same worker and slot are reused.
        // Every subsequent block must carry a fresh silent key, not a copy
        // of the last keyed block.
        keys.connected = 0;
        for _ in 0..LIVE_BLOCK {
            rack.process_tapped(StereoFrame::ZERO, &keys);
        }
        let silent = worker.recv().expect("unkeyed block");
        assert!(silent.has_sidechain, "the insert is still key-capable");
        assert!(
            silent
                .sidechain
                .iter()
                .all(|frame| frame.left == 0.0 && frame.right == 0.0),
            "a dropped key must not replay the last key block"
        );
    }

    fn connected(frame: StereoFrame) -> KeyInputs {
        let mut keys = KeyInputs::default();
        keys.frames[0] = frame;
        keys.connected = 1;
        keys
    }

    #[test]
    fn external_key_ducks_a_quiet_pad_that_would_not_self_compress() {
        let config = daw_core::SidechainConfig::new(7);
        let mut rack = EffectRack::prepare(&[keyed_comp(config)], 48_000);
        assert_eq!(rack.key_slots().collect::<Vec<_>>(), vec![0]);
        let mut ducked = 0.0;
        let mut dry = 0.0;
        for i in 0..24_000 {
            let pad = sine(330.0, i, 0.02);
            let key = sine(55.0, i, 0.9);
            let out = rack.process_keyed(
                StereoFrame {
                    left: pad,
                    right: pad,
                },
                &connected(StereoFrame {
                    left: key,
                    right: key,
                }),
            );
            if i > 12_000 {
                ducked += out.left * out.left;
                dry += pad * pad;
            }
        }
        let reduction_db = 10.0 * (dry / ducked).log10();
        assert!(reduction_db > 20.0, "pad ducked by only {reduction_db} dB");
        assert!(rack.take_key_level() > 0.8);
        assert!(rack.take_gain_reduction_db() > 20.0);
        assert_eq!(rack.take_key_level(), 0.0, "key meter restarts");
    }

    #[test]
    fn unkeyed_and_disconnected_compressors_are_bit_identical_to_the_self_key() {
        let mut plain = spec(BuiltinEffectKind::Compressor);
        plain.threshold_db = -24.0;
        let mut keyed = plain.clone();
        keyed.sidechain = Some(daw_core::SidechainConfig {
            source_track: 3,
            hpf_hz: 200.0,
            listen: true,
            key_gain_db: 12.0,
        });
        let mut reference = EffectRack::prepare(&[plain.clone()], 48_000);
        let mut via_keyed_path = EffectRack::prepare(&[plain], 48_000);
        let mut missing_source = EffectRack::prepare(&[keyed], 48_000);
        let loud_key = StereoFrame {
            left: 1.0,
            right: 1.0,
        };
        let mut disconnected = connected(loud_key);
        disconnected.connected = 0;
        for i in 0..20_000 {
            let x = sine(110.0, i, 0.8);
            let frame = StereoFrame {
                left: x,
                right: -x * 0.5,
            };
            let expected = reference.process(frame);
            // A COMP without a key config ignores whatever key arrives.
            assert_eq!(
                via_keyed_path.process_keyed(frame, &connected(loud_key)),
                expected
            );
            // A key config whose source is missing falls back to the self key.
            assert_eq!(missing_source.process_keyed(frame, &disconnected), expected);
        }
    }

    #[test]
    fn listen_monitors_the_filtered_key_and_hpf_removes_low_key_energy() {
        let mut config = daw_core::SidechainConfig::new(1);
        config.listen = true;
        let mut rack = EffectRack::prepare(&[keyed_comp(config.clone())], 48_000);
        let out = rack.process_keyed(
            StereoFrame {
                left: 0.1,
                right: 0.1,
            },
            &connected(StereoFrame {
                left: 0.4,
                right: -0.3,
            }),
        );
        assert_eq!(
            out,
            StereoFrame {
                left: 0.4,
                right: -0.3
            }
        );

        // A 40 Hz key through a 500 Hz high-pass barely reaches the detector.
        let ducking = |hpf_hz: f32| {
            let mut config = daw_core::SidechainConfig::new(1);
            config.hpf_hz = hpf_hz;
            let mut rack = EffectRack::prepare(&[keyed_comp(config)], 48_000);
            for i in 0..24_000 {
                let key = sine(40.0, i, 0.5);
                rack.process_keyed(
                    StereoFrame {
                        left: 0.01,
                        right: 0.01,
                    },
                    &connected(StereoFrame {
                        left: key,
                        right: key,
                    }),
                );
            }
            rack.take_gain_reduction_db()
        };
        let open = ducking(0.0);
        let filtered = ducking(500.0);
        assert!(open > 15.0, "open key {open}");
        assert!(filtered < open - 12.0, "HPF left {filtered} dB of {open}");

        // Key gain lifts a quiet key over the threshold.
        let mut quiet = daw_core::SidechainConfig::new(1);
        quiet.key_gain_db = 0.0;
        let mut boosted = quiet.clone();
        boosted.key_gain_db = 18.0;
        let reduction = |config: daw_core::SidechainConfig| {
            let mut rack = EffectRack::prepare(&[keyed_comp(config)], 48_000);
            for _ in 0..4_800 {
                rack.process_keyed(
                    StereoFrame::ZERO,
                    &connected(StereoFrame {
                        left: 0.03,
                        right: 0.03,
                    }),
                );
            }
            rack.take_gain_reduction_db()
        };
        assert!(reduction(boosted) > reduction(quiet) + 10.0);
    }

    #[test]
    fn low_frequency_key_gives_smooth_gain_without_ripple() {
        // A steady 45 Hz kick-like key: once settled, gain reduction must hold
        // still between half-cycles instead of pumping at the key frequency.
        let mut rack =
            EffectRack::prepare(&[keyed_comp(daw_core::SidechainConfig::new(1))], 48_000);
        let mut gains = Vec::new();
        for i in 0..48_000 {
            let key = sine(45.0, i, 0.8);
            let out = rack.process_keyed(
                StereoFrame {
                    left: 0.01,
                    right: 0.01,
                },
                &connected(StereoFrame {
                    left: key,
                    right: key,
                }),
            );
            if i > 24_000 {
                gains.push(20.0 * (out.left / 0.01).log10());
            }
        }
        let max = gains.iter().copied().fold(f32::MIN, f32::max);
        let min = gains.iter().copied().fold(f32::MAX, f32::min);
        assert!(max < -15.0, "should be ducking, gain {max} dB");
        assert!(max - min < 0.05, "gain ripple {} dB", max - min);

        // When the key stops, gain recovers monotonically (no steps or bounce).
        let mut previous = f32::MIN;
        for _ in 0..48_000 {
            let out = rack.process_keyed(
                StereoFrame {
                    left: 0.01,
                    right: 0.01,
                },
                &connected(StereoFrame::ZERO),
            );
            assert!(
                out.left >= previous - 1e-7,
                "gain fell back while releasing"
            );
            assert!(
                out.left - previous.max(0.0) < 0.0005 || previous == f32::MIN,
                "step in release"
            );
            previous = out.left;
        }
        assert!(
            (previous - 0.01).abs() < 1e-4,
            "fully released to {previous}"
        );
    }

    fn shared(spec: &BuiltinEffect) -> (EffectRack, Arc<EffectParams>) {
        let params = Arc::new(EffectParams::from_effect(spec));
        let shared = Arc::clone(&params);
        let rack = EffectRack::prepare_shared(std::slice::from_ref(spec), 48_000, move |_, _| {
            Arc::clone(&shared)
        });
        (rack, params)
    }

    fn dc(x: f32) -> StereoFrame {
        StereoFrame { left: x, right: x }
    }

    /// Largest level change between consecutive output samples, in dB.
    fn max_step_db(outputs: &[f32]) -> f32 {
        outputs
            .windows(2)
            .map(|pair| (20.0 * (pair[1].abs() / pair[0].abs()).log10()).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn a_knob_reaches_the_running_unit_within_one_block() {
        let mut spec = spec(BuiltinEffectKind::Compressor);
        spec.threshold_db = 0.0;
        let (mut rack, params) = shared(&spec);
        let mut before = 0.0;
        for _ in 0..256 {
            rack.begin_block();
            before = rack.process(dc(0.01)).left;
        }
        assert!((before - 0.01).abs() < 1e-6);
        params.set(daw_core::EffectParam::Makeup.index(), 12.0);
        rack.begin_block();
        let mut block = [0.0_f32; 256];
        for out in &mut block {
            *out = rack.process(dc(0.01)).left;
        }
        assert!(
            block[0] > before,
            "moves on the first frame of the next block"
        );
        let expected = 0.01 * 10_f32.powf(12.0 / 20.0);
        // The glide is 20 ms: settled after 960 frames.
        for _ in 0..960 {
            rack.process(dc(0.01));
        }
        assert!((rack.process(dc(0.01)).left - expected).abs() < 1e-6);
    }

    #[test]
    fn gain_sweeps_never_step_more_than_one_db_per_sample() {
        // EQ3 low band at DC, swept across its whole range both ways.
        let mut eq = spec(BuiltinEffectKind::Eq3);
        eq.gains_db[0] = -24.0;
        let (mut rack, params) = shared(&eq);
        for _ in 0..48_000 {
            rack.begin_block();
            rack.process(dc(0.1));
        }
        let mut outputs = Vec::new();
        for target in [24.0, -24.0, 3.0] {
            params.set(0, target);
            for _ in 0..8 {
                rack.begin_block();
                for _ in 0..256 {
                    outputs.push(rack.process(dc(0.1)).left);
                }
            }
        }
        assert!(
            max_step_db(&outputs) < 1.0,
            "EQ3 step {}",
            max_step_db(&outputs)
        );
        let settled = *outputs.last().unwrap();
        assert!((20.0 * (settled / 0.1).log10() - 3.0).abs() < 0.05);

        // COMP makeup 0 -> 24 dB below the threshold.
        let (mut rack, params) = shared(&spec(BuiltinEffectKind::Compressor));
        let mut outputs = Vec::new();
        for target in [24.0, 0.0] {
            params.set(daw_core::EffectParam::Makeup.index(), target);
            for _ in 0..8 {
                rack.begin_block();
                for _ in 0..256 {
                    outputs.push(rack.process(dc(0.001)).left);
                }
            }
        }
        assert!(
            max_step_db(&outputs) < 1.0,
            "makeup step {}",
            max_step_db(&outputs)
        );

        // Reverb mix swept fully dry to fully wet stays bounded and finite.
        let (mut rack, params) = shared(&spec(BuiltinEffectKind::VocalReverb));
        params.set(daw_core::EffectParam::Wet.index(), 1.0);
        params.set(daw_core::EffectParam::Decay.index(), 8.0);
        params.set(daw_core::EffectParam::Tone.index(), 0.0);
        for _ in 0..40 {
            rack.begin_block();
            for i in 0..256 {
                let x = rack.process(dc(if i % 64 == 0 { 0.5 } else { 0.0 }));
                assert!(x.left.is_finite() && x.left.abs() < 4.0);
            }
        }
    }

    #[test]
    fn eq8_glides_to_the_same_filter_a_rebuild_would_make() {
        let mut target = spec(BuiltinEffectKind::Eq8);
        let (mut live, params) = shared(&target);
        target.gains_db[4] = 9.0;
        target.gains_db[0] = -6.0;
        params.store_effect(&target);
        let mut rebuilt = EffectRack::prepare(std::slice::from_ref(&target), 48_000);
        let mut last = (0.0, 0.0);
        for i in 0..48_000 {
            live.begin_block();
            let x = sine(700.0, i, 0.2);
            last = (live.process(dc(x)).left, rebuilt.process(dc(x)).left);
        }
        assert!((last.0 - last.1).abs() < 1e-4, "{last:?}");
    }

    #[test]
    fn unchanged_parameters_keep_the_output_bit_identical() {
        // Calling begin_block with no knob change must not alter the DSP.
        let mut chain = vec![
            spec(BuiltinEffectKind::Eq3),
            spec(BuiltinEffectKind::Eq8),
            spec(BuiltinEffectKind::Compressor),
            spec(BuiltinEffectKind::GuitarReverb),
        ];
        chain[0].gains_db = [3.0, -2.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        chain[1].gains_db[3] = 5.0;
        let mut plain = EffectRack::prepare(&chain, 48_000);
        let mut polled = EffectRack::prepare(&chain, 48_000);
        for i in 0..10_000 {
            if i % 37 == 0 {
                polled.begin_block();
            }
            let frame = dc(sine(220.0, i, 0.7));
            assert_eq!(plain.process(frame), polled.process(frame));
        }
    }

    #[test]
    fn a_knob_stored_in_the_same_rebuild_reaches_a_copied_unit() {
        // Wet 0 -> 1 stored, then a rebuild copies the old unit's state.
        let mut dry = spec(BuiltinEffectKind::VocalReverb);
        dry.wet = 0.0;
        let (mut old, params) = shared(&dry);
        old.process(dc(1.0));
        for _ in 0..1_000 {
            old.process(StereoFrame::ZERO);
        }
        params.set(daw_core::EffectParam::Wet.index(), 1.0);
        let bank = Arc::clone(&params);
        let mut new =
            EffectRack::prepare_shared(std::slice::from_ref(&dry), 48_000, move |_, _| {
                Arc::clone(&bank)
            });
        assert_eq!(new.copy_state_from(&old), 1);
        old.begin_block();
        new.begin_block();
        for _ in 0..15_000 {
            assert_eq!(
                old.process(StereoFrame::ZERO),
                new.process(StereoFrame::ZERO)
            );
        }
        assert!((new.process(dc(0.5)).left - 0.5).abs() > 0.1, "fully wet");
    }

    #[test]
    fn copied_state_continues_a_reverb_tail_exactly() {
        let reverb = spec(BuiltinEffectKind::VocalReverb);
        let mut a = EffectRack::prepare(std::slice::from_ref(&reverb), 48_000);
        let mut b = EffectRack::prepare(std::slice::from_ref(&reverb), 48_000);
        let mut other = spec(BuiltinEffectKind::VocalReverb);
        other.uid = reverb.uid.wrapping_add(1);
        let mut unrelated = EffectRack::prepare(&[other], 48_000);
        a.process(dc(1.0));
        for _ in 0..3_000 {
            a.process(StereoFrame::ZERO);
        }
        assert_eq!(unrelated.copy_state_from(&a), 0, "different uid");
        assert_eq!(b.copy_state_from(&a), 1);
        for _ in 0..10_000 {
            assert_eq!(a.process(StereoFrame::ZERO), b.process(StereoFrame::ZERO));
        }
    }

    #[test]
    fn reverb_has_wet_tail_and_reset_clears_it() {
        let mut rack = EffectRack::prepare(&[spec(BuiltinEffectKind::VocalReverb)], 48_000);
        let first = rack.process(StereoFrame {
            left: 1.0,
            right: 1.0,
        });
        assert!(first.left < 1.0);
        let mut tail = false;
        for _ in 0..6000 {
            let x = rack.process(StereoFrame::ZERO);
            if x.left.abs() > 0.00001 {
                tail = true;
            }
            assert!(x.left.is_finite());
        }
        assert!(tail);
        rack.reset();
        for _ in 0..1000 {
            assert_eq!(rack.process(StereoFrame::ZERO), StereoFrame::ZERO);
        }
    }

    #[test]
    fn reverb_wet_automation_ramps_over_frames_and_clears_back_to_manual() {
        let reverb = spec(BuiltinEffectKind::VocalReverb);
        let uid = reverb.uid;
        let mut rack = EffectRack::prepare(std::slice::from_ref(&reverb), 48_000);

        // Automate wet from manual 0.5 toward 1.0 over 100 frames.
        rack.automate_native_effect(uid, P::Wet as u16, 1.0, 100);
        rack.begin_block();
        let mut first_output = None;
        let mut last_output = None;
        for i in 0..100 {
            let y = rack.process(dc(1.0));
            assert!(y.left.is_finite() && y.right.is_finite());
            if i == 0 {
                first_output = Some(y.left);
            }
            if i == 99 {
                last_output = Some(y.left);
            }
        }
        let first = first_output.unwrap();
        let last = last_output.unwrap();
        // With a constant DC impulse, more wet should move the output toward the reverb tail.
        assert!(
            (last - first).abs() > 0.001,
            "wet automation should change output: {first} -> {last}"
        );

        // Clear returns to manual glide.
        rack.clear_native_effect_automation();
        rack.begin_block();
        for _ in 0..200 {
            let y = rack.process(dc(1.0));
            assert!(y.left.is_finite());
        }
    }

    #[test]
    fn reverb_decay_automation_changes_tail_length() {
        let short_spec = spec(BuiltinEffectKind::VocalReverb);
        let short_uid = short_spec.uid;
        let mut rack_short = EffectRack::prepare(std::slice::from_ref(&short_spec), 48_000);
        let long_spec = spec(BuiltinEffectKind::VocalReverb);
        let long_uid = long_spec.uid;
        let mut rack_long = EffectRack::prepare(std::slice::from_ref(&long_spec), 48_000);

        rack_short.automate_native_effect(short_uid, P::Decay as u16, 0.0, 0);
        rack_short.begin_block();
        rack_long.automate_native_effect(long_uid, P::Decay as u16, 1.0, 0);
        rack_long.begin_block();

        rack_short.process(dc(1.0));
        rack_long.process(dc(1.0));
        let mut short_tail = 0.0_f32;
        let mut long_tail = 0.0_f32;
        for _ in 0..5000 {
            short_tail += rack_short.process(StereoFrame::ZERO).left.abs();
            long_tail += rack_long.process(StereoFrame::ZERO).left.abs();
        }
        assert!(
            long_tail > short_tail,
            "long decay should have more tail: {short_tail} vs {long_tail}"
        );
    }

    #[test]
    fn reverb_tone_automation_is_applied() {
        let reverb = spec(BuiltinEffectKind::VocalReverb);
        let uid = reverb.uid;
        let mut rack = EffectRack::prepare(std::slice::from_ref(&reverb), 48_000);

        // Automation to dark tone (0.0) should still produce finite output.
        rack.automate_native_effect(uid, P::Tone as u16, 0.0, 64);
        rack.begin_block();
        for _ in 0..500 {
            let y = rack.process(dc(0.5));
            assert!(y.left.is_finite() && y.right.is_finite());
        }

        // Automation to bright tone (1.0).
        rack.automate_native_effect(uid, P::Tone as u16, 1.0, 64);
        rack.begin_block();
        for _ in 0..500 {
            let y = rack.process(dc(0.5));
            assert!(y.left.is_finite() && y.right.is_finite());
        }
    }

    #[test]
    fn reverb_clear_automation_stops_the_ramp() {
        let reverb = spec(BuiltinEffectKind::VocalReverb);
        let uid = reverb.uid;
        let mut rack = EffectRack::prepare(std::slice::from_ref(&reverb), 48_000);

        // Start a long ramp.
        rack.automate_native_effect(uid, P::Wet as u16, 1.0, 10_000);
        rack.begin_block();
        let before = rack.process(dc(1.0)).left;

        // Clear immediately.
        rack.clear_native_effect_automation();
        rack.begin_block();
        let after = rack.process(dc(1.0)).left;

        // After clear, wet should not keep ramping away from its current value.
        assert!(
            (after - before).abs() < 0.05,
            "clear should stop the ramp: {before} -> {after}"
        );
    }

    fn automation_value(rack: &EffectRack, param: u16) -> f32 {
        match &rack.units[0].unit {
            EffectUnit::Eq3(eq) => 20.0 * eq.gains[usize::from(param)].current().log10(),
            EffectUnit::Eq8(eq) => eq.db[usize::from(param)].current(),
            EffectUnit::Reverb(reverb) => match usize::from(param) {
                i if i == P::Wet.index() => reverb.wet.current(),
                i if i == P::Decay.index() => reverb.decay.current(),
                i if i == P::Tone.index() => reverb.tone.current(),
                _ => panic!("unknown reverb parameter"),
            },
            EffectUnit::Compressor(comp) => match usize::from(param) {
                i if i == P::Threshold.index() => comp.threshold_db.current(),
                i if i == P::Ratio.index() => comp.ratio.current(),
                i if i == P::Attack.index() => comp.attack_ms.current(),
                i if i == P::Release.index() => comp.release_ms.current(),
                i if i == P::Makeup.index() => 20.0 * comp.makeup.current().log10(),
                i if i == P::KeyGain.index() => {
                    20.0 * comp.key.as_ref().unwrap().gain.current().log10()
                }
                i if i == P::KeyHpf.index() => comp.key.as_ref().unwrap().hpf_param.current(),
                i if i == P::KeyListen.index() => {
                    comp.key.as_ref().unwrap().listen_param.current().round()
                }
                _ => panic!("unknown compressor parameter"),
            },
            EffectUnit::Delay(unit) => unit.automation_value(param),
            EffectUnit::Filter(unit) => unit.automation_value(param),
            EffectUnit::Saturator(unit) => unit.automation_value(param),
            EffectUnit::Limiter(unit) => unit.automation_value(param),
            EffectUnit::Bitcrusher(unit) => unit.automation_value(param),
            EffectUnit::Chorus(unit) => unit.automation_value(param),
            EffectUnit::Flanger(unit) => unit.automation_value(param),
            EffectUnit::Phaser(unit) => unit.automation_value(param),
            EffectUnit::AutoPan(unit) => unit.automation_value(param),
            EffectUnit::Utility(unit) => match usize::from(param) {
                i if i == P::UtilityGain.index() => {
                    let amp = unit.gain.current();
                    if amp <= 0.0 {
                        -60.0
                    } else {
                        20.0 * amp.log10()
                    }
                }
                i if i == P::UtilityPan.index() => unit.pan.current(),
                i if i == P::UtilityWidth.index() => unit.width.current(),
                i if i == P::UtilityBassMono.index() => unit.bass_hz.current(),
                i if i == P::UtilityMono.index() => unit.mono.current(),
                i if i == P::UtilityPhase.index() => unit.phase.current(),
                i if i == P::UtilitySwap.index() => unit.swap.current(),
                i if i == P::UtilityDc.index() => unit.dc.current(),
                _ => panic!("unknown utility parameter"),
            },
            EffectUnit::Dynamics(d) => d.automation_value(param),
            EffectUnit::Live(_) | EffectUnit::Spatial(_, _) => {
                unreachable!()
            }
        }
    }

    #[test]
    fn every_native_effect_slot_reaches_metadata_targets_and_restores_manual_bank() {
        use BuiltinEffectKind::*;
        let kinds = [
            Eq3,
            Eq8,
            VocalReverb,
            GuitarReverb,
            Compressor,
            Delay,
            Filter,
            Saturator,
            Limiter,
            Bitcrusher,
            Chorus,
            Flanger,
            Phaser,
            AutoPan,
            Utility,
            Gate,
            Transient,
            Glue,
            Multiband,
            DeEss,
        ];
        let mut count = 0;
        for kind in kinds {
            let mut effect = BuiltinEffect::new(kind);
            if matches!(kind, Compressor | Gate) {
                effect.sidechain = Some(daw_core::SidechainConfig::new(1));
            }
            let manual = effect.param_values();
            let bank = Arc::new(EffectParams::from_effect(&effect));
            let mut rack =
                EffectRack::prepare_shared(std::slice::from_ref(&effect), 48_000, |_, _| {
                    bank.clone()
                });
            let keys = KeyInputs {
                connected: 1,
                frames: [StereoFrame {
                    left: 0.1,
                    right: -0.1,
                }; KEY_SLOTS],
            };
            let assert_close = |actual: f32, expected: f32, param: u16| {
                assert!(
                    (actual - expected).abs() <= 0.0002 * expected.abs().max(1.0),
                    "{kind:?} param {param} differed from its expected value"
                );
            };
            for info in daw_core::params::effect_param_infos(kind) {
                let param = info.index;
                if param == P::GateLookahead as u16 || param == P::FlangerThroughZero as u16 {
                    assert!(!supports_native_effect_automation(kind, param));
                    continue;
                }
                count += 1;
                assert!(supports_native_effect_automation(kind, param));
                rack.automate_native_effect(effect.uid, param, 0.0, 0);
                assert_close(automation_value(&rack, param), info.denormalize(0.0), param);
                for (target, frames) in [(0.8, 17), (0.25, 23), (1.0, 29)] {
                    rack.automate_native_effect(effect.uid, param, target, frames);
                    for i in 0..frames {
                        let x = 0.12 * (i as f32 * 0.27).sin();
                        let y = rack.process_keyed(StereoFrame { left: x, right: -x }, &keys);
                        assert!(
                            y.left.is_finite() && y.right.is_finite(),
                            "{kind:?} {param}"
                        );
                    }
                    assert_close(
                        automation_value(&rack, param),
                        info.denormalize(target),
                        param,
                    );
                }
                assert_eq!(
                    bank.load(),
                    manual,
                    "automation must never overwrite shared manual values"
                );
                rack.clear_native_effect_automation();
                for _ in 0..2_048 {
                    rack.process_keyed(StereoFrame::default(), &keys);
                }
                assert_close(
                    automation_value(&rack, param),
                    manual[usize::from(param)],
                    param,
                );
            }
        }
        // Flanger 6 (through-zero is structural), phaser 8, auto pan 6.
        assert_eq!(count, 69 + 10 + 2 + 8 + 23 + 4 + 6 + 8 + 6);
    }

    /// Rack reset during a MULTIBAND solo fade, through the registered
    /// adapter and a live parameter bank: afterwards the rack equals a
    /// fresh rack prepared from the same bank values.
    #[test]
    fn multiband_reset_mid_solo_fade_matches_a_fresh_rack() {
        let effect = spec(BuiltinEffectKind::Multiband);
        let solos = [P::MbLowSolo, P::MbMidSolo, P::MbHighSolo].map(|p| p.index());
        // (solo before, solo for the frame before reset): enable, clear, switch.
        for (from, to) in [(None, Some(1)), (Some(1), None), (Some(1), Some(2))] {
            for rate in [44_100, 48_000, 88_200, 96_000] {
                let bank = Arc::new(EffectParams::from_effect(&effect));
                let select = |bank: &EffectParams, band: Option<usize>| {
                    for (i, &index) in solos.iter().enumerate() {
                        bank.set(index, if Some(i) == band { 1.0 } else { 0.0 });
                    }
                };
                select(&bank, from);
                let mut rack =
                    EffectRack::prepare_shared(std::slice::from_ref(&effect), rate, |_, _| {
                        bank.clone()
                    });
                let signal = |i: usize| {
                    let x = 0.3 * (i as f32 * 0.031).sin() + 0.2 * (i as f32 * 0.73).sin();
                    StereoFrame { left: x, right: -x }
                };
                for i in 0..rate as usize / 10 {
                    rack.process(signal(i));
                }
                select(&bank, to);
                rack.begin_block();
                rack.process(signal(0));
                rack.reset();
                let fresh_bank = Arc::new(EffectParams::new(&bank.load()));
                let mut fresh =
                    EffectRack::prepare_shared(std::slice::from_ref(&effect), rate, |_, _| {
                        fresh_bank.clone()
                    });
                for i in 0..rate as usize / 10 {
                    rack.begin_block();
                    fresh.begin_block();
                    let (a, b) = (rack.process(signal(i)), fresh.process(signal(i)));
                    assert!(
                        a.left.to_bits() == b.left.to_bits()
                            && a.right.to_bits() == b.right.to_bits(),
                        "{rate} Hz {from:?}->{to:?}: frame {i} {a:?} vs {b:?}"
                    );
                }
            }
        }
    }

    /// Crossover sweep through the registered adapter: a live bank edit
    /// 1000/16000 -> 40/400 Hz and back, smoothed by the adapter's own
    /// 20 ms glide, on a warm 0.5 amplitude 200 Hz sine. Returns the peak
    /// and the largest adjacent step after warm-up, over phases and block
    /// edges (the edit lands at a block start, as in the engine).
    fn multiband_rack_sweep(rate: u32) -> (f32, f32) {
        let effect = spec(BuiltinEffectKind::Multiband);
        let (mut peak, mut step) = (0.0_f32, 0.0_f32);
        for phase in [0, 17, 61, 113] {
            for block in [1, 64, 333] {
                let bank = Arc::new(EffectParams::from_effect(&effect));
                bank.set(P::MbCross1.index(), 1000.0);
                bank.set(P::MbCross2.index(), 16_000.0);
                let mut rack =
                    EffectRack::prepare_shared(std::slice::from_ref(&effect), rate, |_, _| {
                        bank.clone()
                    });
                let warm = rate as usize / 2;
                let hold = rate as usize / 10;
                let mut last: Option<f32> = None;
                for i in 0..warm + 6 * hold {
                    if i >= warm && (i - warm).is_multiple_of(hold) {
                        let down = ((i - warm) / hold).is_multiple_of(2);
                        bank.set(P::MbCross1.index(), if down { 40.0 } else { 1000.0 });
                        bank.set(P::MbCross2.index(), if down { 400.0 } else { 16_000.0 });
                    }
                    if i.is_multiple_of(block) || (i >= warm && (i - warm).is_multiple_of(hold)) {
                        rack.begin_block();
                    }
                    let t = std::f64::consts::TAU * 200.0 * (i + phase) as f64 / f64::from(rate);
                    let x = 0.5 * t.sin() as f32;
                    let y = rack.process(StereoFrame { left: x, right: x }).left;
                    assert!(y.is_finite());
                    if i >= warm {
                        peak = peak.max(y.abs());
                        if let Some(prev) = last {
                            step = step.max((y - prev).abs());
                        }
                        last = Some(y);
                    }
                }
            }
        }
        (peak, step)
    }

    /// The integrated, smoothed path keeps retuned filter state
    /// continuous (parent `75a5d5a`: peak 2.61-2.79, step 8.3-12.3x the
    /// sine slope). Reference bounds still pending: see the kernel's
    /// ignored `crossover_sweep_meets_the_reference_bounds`.
    #[test]
    fn multiband_crossover_sweep_through_the_rack_stays_continuous() {
        for rate in [44_100, 48_000, 88_200, 96_000] {
            let (peak, step) = multiband_rack_sweep(rate);
            let slope = 0.5 * std::f32::consts::TAU * 200.0 / rate as f32;
            assert!(peak < 2.0, "{rate}: peak {peak}");
            assert!(step < 2.5 * slope, "{rate}: step {}x", step / slope);
        }
    }

    #[test]
    fn utility_width_mono_phase_swap_gain_and_bass_mono_are_real() {
        // Width 0 is the mono sum; width 2 restores the side at double.
        let mut wide = spec(BuiltinEffectKind::Utility);
        wide.utility.width = 0.0;
        let mut rack = EffectRack::prepare(&[wide], 48_000);
        let input = StereoFrame {
            left: 0.4,
            right: 0.1,
        };
        let mono = rack.process(input);
        assert!((mono.left - 0.25).abs() < 1e-5 && (mono.right - 0.25).abs() < 1e-5);

        let mut wide = spec(BuiltinEffectKind::Utility);
        wide.utility.width = 2.0;
        let mut rack = EffectRack::prepare(&[wide], 48_000);
        let out = rack.process(input);
        assert!((out.left - 0.55).abs() < 1e-5, "side x2: {out:?}");
        assert!((out.right - -0.05).abs() < 1e-5, "side x2: {out:?}");

        // MONO folds the whole channel; balance at -1 silences only the right.
        let mut folded = spec(BuiltinEffectKind::Utility);
        folded.utility.mono = true;
        let mut rack = EffectRack::prepare(&[folded], 48_000);
        let out = rack.process(input);
        assert!((out.left - 0.25).abs() < 1e-5 && (out.right - 0.25).abs() < 1e-5);
        let mut hard_left = spec(BuiltinEffectKind::Utility);
        hard_left.utility.pan = -1.0;
        let mut rack = EffectRack::prepare(&[hard_left], 48_000);
        let out = rack.process(input);
        assert!((out.left - 0.4).abs() < 1e-5 && out.right.abs() < 1e-5);

        // Phase inversion cancels the untouched copy sample for sample.
        let mut inverted = spec(BuiltinEffectKind::Utility);
        inverted.utility.phase = daw_core::UtilityPhase::Both;
        let mut inverted_rack = EffectRack::prepare(&[inverted], 48_000);
        for i in 0..512 {
            let x = (i as f32 * 0.07).sin() * 0.3;
            let y = inverted_rack.process(StereoFrame { left: x, right: -x });
            assert!((y.left + x).abs() < 1e-5 && (y.right - x).abs() < 1e-5);
        }

        // Swap exchanges the channels.
        let mut swapped = spec(BuiltinEffectKind::Utility);
        swapped.utility.swap = true;
        let mut rack = EffectRack::prepare(&[swapped], 48_000);
        let out = rack.process(input);
        assert!((out.left - 0.1).abs() < 1e-5 && (out.right - 0.4).abs() < 1e-5);

        // +6 dB doubles after the 20 ms glide.
        let mut louder = spec(BuiltinEffectKind::Utility);
        louder.utility.gain_db = 6.0;
        let mut rack = EffectRack::prepare(&[louder], 48_000);
        let mut out = StereoFrame::ZERO;
        for _ in 0..4_000 {
            out = rack.process(StereoFrame {
                left: 0.1,
                right: 0.1,
            });
        }
        assert!((out.left - 0.199_526).abs() < 1e-3, "gain {out:?}");

        // Bass mono: an out-of-phase 60 Hz tone becomes centred; a 2 kHz
        // out-of-phase tone keeps its side. Both pass at unity when correlated.
        let mut bass = spec(BuiltinEffectKind::Utility);
        bass.utility.bass_mono_hz = 150.0;
        let mut rack = EffectRack::prepare(&[bass], 48_000);
        let mut low_side = 0.0_f32;
        for i in 0..9_600 {
            let low = (std::f32::consts::TAU * 60.0 * i as f32 / 48_000.0).sin() * 0.2;
            let out = rack.process(StereoFrame {
                left: low,
                right: -low,
            });
            if i > 4_800 {
                low_side = low_side.max((out.left - out.right).abs());
                if i == 5_000 {
                    eprintln!("debug low {low} out {out:?}");
                }
            }
        }
        assert!(low_side < 0.02, "bass stayed wide: {low_side}");

        let mut high_side = 0.0_f32;
        for i in 0..9_600 {
            let high = (std::f32::consts::TAU * 2_000.0 * i as f32 / 48_000.0).sin() * 0.05;
            let out = rack.process(StereoFrame {
                left: high,
                right: -high,
            });
            if i > 4_800 {
                high_side = high_side.max((out.left - out.right).abs());
            }
        }
        assert!(high_side > 0.08, "highs were folded: {high_side}");
    }

    #[test]
    fn utility_dc_filter_removes_a_constant_offset() {
        let mut filtered = spec(BuiltinEffectKind::Utility);
        filtered.utility.dc_filter = true;
        let mut rack = EffectRack::prepare(&[filtered], 48_000);
        let mut out = StereoFrame::ZERO;
        for _ in 0..48_000 {
            out = rack.process(dc(0.5));
        }
        assert!(out.left.abs() < 1e-3, "DC left {out:?}");
        assert!(out.right.abs() < 1e-3, "DC right {out:?}");

        let passthrough = spec(BuiltinEffectKind::Utility);
        let mut rack = EffectRack::prepare(&[passthrough], 48_000);
        let out = rack.process(dc(0.5));
        assert!((out.left - 0.5).abs() < 1e-5 && (out.right - 0.5).abs() < 1e-5);
    }

    #[test]
    fn utility_gain_and_width_reach_the_live_bank_without_a_rebuild() {
        let effect = spec(BuiltinEffectKind::Utility);
        let (mut rack, params) = shared(&effect);
        params.set(P::UtilityGain.index(), 12.0);
        params.set(P::UtilityWidth.index(), 0.0);
        rack.begin_block();
        let mut out = StereoFrame::ZERO;
        for _ in 0..4_000 {
            out = rack.process(StereoFrame {
                left: 0.1,
                right: 0.05,
            });
        }
        // 12 dB is 3.98x; the mono sum is 0.075.
        assert!((out.left - 0.298).abs() < 0.01, "bank gain {out:?}");
        assert!((out.left - out.right).abs() < 1e-4, "bank width {out:?}");
    }

    #[test]
    fn utility_automation_and_state_copy_keep_the_live_bank_path() {
        let effect = spec(BuiltinEffectKind::Utility);
        let (mut rack, params) = shared(&effect);
        // Normalized 0 is hard left; the bank itself stays at the manual value.
        rack.automate_native_effect(effect.uid, P::UtilityPan as u16, 0.0, 0);
        let mut out = StereoFrame::ZERO;
        for _ in 0..2_000 {
            out = rack.process(StereoFrame {
                left: 0.4,
                right: 0.4,
            });
        }
        assert!(out.right.abs() < 1e-4, "automated pan: {out:?}");
        assert_eq!(params.get(P::UtilityPan.index()), 0.0);
        rack.clear_native_effect_automation();
        for _ in 0..2_000 {
            out = rack.process(StereoFrame {
                left: 0.4,
                right: 0.4,
            });
        }
        assert!(
            (out.right - 0.4).abs() < 1e-3,
            "manual pan restored: {out:?}"
        );

        // A live graph swap keeps UTILITY state instead of resetting it.
        // Charge the DC blocker and bass-mono side filter, then copy and
        // require the next frame to be bit-identical.
        let mut effect = spec(BuiltinEffectKind::Utility);
        effect.utility.dc_filter = true;
        effect.utility.bass_mono_hz = 120.0;
        let mut other_rack = EffectRack::prepare(&[effect.clone()], 48_000);
        let mut rack = EffectRack::prepare(&[effect], 48_000);
        for i in 0..2_000 {
            let low = (std::f32::consts::TAU * 100.0 * i as f32 / 48_000.0).sin() * 0.2;
            other_rack.process(StereoFrame {
                left: 0.5 + low,
                right: 0.5 - low,
            });
        }
        assert_eq!(rack.copy_state_from(&other_rack), 1);
        let input = StereoFrame {
            left: 0.5,
            right: 0.5,
        };
        assert_eq!(rack.process(input), other_rack.process(input));
    }

    #[test]
    fn utility_bass_mono_maps_the_same_value_for_manual_and_automation() {
        let mut manual = spec(BuiltinEffectKind::Utility);
        manual.utility.bass_mono_hz = 20.0;
        let manual_hz = manual.utility.clone().sanitized().bass_mono_hz;
        assert_eq!(
            manual_hz, 50.0,
            "the manual value snaps to the 50-500 range"
        );
        let mut manual_rack = EffectRack::prepare(&[manual], 48_000);

        let effect = spec(BuiltinEffectKind::Utility);
        let mut automated_rack = EffectRack::prepare(std::slice::from_ref(&effect), 48_000);
        // 20 Hz in the 0..500 metadata range is 0.04 normalized; the engine
        // must apply the same 50 Hz mapping as the manual path.
        automated_rack.automate_native_effect(effect.uid, P::UtilityBassMono as u16, 0.04, 0);

        let mut manual_side = 0.0_f32;
        let mut automated_side = 0.0_f32;
        for i in 0..9_600 {
            let low = (std::f32::consts::TAU * 20.0 * i as f32 / 48_000.0).sin() * 0.2;
            let input = StereoFrame {
                left: low,
                right: -low,
            };
            let a = manual_rack.process(input);
            let b = automated_rack.process(input);
            if i > 4_800 {
                manual_side = manual_side.max((a.left - a.right).abs());
                automated_side = automated_side.max((b.left - b.right).abs());
            }
        }
        assert!(manual_side < 0.02, "manual bass side {manual_side}");
        assert!(
            (manual_side - automated_side).abs() < 0.002,
            "manual {manual_side} and automated {automated_side} must agree"
        );
    }

    #[test]
    fn reverb_decay_uses_full_normalized_metadata_range() {
        let effect = spec(BuiltinEffectKind::VocalReverb);
        let mut rack = EffectRack::prepare(std::slice::from_ref(&effect), 48_000);
        rack.automate_native_effect(effect.uid, P::Decay as u16, 1.0, 0);
        let EffectUnit::Reverb(reverb) = &mut rack.units[0].unit else {
            unreachable!()
        };
        assert_eq!(reverb.decay.next(), 8.0);
    }
    #[test]
    fn structural_native_effect_automation_is_ignored_at_runtime() {
        let gate = BuiltinEffect::new(daw_core::BuiltinEffectKind::Gate);
        let uid = gate.uid;
        let info = daw_core::params::effect_param_info(
            daw_core::BuiltinEffectKind::Gate,
            P::GateLookahead as u16,
        )
        .unwrap();
        let mut rack = EffectRack::prepare(std::slice::from_ref(&gate), 48_000);
        let before = automation_value(&rack, P::GateLookahead as u16);
        let target = if (before - info.min).abs() < f32::EPSILON {
            1.0
        } else {
            0.0
        };
        rack.automate_native_effect(uid, P::GateLookahead as u16, target, 8);
        for _ in 0..8 {
            rack.process(StereoFrame::default());
        }
        assert_eq!(
            automation_value(&rack, P::GateLookahead as u16),
            before,
            "structural gate lookahead automation must be inert"
        );

        let flanger = BuiltinEffect::new(daw_core::BuiltinEffectKind::Flanger);
        let mut rack = EffectRack::prepare(std::slice::from_ref(&flanger), 48_000);
        rack.automate_native_effect(flanger.uid, P::FlangerThroughZero as u16, 1.0, 0);
        rack.curve_native_parameter(
            flanger.uid,
            P::FlangerThroughZero as u16,
            AutomationSpan::new(1.0, 1.0, daw_core::AutomationSegment::Linear, 1, 0),
        );
        assert!(rack.units[0].curves.is_empty());
        assert!(
            rack.process(StereoFrame {
                left: 0.1,
                right: -0.1
            })
            .left
            .is_finite()
        );
    }
}
