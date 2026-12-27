// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded MIDI processors that sit immediately before a MIDI instrument.
//!
//! The project model is intentionally not present here. A graph compile copies
//! the persisted devices into this fixed-capacity state machine; after that,
//! note processing, generated events, and note cleanup are all allocation-free.

use crate::arrangement_schedule::AutomationSpan;
use crate::live_plugin::LiveMidiMessage;
use daw_core::{MidiEffect, MidiEffectKind, TimeSignature};

pub const MIDI_FX_MAX_DEVICES: usize = 7;
pub const MIDI_FX_MAX_PENDING: usize = 256;
pub const MIDI_FX_MAX_OUTPUT: usize = 64;
const MAX_HELD: usize = 32;
const MAX_ARP_VOICES: usize = MAX_HELD * 2;
const MAX_HELD_MAPPINGS: usize = 128;
const MAX_PARAMS: usize = 16;
const CHORD_INTERVALS: usize = 6;

#[derive(Clone, Copy, Debug)]
struct PendingEvent {
    at: u64,
    start: u8,
    channel: u8,
    message: LiveMidiMessage,
    strum_for: Option<u8>,
    scale: Option<daw_core::ScaleDefinition>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MidiFxEvent {
    pub channel: u8,
    pub message: Option<LiveMidiMessage>,
}

#[derive(Clone, Copy, Debug)]
pub struct MidiFxEventBuffer {
    events: [MidiFxEvent; MIDI_FX_MAX_OUTPUT],
    len: usize,
    overflowed: bool,
}

impl Default for MidiFxEventBuffer {
    fn default() -> Self {
        Self {
            events: [MidiFxEvent::default(); MIDI_FX_MAX_OUTPUT],
            len: 0,
            overflowed: false,
        }
    }
}

impl MidiFxEventBuffer {
    pub fn clear(&mut self) {
        self.len = 0;
        self.overflowed = false;
    }

    pub fn as_slice(&self) -> &[MidiFxEvent] {
        &self.events[..self.len]
    }

    fn push(&mut self, channel: u8, message: LiveMidiMessage) {
        if self.len < MIDI_FX_MAX_OUTPUT {
            self.events[self.len] = MidiFxEvent {
                channel,
                message: Some(message),
            };
            self.len += 1;
        } else {
            self.overflowed = true;
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct HeldNote {
    note: u8,
    velocity: u8,
    channel: u8,
    active: bool,
    scale: Option<daw_core::ScaleDefinition>,
}

#[derive(Clone, Copy, Debug, Default)]
struct HeldMapping {
    channel: u8,
    input: u8,
    output: u8,
    velocity: u8,
    scale: Option<daw_core::ScaleDefinition>,
}

#[derive(Clone, Copy, Debug)]
struct HeldChord {
    input: u8,
    channel: u8,
    tones: [u8; CHORD_INTERVALS + 1],
    len: usize,
    sounded: u8,
}

impl HeldChord {
    fn owns(&self, note: u8) -> bool {
        self.tones[..self.len]
            .iter()
            .enumerate()
            .any(|(i, &tone)| tone == note && self.sounded & (1_u8 << i) != 0)
    }
}

#[derive(Clone, Copy, Debug)]
struct ArpVoice {
    note: u8,
    channel: u8,
    due: u64,
}

#[derive(Clone, Copy, Debug)]
struct ArpState {
    held: [HeldNote; MAX_HELD],
    held_len: usize,
    cursor: usize,
    voices: [Option<ArpVoice>; MAX_ARP_VOICES],
    next_tick: u64,
    started: bool,
    last_beat: Option<u64>,
}

impl Default for ArpState {
    fn default() -> Self {
        Self {
            held: [HeldNote::default(); MAX_HELD],
            held_len: 0,
            cursor: 0,
            voices: [None; MAX_ARP_VOICES],
            next_tick: 0,
            started: false,
            last_beat: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
enum ParamRamp {
    #[default]
    Idle,
    Linear {
        start: f32,
        target: f32,
        total: u32,
        remaining: u32,
    },
    Shaped {
        span: AutomationSpan,
        min: f32,
        range: f32,
    },
}

#[derive(Clone, Copy, Debug)]
struct MidiFxDevice {
    uid: u64,
    kind: MidiEffectKind,
    enabled: bool,
    params: [f32; MAX_PARAMS],
    base_params: [f32; MAX_PARAMS],
    ramps: [ParamRamp; MAX_PARAMS],
    active_ramps: u16,
    param_len: usize,
    rng: u64,
    rng_base: u64,
    alternate: bool,
    arp: ArpState,
    chords: [Option<HeldChord>; MAX_HELD],
    held_mappings: [HeldMapping; MAX_HELD_MAPPINGS],
    held_mapping_len: usize,
}

impl MidiFxDevice {
    fn from_model(effect: &MidiEffect, project_seed: u64) -> Self {
        let values = effect.param_values();
        let mut params = [0.0; MAX_PARAMS];
        let param_len = values.len().min(MAX_PARAMS);
        for (index, &value) in values[..param_len].iter().enumerate() {
            if let Some(info) = daw_core::params::midi_effect_param_info(effect.kind, index as u16)
            {
                let value = value.clamp(info.min, info.max);
                params[index] = if info.taper == daw_core::params::ParamTaper::Stepped {
                    value.round().clamp(info.min, info.max)
                } else {
                    value
                };
            }
        }
        let rng_base = project_seed
            ^ effect.uid.rotate_left(17)
            ^ (effect.kind as u64).wrapping_mul(0x9e37_79b9);
        Self {
            uid: effect.uid,
            kind: effect.kind,
            enabled: effect.enabled,
            params,
            base_params: params,
            ramps: [ParamRamp::default(); MAX_PARAMS],
            active_ramps: 0,
            param_len,
            rng: rng_base,
            rng_base,
            alternate: false,
            arp: ArpState::default(),
            chords: [None; MAX_HELD],
            held_mappings: [HeldMapping::default(); MAX_HELD_MAPPINGS],
            held_mapping_len: 0,
        }
    }

    fn param(&self, index: usize, fallback: f32) -> f32 {
        if index >= self.param_len {
            return fallback;
        }
        let value = self.params[index];
        if daw_core::params::midi_effect_param_info(self.kind, index as u16)
            .is_some_and(|info| info.taper == daw_core::params::ParamTaper::Stepped)
        {
            value.round()
        } else {
            value
        }
    }

    fn set_param(&mut self, index: usize, target: f32, frames: u32) {
        if index >= self.param_len {
            return;
        }
        if frames == 0 {
            self.params[index] = target;
            self.ramps[index] = ParamRamp::default();
            self.active_ramps &= !(1_u16 << index);
        } else {
            self.ramps[index] = ParamRamp::Linear {
                start: self.params[index],
                target,
                total: frames,
                remaining: frames,
            };
            self.active_ramps |= 1_u16 << index;
        }
    }

    fn set_curve(&mut self, index: usize, mut span: AutomationSpan, min: f32, range: f32) {
        self.params[index] = min + range * span.next();
        self.ramps[index] = ParamRamp::Shaped { span, min, range };
        self.active_ramps |= 1_u16 << index;
    }

    fn advance_ramps(&mut self) {
        let mut active = self.active_ramps;
        while active != 0 {
            let index = active.trailing_zeros() as usize;
            active &= active - 1;
            let (value, finished) = match &mut self.ramps[index] {
                ParamRamp::Linear {
                    start,
                    target,
                    total,
                    remaining,
                } => {
                    *remaining -= 1;
                    if *remaining == 0 {
                        (*target, true)
                    } else {
                        let fraction = f64::from(*total - *remaining) / f64::from(*total);
                        (*start + (*target - *start) * fraction as f32, false)
                    }
                }
                ParamRamp::Shaped { span, min, range } => {
                    let finished = span.remaining() == 0;
                    (*min + *range * span.next(), finished)
                }
                ParamRamp::Idle => unreachable!(),
            };
            self.params[index] = value;
            if finished {
                self.ramps[index] = ParamRamp::Idle;
                self.active_ramps &= !(1_u16 << index);
            }
        }
    }

    fn reseed(&mut self) {
        self.rng = self.rng_base;
        self.alternate = false;
    }

    fn next_random(&mut self) -> u32 {
        // xorshift64*; the seed comes from the project name and the device UID
        // separates multiple RANDOM devices in one chain.
        let mut value = self.rng;
        if value == 0 {
            value = 0x9e37_79b9_7f4a_7c15;
        }
        value ^= value >> 12;
        value ^= value << 25;
        value ^= value >> 27;
        self.rng = value;
        value.wrapping_mul(0x2545_f491_4f6c_dd1d) as u32
    }
}

/// MIDI-FX chain attached to one MIDI graph node.
#[derive(Clone, Copy, Debug)]
pub struct MidiFxChain {
    devices: [Option<MidiFxDevice>; MIDI_FX_MAX_DEVICES],
    len: usize,
    pending: [Option<PendingEvent>; MIDI_FX_MAX_PENDING],
    pending_len: usize,
    sample_rate: u32,
    bpm: f32,
    time_signature: TimeSignature,
    project_scale_root: i16,
    project_scale_mode: usize,
    event_scale: Option<daw_core::ScaleDefinition>,
    fault: bool,
}

impl Default for MidiFxChain {
    fn default() -> Self {
        Self {
            devices: [None; MIDI_FX_MAX_DEVICES],
            len: 0,
            pending: [None; MIDI_FX_MAX_PENDING],
            pending_len: 0,
            sample_rate: 48_000,
            bpm: 120.0,
            time_signature: TimeSignature::default(),
            project_scale_root: 0,
            project_scale_mode: 1,
            event_scale: None,
            fault: false,
        }
    }
}

impl MidiFxChain {
    /// Compile the persisted devices into bounded audio-thread state.
    pub fn from_effects(effects: &[MidiEffect], project_seed: u64) -> Self {
        Self::from_effects_with_clock(effects, project_seed, 48_000, 120.0)
    }

    /// Compile MIDI FX with the graph's actual sample rate and opening tempo.
    /// Sync divisions remain sample-stamped in the render path.
    pub fn from_effects_with_clock(
        effects: &[MidiEffect],
        project_seed: u64,
        sample_rate: u32,
        bpm: f32,
    ) -> Self {
        Self::from_effects_with_clock_and_scale(effects, project_seed, sample_rate, bpm, None)
    }

    pub fn from_effects_with_clock_and_scale(
        effects: &[MidiEffect],
        project_seed: u64,
        sample_rate: u32,
        bpm: f32,
        project_scale: Option<daw_core::ScaleDefinition>,
    ) -> Self {
        let mut chain = Self {
            sample_rate: sample_rate.max(1),
            bpm: if bpm.is_finite() && bpm > 0.0 {
                bpm
            } else {
                120.0
            },
            ..Self::default()
        };
        if let Some(scale) = project_scale {
            chain.project_scale_root = i16::from(scale.root.semitone());
            chain.project_scale_mode = daw_core::ScaleMode::ALL
                .iter()
                .position(|candidate| *candidate == scale.mode)
                .map_or(1, |index| index + 1);
        }
        for effect in effects.iter().take(MIDI_FX_MAX_DEVICES) {
            chain.devices[chain.len] = Some(MidiFxDevice::from_model(effect, project_seed));
            chain.len += 1;
        }
        chain
    }

    pub fn with_time_signature(mut self, time_signature: TimeSignature) -> Self {
        self.time_signature = time_signature;
        self
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(crate) fn has_enabled_devices(&self) -> bool {
        self.devices[..self.len]
            .iter()
            .flatten()
            .any(|device| device.enabled)
    }

    pub(crate) fn same_layout(&self, other: &Self) -> bool {
        self.len == other.len
            && self.devices[..self.len]
                .iter()
                .flatten()
                .zip(other.devices[..other.len].iter().flatten())
                .all(|(a, b)| a.uid == b.uid && a.kind == b.kind && a.enabled == b.enabled)
    }

    /// Apply a normalized Arrangement automation value to a MIDI-FX device.
    /// The fixed metadata table is safe to scan on the render thread; no model
    /// access or allocation is involved.
    pub fn automate_param(&mut self, uid: u64, param: u16, value: f32, frames: u32) {
        if !value.is_finite() {
            return;
        }
        for device in self.devices[..self.len].iter_mut().flatten() {
            if device.uid != uid {
                continue;
            }
            if let Some(info) = daw_core::params::midi_effect_param_info(device.kind, param) {
                // All MIDI-FX tapers are linear or stepped. Step at observation
                // (not at segment creation) so a scheduled note sees the value
                // at its own sample, not the next endpoint.
                let target = info.min + (info.max - info.min) * value.clamp(0.0, 1.0);
                device.set_param(usize::from(param), target, frames);
            }
            return;
        }
    }

    pub(crate) fn curve_param(&mut self, uid: u64, param: u16, span: AutomationSpan) {
        if let Some(device) = self.devices[..self.len]
            .iter_mut()
            .flatten()
            .find(|device| device.uid == uid)
            && let Some(info) = daw_core::params::midi_effect_param_info(device.kind, param)
        {
            device.set_curve(usize::from(param), span, info.min, info.max - info.min);
        }
    }

    pub(crate) fn clear_automation(&mut self) {
        for device in self.devices[..self.len].iter_mut().flatten() {
            device.params = device.base_params;
            device.ramps.fill(ParamRamp::default());
            device.active_ramps = 0;
        }
    }

    pub(crate) fn release_param(&mut self, uid: u64, param: u16) {
        if let Some(device) = self.devices[..self.len]
            .iter_mut()
            .flatten()
            .find(|device| device.uid == uid)
        {
            let index = usize::from(param);
            if let Some(&value) = device.base_params.get(index) {
                device.set_param(index, value, 0);
            }
        }
    }

    /// Carry voices' matching MIDI state across a graph rebuild. The caller
    /// has checked that the layouts match, so all destinations of queued
    /// events still exist, including the instrument at the end of the chain.
    pub(crate) fn adopt_state_from(&mut self, old: &Self) {
        for (current, previous) in self.devices[..self.len]
            .iter_mut()
            .flatten()
            .zip(old.devices[..old.len].iter().flatten())
        {
            if current.rng_base == previous.rng_base {
                current.rng = previous.rng;
                current.alternate = previous.alternate;
            }
            current.arp = previous.arp;
            current.chords = previous.chords;
            current.held_mappings = previous.held_mappings;
            current.held_mapping_len = previous.held_mapping_len;
        }
        self.pending = old.pending;
        self.pending_len = old.pending_len;
    }

    /// Feed an input message at its exact project frame.
    pub fn input(
        &mut self,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        out: &mut MidiFxEventBuffer,
    ) {
        self.input_with_scale(frame, channel, message, None, out);
    }

    pub(crate) fn input_with_scale(
        &mut self,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        scale: Option<daw_core::ScaleDefinition>,
        out: &mut MidiFxEventBuffer,
    ) {
        self.event_scale = scale;
        let message = match message {
            LiveMidiMessage::NoteOn(note, 0) => LiveMidiMessage::NoteOff(note),
            other => other,
        };
        match message {
            LiveMidiMessage::Panic | LiveMidiMessage::ChannelPanic => {
                self.reset_after_panic(
                    (message == LiveMidiMessage::ChannelPanic).then_some(channel),
                );
                out.push(channel, message);
            }
            _ => self.process_from(0, frame, channel, message, out),
        }
        self.event_scale = None;
        self.finish_output(out);
    }

    fn effective_scale(&self) -> (i16, usize) {
        self.event_scale.map_or(
            (self.project_scale_root, self.project_scale_mode),
            |scale| {
                (
                    i16::from(scale.root.semitone()),
                    daw_core::ScaleMode::ALL
                        .iter()
                        .position(|&mode| mode == scale.mode)
                        .map_or(1, |i| i + 1),
                )
            },
        )
    }

    /// Arp ticks and parameter ramps still observe each individual frame.
    pub(crate) fn needs_frame_updates(&self) -> bool {
        self.devices[..self.len].iter().flatten().any(|device| {
            device.active_ramps != 0 || (device.enabled && device.kind == MidiEffectKind::Arp)
        })
    }

    /// The next queued event on an event-only chain.
    pub(crate) fn next_event_frame(&self) -> u64 {
        self.pending[..self.pending_len]
            .iter()
            .flatten()
            .map(|event| event.at)
            .min()
            .unwrap_or(u64::MAX)
    }

    /// The graph calls this after a frame's input commands and before
    /// sampling the instrument. Event-only chains can skip empty frames.
    pub fn process_frame(&mut self, frame: u64, out: &mut MidiFxEventBuffer) {
        // Process already scheduled releases/strums before this frame's arp
        // ticks. Stable equal-time order keeps a release ahead of a retrigger.
        while let Some(index) = self.pending[..self.pending_len]
            .iter()
            .enumerate()
            .filter_map(|(i, event)| event.filter(|e| e.at <= frame).map(|e| (i, e)))
            .min_by_key(|(i, e)| (e.at, !matches!(e.message, LiveMidiMessage::NoteOff(_)), *i))
            .map(|(i, _)| i)
        {
            let event = self.remove_pending(index);
            self.event_scale = event.scale;
            if let (Some(input), LiveMidiMessage::NoteOn(note, velocity)) =
                (event.strum_for, event.message)
            {
                self.sound_chord_tone(
                    usize::from(event.start) - 1,
                    frame,
                    event.channel,
                    input,
                    note,
                    velocity,
                    out,
                );
            } else {
                self.process_from(
                    usize::from(event.start),
                    frame,
                    event.channel,
                    event.message,
                    out,
                );
            }
            if self.fault || out.overflowed {
                break;
            }
        }
        self.event_scale = None;
        for index in 0..self.len {
            if self.fault || out.overflowed {
                break;
            }
            if !self.devices[index]
                .as_ref()
                .is_some_and(|d| d.enabled && d.kind == MidiEffectKind::Arp)
            {
                continue;
            }
            self.release_arp_voices(index, frame, None, None, true, out);
            let device = self.devices[index].as_mut().unwrap();
            if device.param(7, 0.0) < 0.5 && device.param(8, 0.0) < 0.5 {
                prune_arp_held(&mut device.arp);
            }
            if device.arp.held_len == 0 {
                device.arp.started = false;
                device.arp.cursor = 0;
                self.release_arp_voices(index, frame, None, None, false, out);
                continue;
            }
            if device.param(12, 0.0) == 2.0 {
                let beat = (self.sample_rate as f64 * 60.0 / f64::from(self.bpm) * 4.0
                    / f64::from(self.time_signature.denominator.max(1)))
                .round()
                .max(1.0) as u64;
                if frame.is_multiple_of(beat) && device.arp.last_beat != Some(frame) {
                    device.arp.last_beat = Some(frame);
                    device.arp.cursor = 0;
                    device.arp.next_tick = frame;
                }
            }
            if device.arp.started && frame >= device.arp.next_tick {
                self.arp_tick(index, frame, out);
            }
        }
        self.event_scale = None;
        // Advance *after* observing this sample. A segment beginning at f
        // sees its start at f, and its target exactly at f + duration.
        for device in self.devices[..self.len].iter_mut().flatten() {
            device.advance_ramps();
        }
        self.finish_output(out);
    }

    fn finish_output(&mut self, out: &mut MidiFxEventBuffer) {
        if self.fault || out.overflowed {
            // Never silently drop a release on saturation. Panic is the
            // bounded fail-safe; dense normal workloads must not reach it.
            self.reset_after_panic(None);
            out.clear();
            out.push(0, LiveMidiMessage::Panic);
        }
    }

    pub(crate) fn rebase_clock(&mut self, from: u64, to: u64) {
        let shift = |at: u64| to.saturating_add(at.saturating_sub(from));
        for pending in self.pending[..self.pending_len].iter_mut().flatten() {
            pending.at = shift(pending.at);
        }
        for device in self.devices[..self.len].iter_mut().flatten() {
            if device.arp.started {
                device.arp.next_tick = shift(device.arp.next_tick);
            }
            device.arp.last_beat = None;
            for voice in device.arp.voices.iter_mut().flatten() {
                voice.due = shift(voice.due);
            }
        }
    }

    pub fn reset(&mut self) {
        self.reset_after_panic(None);
    }

    fn reset_after_panic(&mut self, channel: Option<u8>) {
        self.fault = false;
        if let Some(channel) = channel {
            let mut i = 0;
            while i < self.pending_len {
                if self.pending[i].is_some_and(|e| e.channel == channel) {
                    self.remove_pending(i);
                } else {
                    i += 1;
                }
            }
            for device in self.devices[..self.len].iter_mut().flatten() {
                let arp = &mut device.arp;
                let mut write = 0;
                for read in 0..arp.held_len {
                    if arp.held[read].channel != channel {
                        arp.held[write] = arp.held[read];
                        write += 1;
                    }
                }
                arp.held_len = write;
                for voice in &mut arp.voices {
                    if voice.is_some_and(|v| v.channel == channel) {
                        *voice = None;
                    }
                }
                if arp.held_len == 0 {
                    arp.started = false;
                    arp.cursor = 0;
                }
                for chord in &mut device.chords {
                    if chord.is_some_and(|c| c.channel == channel) {
                        *chord = None;
                    }
                }
                let len = std::mem::take(&mut device.held_mapping_len);
                for slot in 0..len {
                    let mapping = device.held_mappings[slot];
                    if mapping.channel != channel {
                        device.held_mappings[device.held_mapping_len] = mapping;
                        device.held_mapping_len += 1;
                    }
                }
            }
        } else {
            self.pending.fill(None);
            self.pending_len = 0;
            for device in self.devices[..self.len].iter_mut().flatten() {
                device.arp = ArpState::default();
                device.chords.fill(None);
                device.held_mapping_len = 0;
                device.reseed();
            }
        }
    }

    fn process_from(
        &mut self,
        start: usize,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        out: &mut MidiFxEventBuffer,
    ) {
        if start >= self.len {
            out.push(channel, message);
            return;
        }
        let Some(device) = &self.devices[start] else {
            self.process_from(start + 1, frame, channel, message, out);
            return;
        };
        if !device.enabled {
            self.process_from(start + 1, frame, channel, message, out);
            return;
        }
        match device.kind {
            MidiEffectKind::Arp => self.process_arp_input(start, frame, channel, message, out),
            MidiEffectKind::Chord => self.process_chord(start, frame, channel, message, out),
            MidiEffectKind::Scale => self.process_scale(start, frame, channel, message, out),
            MidiEffectKind::NoteLength => {
                self.process_note_length(start, frame, channel, message, out)
            }
            MidiEffectKind::Random => self.process_random(start, frame, channel, message, out),
            MidiEffectKind::Velocity => self.process_velocity(start, frame, channel, message, out),
            MidiEffectKind::Pitch => self.process_pitch(start, frame, channel, message, out),
        }
    }

    fn process_arp_input(
        &mut self,
        index: usize,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        out: &mut MidiFxEventBuffer,
    ) {
        let device = self.devices[index].as_mut().unwrap();
        match message {
            LiveMidiMessage::NoteOn(note, velocity) if velocity > 0 => {
                let replace_latch = device.param(8, 0.0) >= 0.5
                    && device.arp.held_len > 0
                    && device.arp.held[..device.arp.held_len]
                        .iter()
                        .all(|n| !n.active);
                if replace_latch {
                    device.arp.held_len = 0;
                    device.arp.started = false;
                    device.arp.cursor = 0;
                    self.release_arp_voices(index, frame, None, None, false, out);
                }
                let device = self.devices[index].as_mut().unwrap();
                let retrigger = device.param(12, 0.0) == 1.0;
                let arp = &mut device.arp;
                if let Some(held) = arp.held[..arp.held_len]
                    .iter_mut()
                    .find(|h| h.note == note && h.channel == channel)
                {
                    held.active = true;
                    held.velocity = velocity;
                    held.scale = self.event_scale;
                } else if arp.held_len < MAX_HELD {
                    arp.held[arp.held_len] = HeldNote {
                        note,
                        velocity,
                        channel,
                        active: true,
                        scale: self.event_scale,
                    };
                    arp.held_len += 1;
                } else {
                    self.fault = true;
                    return;
                }
                if !arp.started || retrigger {
                    arp.started = true;
                    arp.next_tick = frame;
                    arp.cursor = 0;
                }
                // Do not emit immediately. Collect all NoteOns at this frame
                // so pitch-order modes and chord-repeat see the whole chord.
            }
            LiveMidiMessage::NoteOff(note) => {
                let keep = device.param(7, 0.0) >= 0.5 || device.param(8, 0.0) >= 0.5;
                for held in &mut device.arp.held[..device.arp.held_len] {
                    if held.note == note && held.channel == channel {
                        held.active = false;
                    }
                }
                if !keep {
                    prune_arp_held(&mut device.arp);
                }
                if device.arp.held_len == 0 {
                    device.arp.started = false;
                    device.arp.cursor = 0;
                    self.release_arp_voices(index, frame, None, None, false, out);
                }
            }
            _ => self.process_from(index + 1, frame, channel, message, out),
        }
    }

    fn release_arp_voices(
        &mut self,
        index: usize,
        frame: u64,
        channel: Option<u8>,
        note: Option<u8>,
        due_only: bool,
        out: &mut MidiFxEventBuffer,
    ) {
        for i in 0..MAX_ARP_VOICES {
            let slot = &mut self.devices[index].as_mut().unwrap().arp.voices[i];
            if slot.is_some_and(|v| {
                channel.is_none_or(|c| c == v.channel)
                    && note.is_none_or(|n| n == v.note)
                    && (!due_only || v.due <= frame)
            }) {
                let voice = slot.take().unwrap();
                self.process_from(
                    index + 1,
                    frame,
                    voice.channel,
                    LiveMidiMessage::NoteOff(voice.note),
                    out,
                );
            }
        }
    }

    fn arp_tick(&mut self, index: usize, frame: u64, out: &mut MidiFxEventBuffer) {
        let device = self.devices[index].as_mut().unwrap();
        if device.arp.held_len == 0 {
            return;
        }
        let step = device.arp.cursor;
        let mode = device.param(1, 0.0) as usize;
        let interval = arp_interval_frames(
            device,
            self.sample_rate,
            self.bpm,
            self.time_signature,
            step,
        );
        let gate = device.param(2, 0.8).clamp(0.01, 2.0);
        let octaves = device.param(3, 1.0).clamp(1.0, 4.0) as usize;
        let repeats = device.param(4, 1.0).clamp(1.0, 8.0) as usize;
        let transpose = device.param(5, 0.0) as i16;
        let octave_transpose = device.param(15, 0.0) as i16;
        let count = device.arp.held_len;
        let per_octave = if mode == 8 { 1 } else { count };
        let octave = (step / (per_octave * repeats)) % octaves;
        let mut notes = [HeldNote::default(); MAX_HELD];
        let len = if mode == 8 {
            notes[..count].copy_from_slice(&device.arp.held[..count]);
            notes[..count].sort_unstable_by_key(|n| (n.note, n.channel));
            count
        } else {
            notes[0] = arp_pick(device, step);
            1
        };
        for note in &mut notes[..len] {
            note.note = transpose_note(
                note.note,
                transpose + (12 + octave_transpose) * octave as i16,
            );
            note.velocity = arp_velocity(
                device,
                note.velocity,
                step % (per_octave * repeats * octaves),
            );
        }
        device.arp.cursor = step.wrapping_add(1);
        device.arp.next_tick = frame.saturating_add(interval);
        let due = frame.saturating_add(((interval as f64 * f64::from(gate)).round() as u64).max(1));
        for note in &notes[..len] {
            // Retriggering the same physical output key cancels the previous
            // gate; an old timer must never kill the new onset.
            self.release_arp_voices(
                index,
                frame,
                Some(note.channel),
                Some(note.note),
                false,
                out,
            );
            let device = self.devices[index].as_mut().unwrap();
            let Some(slot) = device.arp.voices.iter_mut().find(|v| v.is_none()) else {
                self.fault = true;
                return;
            };
            *slot = Some(ArpVoice {
                note: note.note,
                channel: note.channel,
                due,
            });
            self.event_scale = note.scale;
            self.process_from(
                index + 1,
                frame,
                note.channel,
                LiveMidiMessage::NoteOn(note.note, note.velocity),
                out,
            );
        }
        self.event_scale = None;
    }

    fn process_chord(
        &mut self,
        index: usize,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        out: &mut MidiFxEventBuffer,
    ) {
        let start = index + 1;
        match message {
            LiveMidiMessage::NoteOn(note, velocity) if velocity > 0 => {
                let scale = self.effective_scale();
                self.release_chord(index, frame, channel, note, out);
                let device = self.devices[index].as_mut().unwrap();
                let in_key = device.param(6, 0.0) >= 0.5;
                let strum =
                    (device.param(7, 0.0) * self.sample_rate as f32 / 1000.0).round() as u64;
                let Some(slot) = device.chords.iter().position(Option::is_none) else {
                    self.fault = true;
                    return;
                };
                let mut chord = HeldChord {
                    input: note,
                    channel,
                    tones: [0; CHORD_INTERVALS + 1],
                    len: 1,
                    sounded: 0,
                };
                chord.tones[0] = note;
                let mut velocities = [0_u8; CHORD_INTERVALS + 1];
                velocities[0] = velocity;
                for i in 0..CHORD_INTERVALS {
                    let interval = device.param(i, 0.0) as i16;
                    let multiplier = device.param(8 + i, 1.0);
                    if interval == 0 || multiplier <= 0.0 {
                        continue;
                    }
                    let tone = chord_note(note, interval, in_key, scale.0, scale.1);
                    if chord.tones[..chord.len].contains(&tone) {
                        continue;
                    }
                    chord.tones[chord.len] = tone;
                    velocities[chord.len] =
                        (f32::from(velocity) * multiplier).round().clamp(1.0, 127.0) as u8;
                    chord.len += 1;
                }
                device.chords[slot] = Some(chord);
                for (i, &tone) in chord.tones[..chord.len].iter().enumerate() {
                    if i == 0 || strum == 0 {
                        self.sound_chord_tone(
                            index,
                            frame,
                            channel,
                            note,
                            tone,
                            velocities[i],
                            out,
                        );
                    } else {
                        self.schedule(
                            frame.saturating_add(strum.saturating_mul(i as u64)),
                            start,
                            channel,
                            LiveMidiMessage::NoteOn(tone, velocities[i]),
                            Some(note),
                        );
                    }
                }
            }
            LiveMidiMessage::NoteOff(note) => self.release_chord(index, frame, channel, note, out),
            _ => self.process_from(start, frame, channel, message, out),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn sound_chord_tone(
        &mut self,
        index: usize,
        frame: u64,
        channel: u8,
        input: u8,
        note: u8,
        velocity: u8,
        out: &mut MidiFxEventBuffer,
    ) {
        let device = self.devices[index].as_mut().unwrap();
        let Some(slot) = device
            .chords
            .iter()
            .position(|c| c.is_some_and(|c| c.input == input && c.channel == channel))
        else {
            return;
        };
        let chord = device.chords[slot].unwrap();
        let Some(tone) = chord.tones[..chord.len].iter().position(|&n| n == note) else {
            return;
        };
        if chord.sounded & (1_u8 << tone) != 0 {
            return;
        }
        let already_owned = device
            .chords
            .iter()
            .flatten()
            .any(|c| c.channel == channel && c.owns(note));
        device.chords[slot].as_mut().unwrap().sounded |= 1_u8 << tone;
        if !already_owned {
            self.process_from(
                index + 1,
                frame,
                channel,
                LiveMidiMessage::NoteOn(note, velocity),
                out,
            );
        }
    }

    fn release_chord(
        &mut self,
        index: usize,
        frame: u64,
        channel: u8,
        note: u8,
        out: &mut MidiFxEventBuffer,
    ) {
        let Some(chord) = self.devices[index].as_mut().and_then(|device| {
            device
                .chords
                .iter_mut()
                .find(|slot| slot.is_some_and(|c| c.channel == channel && c.input == note))
                .and_then(Option::take)
        }) else {
            return;
        };
        self.cancel_strum(index + 1, channel, note);
        for (i, &tone) in chord.tones[..chord.len].iter().enumerate() {
            if chord.sounded & (1_u8 << i) == 0 {
                continue;
            }
            let still_owned = self.devices[index]
                .as_ref()
                .unwrap()
                .chords
                .iter()
                .flatten()
                .any(|c| c.channel == channel && c.owns(tone));
            if !still_owned {
                self.process_from(
                    index + 1,
                    frame,
                    channel,
                    LiveMidiMessage::NoteOff(tone),
                    out,
                );
            }
        }
    }

    fn process_scale(
        &mut self,
        index: usize,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        out: &mut MidiFxEventBuffer,
    ) {
        let device = self.devices[index].as_ref().unwrap();
        let use_project = device.param(3, 0.0) >= 0.5;
        let (root, scale) = if use_project {
            self.effective_scale()
        } else {
            (device.param(0, 0.0) as i16, device.param(1, 0.0) as usize)
        };
        let fold = device.param(2, 1.0) >= 0.5;
        self.process_note_mapping(index, frame, channel, message, out, |note| {
            scale_note(note, root, scale, fold)
        });
    }

    fn process_note_length(
        &mut self,
        index: usize,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        out: &mut MidiFxEventBuffer,
    ) {
        let device = self.devices[index].as_mut().unwrap();
        match message {
            LiveMidiMessage::NoteOn(note, velocity) if velocity > 0 => {
                let on_release = device.param(2, 0.0) >= 0.5;
                let _ = take_mapping(device, channel, note);
                if on_release {
                    if device.held_mapping_len == MAX_HELD_MAPPINGS {
                        self.fault = true;
                        return;
                    }
                    device.held_mappings[device.held_mapping_len] = HeldMapping {
                        channel,
                        input: note,
                        output: note,
                        velocity,
                        scale: self.event_scale,
                    };
                    device.held_mapping_len += 1;
                } else {
                    self.start_length_note(index, frame, channel, note, velocity, out);
                }
            }
            LiveMidiMessage::NoteOff(note) => {
                if let Some(held) = take_mapping(device, channel, note) {
                    let previous_scale = self.event_scale;
                    self.event_scale = held.scale;
                    self.start_length_note(index, frame, channel, note, held.velocity, out);
                    self.event_scale = previous_scale;
                }
                // In note-on mode the generated timer, not the input NoteOff,
                // determines the audible length.
            }
            _ => self.process_from(index + 1, frame, channel, message, out),
        }
    }

    fn start_length_note(
        &mut self,
        index: usize,
        frame: u64,
        channel: u8,
        note: u8,
        velocity: u8,
        out: &mut MidiFxEventBuffer,
    ) {
        let device = self.devices[index].as_ref().unwrap();
        let length = if device.param(4, 0.0) >= 0.5 {
            division_frames(
                device.param(1, 4.0),
                self.sample_rate,
                self.bpm,
                self.time_signature,
            )
        } else {
            device.param(0, 100.0) * self.sample_rate as f32 / 1000.0
        };
        let duration = (length * device.param(3, 1.0).clamp(0.01, 1.0))
            .round()
            .max(1.0) as u64;
        let start = index + 1;
        if self.cancel_pending_off(start, channel, note) {
            self.process_from(start, frame, channel, LiveMidiMessage::NoteOff(note), out);
        }
        self.process_from(
            start,
            frame,
            channel,
            LiveMidiMessage::NoteOn(note, velocity),
            out,
        );
        self.schedule(
            frame.saturating_add(duration),
            start,
            channel,
            LiveMidiMessage::NoteOff(note),
            None,
        );
    }

    fn process_random(
        &mut self,
        index: usize,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        out: &mut MidiFxEventBuffer,
    ) {
        let scale = self.effective_scale();
        let device = self.devices[index].as_mut().unwrap();
        let mapped = match message {
            LiveMidiMessage::NoteOn(note, velocity) if velocity > 0 => {
                let chance = device.param(0, 1.0).clamp(0.0, 1.0);
                // Preserve the recovered prototype's chance-gate semantics.
                // This policy must be confirmed before product acceptance.
                let draw = f64::from(device.next_random()) / (f64::from(u32::MAX) + 1.0);
                let selected = chance > 0.0 && (chance >= 1.0 || draw < f64::from(chance));
                if !selected {
                    None
                } else {
                    let choices = device.param(1, 1.0).clamp(1.0, 12.0) as i16;
                    let interval = device.param(2, 0.0) as i16;
                    let offset = if device.param(3, 0.0) >= 0.5 {
                        device.alternate = !device.alternate;
                        if device.alternate { choices - 1 } else { 0 }
                    } else {
                        (device.next_random() % choices as u32) as i16
                    };
                    let mapped = transpose_note(note, interval + offset - (choices - 1) / 2);
                    if device.param(4, 0.0) >= 0.5 {
                        scale_note(mapped, scale.0, scale.1, true)
                    } else {
                        Some(mapped)
                    }
                }
            }
            _ => None,
        };
        self.process_note_mapping(index, frame, channel, message, out, |_| mapped);
    }

    fn process_velocity(
        &mut self,
        index: usize,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        out: &mut MidiFxEventBuffer,
    ) {
        let Some(mut device) = self.devices[index] else {
            return;
        };
        let start = index + 1;
        let mut velocity = |input: u8| {
            let normalized = f32::from(input) / 127.0;
            let drive = device.param(0, 0.0);
            let compand = device.param(1, 0.0);
            let curve = device.param(5, 0.0);
            let mut shaped = (normalized + drive * normalized * (1.0 - normalized)).clamp(0.0, 1.0);
            shaped = if compand >= 0.0 {
                shaped.powf(1.0 + compand)
            } else {
                1.0 - (1.0 - shaped).powf(1.0 - compand)
            };
            shaped = if curve >= 0.0 {
                shaped.powf(1.0 + curve)
            } else {
                1.0 - (1.0 - shaped).powf(1.0 - curve)
            };
            let low = device.param(2, 1.0).clamp(0.0, 127.0);
            let high = device.param(3, 127.0).clamp(low, 127.0);
            let random = device.param(4, 0.0).clamp(0.0, 1.0);
            let jitter = (device.next_random() as f32 / u32::MAX as f32) * 2.0 - 1.0;
            (low + (high - low) * (shaped + jitter * random * 0.2).clamp(0.0, 1.0))
                .round()
                .clamp(1.0, 127.0) as u8
        };
        match message {
            LiveMidiMessage::NoteOn(note, value) if value > 0 => self.process_from(
                start,
                frame,
                channel,
                LiveMidiMessage::NoteOn(note, velocity(value)),
                out,
            ),
            _ => self.process_from(start, frame, channel, message, out),
        }
        self.devices[index] = Some(device);
    }

    fn process_pitch(
        &mut self,
        index: usize,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        out: &mut MidiFxEventBuffer,
    ) {
        let device = self.devices[index].as_ref().unwrap();
        let transpose = device.param(0, 0.0) as i16;
        let low = device.param(1, 0.0).clamp(0.0, 127.0) as u8;
        let high = device.param(2, 127.0).clamp(f32::from(low), 127.0) as u8;
        self.process_note_mapping(index, frame, channel, message, out, |note| {
            if (low..=high).contains(&note) {
                Some(transpose_note(note, transpose))
            } else {
                Some(note)
            }
        });
    }

    fn process_note_mapping(
        &mut self,
        index: usize,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        out: &mut MidiFxEventBuffer,
        map: impl FnOnce(u8) -> Option<u8>,
    ) {
        let start = index + 1;
        if let LiveMidiMessage::PolyPressure(input, pressure) = message {
            // Forward pressure to the actual held output, including any
            // pitch, scale or random mapping selected at note-on.
            let device = self.devices[index].as_ref().unwrap();
            let mut outputs = [false; 128];
            for mapping in &device.held_mappings[..device.held_mapping_len] {
                if mapping.channel == channel && mapping.input == input {
                    outputs[usize::from(mapping.output)] = true;
                }
            }
            for (note, present) in outputs.into_iter().enumerate() {
                if present {
                    self.process_from(
                        start,
                        frame,
                        channel,
                        LiveMidiMessage::PolyPressure(note as u8, pressure),
                        out,
                    );
                }
            }
            return;
        }
        let (input, velocity) = match message {
            LiveMidiMessage::NoteOn(note, velocity) => (note, velocity),
            LiveMidiMessage::NoteOff(note) => (note, 0),
            _ => {
                self.process_from(start, frame, channel, message, out);
                return;
            }
        };
        let device = self.devices[index].as_mut().unwrap();
        if let Some(previous) = take_mapping(device, channel, input)
            && !mapping_owns(device, channel, previous.output)
        {
            self.process_from(
                start,
                frame,
                channel,
                LiveMidiMessage::NoteOff(previous.output),
                out,
            );
        }
        if velocity == 0 {
            return;
        }
        let Some(output) = map(input) else { return };
        let device = self.devices[index].as_mut().unwrap();
        if device.held_mapping_len == MAX_HELD_MAPPINGS {
            self.fault = true;
            return;
        }
        let already_owned = mapping_owns(device, channel, output);
        device.held_mappings[device.held_mapping_len] = HeldMapping {
            channel,
            input,
            output,
            velocity,
            scale: self.event_scale,
        };
        device.held_mapping_len += 1;
        if !already_owned {
            self.process_from(
                start,
                frame,
                channel,
                LiveMidiMessage::NoteOn(output, velocity),
                out,
            );
        }
    }

    fn schedule(
        &mut self,
        at: u64,
        start: usize,
        channel: u8,
        message: LiveMidiMessage,
        strum_for: Option<u8>,
    ) {
        if self.pending_len == MIDI_FX_MAX_PENDING {
            self.fault = true;
            return;
        }
        self.pending[self.pending_len] = Some(PendingEvent {
            at,
            start: start as u8,
            channel,
            message,
            strum_for,
            scale: self.event_scale,
        });
        self.pending_len += 1;
    }

    fn remove_pending(&mut self, index: usize) -> PendingEvent {
        let event = self.pending[index].take().unwrap();
        self.pending.copy_within(index + 1..self.pending_len, index);
        self.pending_len -= 1;
        self.pending[self.pending_len] = None;
        event
    }

    fn cancel_strum(&mut self, start: usize, channel: u8, note: u8) {
        let mut index = 0;
        while index < self.pending_len {
            if self.pending[index].is_some_and(|event| {
                usize::from(event.start) == start
                    && event.channel == channel
                    && event.strum_for == Some(note)
            }) {
                self.remove_pending(index);
            } else {
                index += 1;
            }
        }
    }

    fn cancel_pending_off(&mut self, start: usize, channel: u8, note: u8) -> bool {
        let mut index = 0;
        let mut cancelled = false;
        while index < self.pending_len {
            if self.pending[index].is_some_and(|event| {
                usize::from(event.start) == start
                    && event.channel == channel
                    && event.message == LiveMidiMessage::NoteOff(note)
            }) {
                self.remove_pending(index);
                cancelled = true;
            } else {
                index += 1;
            }
        }
        cancelled
    }
}

fn take_mapping(device: &mut MidiFxDevice, channel: u8, input: u8) -> Option<HeldMapping> {
    let index = device.held_mappings[..device.held_mapping_len]
        .iter()
        .position(|n| n.channel == channel && n.input == input)?;
    let value = device.held_mappings[index];
    device.held_mapping_len -= 1;
    device.held_mappings[index] = device.held_mappings[device.held_mapping_len];
    Some(value)
}

fn mapping_owns(device: &MidiFxDevice, channel: u8, note: u8) -> bool {
    device.held_mappings[..device.held_mapping_len]
        .iter()
        .any(|n| n.channel == channel && n.output == note)
}

fn prune_arp_held(arp: &mut ArpState) {
    let mut write = 0;
    for read in 0..arp.held_len {
        if arp.held[read].active {
            arp.held[write] = arp.held[read];
            write += 1;
        }
    }
    arp.held_len = write;
}

fn division_frames(value: f32, sample_rate: u32, bpm: f32, time_signature: TimeSignature) -> f32 {
    let division = value.round().clamp(0.0, 17.0) as usize;
    let quarters = daw_core::params::MIDI_FX_DIVISION_QUARTERS[division];
    let bar_ratio = match division {
        0 | 8 | 14 => {
            f32::from(time_signature.numerator) / f32::from(time_signature.denominator.max(1))
        }
        _ => 1.0,
    };
    sample_rate as f32 * 60.0 / bpm.max(1.0) * quarters * bar_ratio
}

fn arp_interval_frames(
    device: &MidiFxDevice,
    sample_rate: u32,
    bpm: f32,
    time_signature: TimeSignature,
    step: usize,
) -> u64 {
    let nominal = if device.param(10, 0.0) >= 0.5 {
        device.param(11, 125.0) * sample_rate as f32 / 1000.0
    } else {
        division_frames(device.param(0, 4.0), sample_rate, bpm, time_signature)
    };
    let swing = device.param(6, 0.5).clamp(0.5, 0.75);
    let delta = 2.0 * (swing - 0.5);
    let multiplier = if step.is_multiple_of(2) {
        1.0 + delta
    } else {
        1.0 - delta
    };
    (nominal * multiplier).round().max(1.0) as u64
}

fn arp_pick(device: &mut MidiFxDevice, step: usize) -> HeldNote {
    let count = device.arp.held_len;
    let mode = device.param(1, 0.0).clamp(0.0, 8.0) as usize;
    let mut notes = device.arp.held;
    if mode <= 5 {
        notes[..count].sort_unstable_by_key(|note| (note.note, note.channel));
    }
    let index = match mode {
        0 => step % count,
        1 => count - 1 - step % count,
        2 | 3 => {
            let period = count.saturating_mul(2).saturating_sub(2).max(1);
            let pos = step % period;
            let up = if pos < count { pos } else { period - pos };
            if mode == 2 { up } else { count - 1 - up }
        }
        4 => {
            let pos = step % count;
            if pos.is_multiple_of(2) {
                pos / 2
            } else {
                count - 1 - pos / 2
            }
        }
        5 => {
            let pos = step % count;
            let center = (count - 1) / 2;
            if count.is_multiple_of(2) {
                if pos.is_multiple_of(2) {
                    center - pos / 2
                } else {
                    center + 1 + pos / 2
                }
            } else if pos.is_multiple_of(2) {
                center - pos / 2
            } else {
                center + pos.div_ceil(2)
            }
        }
        7 => device.next_random() as usize % count,
        _ => step % count,
    };
    notes[index]
}

fn arp_velocity(device: &MidiFxDevice, velocity: u8, step: usize) -> u8 {
    match device.param(9, 0.0) as u8 {
        1 => device.param(13, 100.0).clamp(1.0, 127.0) as u8,
        2 => (f32::from(velocity)
            * (1.0 - device.param(14, 0.2)).powi(step.min(i32::MAX as usize) as i32))
        .round()
        .clamp(1.0, 127.0) as u8,
        _ => velocity,
    }
}

fn transpose_note(note: u8, interval: i16) -> u8 {
    (i16::from(note) + interval).clamp(0, 127) as u8
}

fn scale_pattern(scale: usize) -> &'static [u8] {
    if scale == 0 {
        return &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
    }
    daw_core::ScaleMode::ALL
        .get(scale - 1)
        .copied()
        .unwrap_or(daw_core::ScaleMode::Major)
        .semitone_offsets()
}

fn scale_contains(note: u8, root: i16, scale: usize) -> bool {
    scale_pattern(scale).contains(&((i16::from(note) - root).rem_euclid(12) as u8))
}

fn scale_note(note: u8, root: i16, scale: usize, fold: bool) -> Option<u8> {
    if scale_contains(note, root, scale) {
        return Some(note);
    }
    if !fold {
        return None;
    }
    // Nearest absolute MIDI pitch, including across octaves; lower wins ties.
    for delta in 1..=12_u8 {
        if let Some(lower) = note.checked_sub(delta)
            && scale_contains(lower, root, scale)
        {
            return Some(lower);
        }
        if let Some(upper) = note.checked_add(delta)
            && upper <= 127
            && scale_contains(upper, root, scale)
        {
            return Some(upper);
        }
    }
    None
}

fn nearest_degree(relative: i16, pattern: &[u8]) -> i16 {
    let octave = relative.div_euclid(12);
    let pc = relative.rem_euclid(12);
    let (index, _) = pattern
        .iter()
        .enumerate()
        .min_by_key(|(_, value)| (i16::from(**value) - pc).abs())
        .unwrap();
    octave * pattern.len() as i16 + index as i16
}

fn chord_note(note: u8, interval: i16, in_key: bool, root: i16, scale: usize) -> u8 {
    if !in_key {
        return transpose_note(note, interval);
    }
    let pattern = scale_pattern(scale);
    let degree = nearest_degree(i16::from(note) - root, pattern);
    let offset = nearest_degree(interval, pattern);
    let target = degree + offset;
    let octave = target.div_euclid(pattern.len() as i16);
    let index = target.rem_euclid(pattern.len() as i16) as usize;
    (root + octave * 12 + i16::from(pattern[index])).clamp(0, 127) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(
        chain: &mut MidiFxChain,
        frame: u64,
        message: LiveMidiMessage,
    ) -> Vec<(u8, LiveMidiMessage)> {
        let mut output = MidiFxEventBuffer::default();
        chain.input(frame, 0, message, &mut output);
        output
            .as_slice()
            .iter()
            .filter_map(|event| event.message.map(|message| (event.channel, message)))
            .collect()
    }

    #[test]
    fn chord_in_key_maps_c_and_d_to_diatonic_triads() {
        let mut effect = MidiEffect::new(MidiEffectKind::Chord);
        effect.params[6] = 1.0;
        let mut chain = MidiFxChain::from_effects(&[effect], 1);
        let c = collect(&mut chain, 0, LiveMidiMessage::NoteOn(60, 100));
        assert_eq!(
            c,
            vec![
                (0, LiveMidiMessage::NoteOn(60, 100)),
                (0, LiveMidiMessage::NoteOn(64, 100)),
                (0, LiveMidiMessage::NoteOn(67, 100))
            ]
        );
        let _ = collect(&mut chain, 0, LiveMidiMessage::NoteOff(60));
        let d = collect(&mut chain, 0, LiveMidiMessage::NoteOn(62, 100));
        assert_eq!(
            d,
            vec![
                (0, LiveMidiMessage::NoteOn(62, 100)),
                (0, LiveMidiMessage::NoteOn(65, 100)),
                (0, LiveMidiMessage::NoteOn(69, 100))
            ]
        );
    }

    #[test]
    fn pitch_automation_keeps_release_mappings_for_each_channel() {
        let mut pitch = MidiEffect::new(MidiEffectKind::Pitch);
        pitch.params[0] = 12.0;
        let uid = pitch.uid;
        let mut chain = MidiFxChain::from_effects(&[pitch], 1);
        let mut output = MidiFxEventBuffer::default();
        chain.input(0, 0, LiveMidiMessage::NoteOn(60, 100), &mut output);
        chain.automate_param(uid, 0, 0.375, 0); // -12 semitones.
        chain.input(1, 1, LiveMidiMessage::NoteOn(60, 100), &mut output);
        chain.input(1, 2, LiveMidiMessage::NoteOn(60, 100), &mut output);
        chain.input(2, 2, LiveMidiMessage::ChannelPanic, &mut output);
        chain.input(3, 2, LiveMidiMessage::NoteOff(60), &mut output);
        chain.input(4, 0, LiveMidiMessage::NoteOn(60, 0), &mut output);
        chain.input(5, 1, LiveMidiMessage::NoteOff(60), &mut output);
        let messages: Vec<_> = output
            .as_slice()
            .iter()
            .map(|event| (event.channel, event.message.unwrap()))
            .collect();
        assert_eq!(
            messages,
            [
                (0, LiveMidiMessage::NoteOn(72, 100)),
                (1, LiveMidiMessage::NoteOn(48, 100)),
                (2, LiveMidiMessage::NoteOn(48, 100)),
                (2, LiveMidiMessage::ChannelPanic),
                (0, LiveMidiMessage::NoteOff(72)),
                (1, LiveMidiMessage::NoteOff(48)),
            ]
        );
    }

    #[test]
    fn random_is_reproducible_for_the_same_project_seed() {
        let effect = MidiEffect::new(MidiEffectKind::Random);
        let mut a = MidiFxChain::from_effects(std::slice::from_ref(&effect), 42);
        let mut b = MidiFxChain::from_effects(&[effect], 42);
        for frame in 0..32 {
            assert_eq!(
                collect(&mut a, frame, LiveMidiMessage::NoteOn(60, 90)),
                collect(&mut b, frame, LiveMidiMessage::NoteOn(60, 90))
            );
        }
    }

    #[test]
    fn arp_up_at_sixteenth_steps_through_held_notes() {
        let mut effect = MidiEffect::new(MidiEffectKind::Arp);
        effect.params[0] = 4.0; // 1/16 at the default 120 BPM clock
        let mut chain = MidiFxChain::from_effects_with_clock(&[effect], 1, 48_000, 120.0);
        assert!(collect(&mut chain, 0, LiveMidiMessage::NoteOn(67, 100)).is_empty());
        assert!(collect(&mut chain, 0, LiveMidiMessage::NoteOn(60, 100)).is_empty());
        assert!(collect(&mut chain, 0, LiveMidiMessage::NoteOn(64, 100)).is_empty());
        let mut output = MidiFxEventBuffer::default();
        chain.process_frame(0, &mut output);
        assert_eq!(
            output.as_slice()[0].message,
            Some(LiveMidiMessage::NoteOn(60, 100))
        );
        output.clear();
        chain.process_frame(6_000, &mut output);
        assert_eq!(
            output.as_slice()[0].message,
            Some(LiveMidiMessage::NoteOff(60))
        );
        assert_eq!(
            output.as_slice()[1].message,
            Some(LiveMidiMessage::NoteOn(64, 100))
        );
        output.clear();
        chain.process_frame(12_000, &mut output);
        assert_eq!(
            output.as_slice()[1].message,
            Some(LiveMidiMessage::NoteOn(67, 100))
        );
    }

    #[test]
    fn reset_clears_generated_events() {
        let mut effect = MidiEffect::new(MidiEffectKind::NoteLength);
        effect.params[0] = 2000.0;
        let mut chain = MidiFxChain::from_effects(&[effect], 1);
        let _ = collect(&mut chain, 0, LiveMidiMessage::NoteOn(60, 100));
        chain.reset();
        let mut output = MidiFxEventBuffer::default();
        chain.process_frame(100_000, &mut output);
        assert!(output.as_slice().is_empty());
    }

    #[test]
    fn chord_strum_release_cancels_future_tones() {
        let mut effect = MidiEffect::new(MidiEffectKind::Chord);
        effect.params[7] = 20.0;
        let mut chain = MidiFxChain::from_effects(std::slice::from_ref(&effect), 7);

        let first = collect(&mut chain, 0, LiveMidiMessage::NoteOn(60, 100));
        assert_eq!(first, vec![(0, LiveMidiMessage::NoteOn(60, 100))]);
        let release = collect(&mut chain, 100, LiveMidiMessage::NoteOff(60));
        // Only the root was actually sounded; cancelled future strums must
        // not release notes that another chord might own.
        assert_eq!(release.len(), 1);
        assert!(
            release
                .iter()
                .all(|(_, message)| matches!(message, LiveMidiMessage::NoteOff(..)))
        );

        let mut output = MidiFxEventBuffer::default();
        chain.process_frame(2_000, &mut output);
        assert!(output.as_slice().is_empty());
    }
}

#[cfg(test)]
mod assembly_regressions {
    use super::*;
    use LiveMidiMessage::{ChannelPanic, NoteOff, NoteOn, Panic, PolyPressure};

    fn send(
        chain: &mut MidiFxChain,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
    ) -> Vec<(u8, LiveMidiMessage)> {
        let mut out = MidiFxEventBuffer::default();
        chain.input(frame, channel, message, &mut out);
        events(&out)
    }

    fn tick(chain: &mut MidiFxChain, frame: u64) -> Vec<(u8, LiveMidiMessage)> {
        let mut out = MidiFxEventBuffer::default();
        chain.process_frame(frame, &mut out);
        events(&out)
    }

    fn events(out: &MidiFxEventBuffer) -> Vec<(u8, LiveMidiMessage)> {
        out.as_slice()
            .iter()
            .filter_map(|e| e.message.map(|m| (e.channel, m)))
            .collect()
    }

    #[test]
    fn scale_skip_and_folded_collision_release_only_last_owner() {
        let mut effect = MidiEffect::new(MidiEffectKind::Scale);
        effect.params[1] = 1.0; // C major.
        effect.params[2] = 0.0;
        let mut chain = MidiFxChain::from_effects(&[effect.clone()], 1);
        assert!(send(&mut chain, 0, 0, NoteOn(61, 100)).is_empty());
        assert!(send(&mut chain, 1, 0, NoteOff(61)).is_empty());
        effect.params[2] = 1.0;
        let mut chain = MidiFxChain::from_effects(&[effect], 1);
        assert_eq!(
            send(&mut chain, 0, 0, NoteOn(60, 100)),
            [(0, NoteOn(60, 100))]
        );
        assert!(send(&mut chain, 1, 0, NoteOn(61, 100)).is_empty());
        assert!(send(&mut chain, 2, 0, NoteOff(60)).is_empty());
        assert_eq!(send(&mut chain, 3, 0, NoteOn(61, 0)), [(0, NoteOff(60))]);
        assert_eq!(scale_note(71, 0, 2, true), Some(70)); // C natural minor: B -> Bb on tie.
        assert_eq!(scale_note(127, 0, 1, true), Some(127));
    }

    #[test]
    fn poly_pressure_follows_transposed_notes_and_channel_isolation() {
        let mut pitch = MidiEffect::new(MidiEffectKind::Pitch);
        pitch.params[0] = 12.0;
        let mut chain = MidiFxChain::from_effects(&[pitch], 1);
        assert_eq!(
            send(&mut chain, 0, 1, NoteOn(60, 100)),
            [(1, NoteOn(72, 100))]
        );
        assert_eq!(
            send(&mut chain, 1, 2, NoteOn(60, 90)),
            [(2, NoteOn(72, 90))]
        );
        assert_eq!(
            send(&mut chain, 2, 1, PolyPressure(60, 70)),
            [(1, PolyPressure(72, 70))]
        );
        assert_eq!(
            send(&mut chain, 3, 2, PolyPressure(60, 40)),
            [(2, PolyPressure(72, 40))]
        );
        assert!(send(&mut chain, 4, 1, PolyPressure(61, 80)).is_empty());
        assert_eq!(send(&mut chain, 5, 1, ChannelPanic), [(1, ChannelPanic)]);
        assert!(send(&mut chain, 6, 1, PolyPressure(60, 90)).is_empty());
        assert_eq!(send(&mut chain, 7, 2, NoteOff(60)), [(2, NoteOff(72))]);
    }

    #[test]
    fn random_channel_panic_does_not_destroy_other_channels_release_mapping() {
        let mut effect = MidiEffect::new(MidiEffectKind::Random);
        effect.params[2] = 12.0;
        let mut chain = MidiFxChain::from_effects(&[effect], 7);
        assert_eq!(
            send(&mut chain, 0, 1, NoteOn(60, 100)),
            [(1, NoteOn(72, 100))]
        );
        assert_eq!(
            send(&mut chain, 1, 2, NoteOn(60, 90)),
            [(2, NoteOn(72, 90))]
        );
        assert_eq!(send(&mut chain, 2, 1, ChannelPanic), [(1, ChannelPanic)]);
        assert!(send(&mut chain, 3, 1, NoteOff(60)).is_empty());
        assert_eq!(send(&mut chain, 4, 2, NoteOff(60)), [(2, NoteOff(72))]);
    }

    #[test]
    fn random_seed_and_scale_aware_are_effective() {
        let mut effect = MidiEffect::new(MidiEffectKind::Random);
        effect.params[1] = 12.0;
        effect.params[4] = 1.0;
        let sequence = |effect: &MidiEffect, project_seed| {
            let mut chain = MidiFxChain::from_effects(std::slice::from_ref(effect), project_seed);
            let mut pitches = Vec::new();
            for frame in 0..32_u64 {
                for (_, message) in send(&mut chain, frame * 2, 0, NoteOn(60, 90)) {
                    if let NoteOn(note, _) = message {
                        assert!(scale_contains(note, 0, 1));
                        pitches.push(note);
                    }
                }
                let _ = send(&mut chain, frame * 2 + 1, 0, NoteOff(60));
            }
            pitches
        };
        let a = sequence(&effect, 7);
        assert_eq!(a, sequence(&effect, 7));
        assert_ne!(a, sequence(&effect, 8));
    }

    #[test]
    fn chord_velocity_and_shared_tone_ownership() {
        let mut effect = MidiEffect::new(MidiEffectKind::Chord);
        effect.params[8] = 0.5;
        let mut chain = MidiFxChain::from_effects(&[effect], 7);
        assert_eq!(
            send(&mut chain, 0, 0, NoteOn(60, 100)),
            [
                (0, NoteOn(60, 100)),
                (0, NoteOn(64, 50)),
                (0, NoteOn(67, 100))
            ]
        );
        assert_eq!(
            send(&mut chain, 1, 0, NoteOn(64, 80)),
            [(0, NoteOn(68, 40)), (0, NoteOn(71, 80))]
        );
        assert_eq!(
            send(&mut chain, 2, 0, NoteOff(60)),
            [(0, NoteOff(60)), (0, NoteOff(67))]
        );
        assert_eq!(
            send(&mut chain, 3, 0, NoteOff(64)),
            [(0, NoteOff(64)), (0, NoteOff(68)), (0, NoteOff(71))]
        );
    }

    #[test]
    fn arp_free_clock_and_gate_above_one_hundred_percent() {
        let mut effect = MidiEffect::new(MidiEffectKind::Arp);
        effect.params[10] = 1.0;
        effect.params[11] = 10.0; // 480 frames.
        effect.params[2] = 1.5; // 720-frame gate.
        let mut chain = MidiFxChain::from_effects(&[effect], 7);
        assert!(send(&mut chain, 0, 0, NoteOn(64, 100)).is_empty());
        assert!(send(&mut chain, 0, 0, NoteOn(60, 90)).is_empty());
        assert_eq!(tick(&mut chain, 0), [(0, NoteOn(60, 90))]);
        assert_eq!(tick(&mut chain, 480), [(0, NoteOn(64, 100))]);
        assert_eq!(tick(&mut chain, 720), [(0, NoteOff(60))]);
        assert_eq!(tick(&mut chain, 960), [(0, NoteOn(60, 90))]);
        assert_eq!(tick(&mut chain, 1200), [(0, NoteOff(64))]);
    }

    #[test]
    fn arp_chord_mode_and_channel_panic_preserve_other_channel() {
        let mut effect = MidiEffect::new(MidiEffectKind::Arp);
        effect.params[1] = 8.0; // Existing unused index: chord-repeat.
        effect.params[2] = 1.0;
        let mut chain = MidiFxChain::from_effects(&[effect], 7);
        assert!(send(&mut chain, 0, 2, NoteOn(64, 100)).is_empty());
        assert!(send(&mut chain, 0, 1, NoteOn(60, 90)).is_empty());
        assert_eq!(
            tick(&mut chain, 0),
            [(1, NoteOn(60, 90)), (2, NoteOn(64, 100))]
        );
        assert_eq!(send(&mut chain, 1, 1, ChannelPanic), [(1, ChannelPanic)]);
        assert_eq!(
            tick(&mut chain, 6000),
            [(2, NoteOff(64)), (2, NoteOn(64, 100))]
        );
    }

    #[test]
    fn note_length_sync_retrigger_and_release_trigger() {
        let mut effect = MidiEffect::new(MidiEffectKind::NoteLength);
        effect.params[4] = 1.0; // Sync.
        effect.params[1] = 4.0; // 1/16 at 120 BPM = 6000 frames.
        effect.params[3] = 0.5; // 3000 frames.
        let mut chain = MidiFxChain::from_effects(&[effect.clone()], 7);
        assert_eq!(
            send(&mut chain, 0, 0, NoteOn(60, 100)),
            [(0, NoteOn(60, 100))]
        );
        assert!(send(&mut chain, 10, 0, NoteOff(60)).is_empty());
        assert_eq!(
            send(&mut chain, 100, 0, NoteOn(60, 90)),
            [(0, NoteOff(60)), (0, NoteOn(60, 90))]
        );
        assert!(tick(&mut chain, 3000).is_empty()); // Stale gate cancelled.
        assert_eq!(tick(&mut chain, 3100), [(0, NoteOff(60))]);
        effect.params[2] = 1.0;
        let mut chain = MidiFxChain::from_effects(&[effect], 7);
        assert!(send(&mut chain, 0, 0, NoteOn(60, 91)).is_empty());
        assert_eq!(
            send(&mut chain, 100, 0, NoteOn(60, 0)),
            [(0, NoteOn(60, 91))]
        );
        assert!(tick(&mut chain, 3099).is_empty());
        assert_eq!(tick(&mut chain, 3100), [(0, NoteOff(60))]);
    }

    #[test]
    fn bar_sync_uses_the_project_meter_for_arp_and_note_length() {
        let meter = TimeSignature::new(7, 8).unwrap();
        for (division, length) in [(0.0, 84_000), (8.0, 126_000), (14.0, 56_000), (4.0, 6_000)] {
            let mut arp = MidiEffect::new(MidiEffectKind::Arp);
            arp.params[0] = division;
            arp.params[2] = 1.0;
            let mut arp = MidiFxChain::from_effects(&[arp], 7).with_time_signature(meter);
            assert!(send(&mut arp, 0, 0, NoteOn(60, 100)).is_empty());
            assert_eq!(tick(&mut arp, 0), [(0, NoteOn(60, 100))]);
            assert!(tick(&mut arp, length - 1).is_empty());
            assert_eq!(
                tick(&mut arp, length),
                [(0, NoteOff(60)), (0, NoteOn(60, 100))]
            );

            let mut gate = MidiEffect::new(MidiEffectKind::NoteLength);
            gate.params[1] = division;
            gate.params[4] = 1.0;
            let mut gate = MidiFxChain::from_effects(&[gate], 7).with_time_signature(meter);
            assert_eq!(
                send(&mut gate, 0, 0, NoteOn(60, 100)),
                [(0, NoteOn(60, 100))]
            );
            assert!(tick(&mut gate, length - 1).is_empty());
            assert_eq!(tick(&mut gate, length), [(0, NoteOff(60))]);
        }
    }

    #[test]
    fn multiple_automation_segments_observe_current_sample_and_clear_to_base() {
        let effect = MidiEffect::new(MidiEffectKind::Pitch);
        let uid = effect.uid;
        let mut chain = MidiFxChain::from_effects(&[effect], 7);
        chain.automate_param(uid, 0, 0.5, 0);
        chain.automate_param(uid, 0, 1.0, 4);
        for (frame, pitch) in [40, 52, 64, 76, 88].into_iter().enumerate() {
            let frame = frame as u64;
            if frame > 0 {
                let _ = send(&mut chain, frame, 0, NoteOff(40));
            }
            assert_eq!(
                send(&mut chain, frame, 0, NoteOn(40, 100)),
                [(0, NoteOn(pitch, 100))]
            );
            let _ = tick(&mut chain, frame);
        }
        chain.automate_param(uid, 0, 0.5, 2);
        let _ = send(&mut chain, 5, 0, NoteOff(40));
        let _ = tick(&mut chain, 5);
        assert_eq!(
            send(&mut chain, 6, 0, NoteOn(40, 100)),
            [(0, NoteOn(64, 100))]
        );
        let _ = tick(&mut chain, 6);
        assert_eq!(send(&mut chain, 7, 0, NoteOff(40)), [(0, NoteOff(64))]);
        chain.clear_automation();
        assert_eq!(
            send(&mut chain, 7, 0, NoteOn(40, 100)),
            [(0, NoteOn(40, 100))]
        );
    }

    #[test]
    fn stopped_clock_rebase_preserves_remaining_note_length() {
        let mut effect = MidiEffect::new(MidiEffectKind::NoteLength);
        effect.params[0] = 10.0;
        let mut chain = MidiFxChain::from_effects(&[effect], 7);
        assert_eq!(
            send(&mut chain, 1000, 0, NoteOn(60, 100)),
            [(0, NoteOn(60, 100))]
        );
        chain.rebase_clock(1200, 50); // 280 remaining frames, new origin 50.
        assert!(tick(&mut chain, 329).is_empty());
        assert_eq!(tick(&mut chain, 330), [(0, NoteOff(60))]);
    }

    #[test]
    fn overflow_cannot_silently_drop_a_release() {
        let mut chain = MidiFxChain::default();
        let mut out = MidiFxEventBuffer::default();
        for _ in 0..=MIDI_FX_MAX_OUTPUT {
            out.push(0, NoteOn(60, 100));
        }
        chain.finish_output(&mut out);
        assert_eq!(events(&out), [(0, Panic)]);
        out.clear();
        for _ in 0..=MIDI_FX_MAX_PENDING {
            chain.schedule(1000, 0, 0, NoteOff(60), None);
        }
        chain.finish_output(&mut out);
        assert_eq!(events(&out), [(0, Panic)]);
        assert_eq!(chain.pending_len, 0);
    }
}

#[cfg(test)]
mod scale_context_regressions {
    use super::*;
    use LiveMidiMessage::{NoteOff, NoteOn};
    use daw_core::{PitchClass, ScaleDefinition, ScaleMode};

    fn messages(out: &MidiFxEventBuffer) -> Vec<LiveMidiMessage> {
        out.as_slice()
            .iter()
            .filter_map(|event| event.message)
            .collect()
    }

    #[test]
    fn held_arp_note_preserves_its_clip_scale_through_a_delayed_tick() {
        let arp = MidiEffect::new(MidiEffectKind::Arp);
        let mut chord = MidiEffect::new(MidiEffectKind::Chord);
        chord.params[6] = 1.0;
        let mut chain = MidiFxChain::from_effects(&[arp, chord], 7);
        let minor = ScaleDefinition::new(PitchClass::C, ScaleMode::NaturalMinor);
        let mut out = MidiFxEventBuffer::default();
        chain.input_with_scale(0, 0, NoteOn(60, 100), Some(minor), &mut out);
        assert!(out.as_slice().is_empty());
        chain.process_frame(0, &mut out);
        assert_eq!(
            messages(&out),
            [NoteOn(60, 100), NoteOn(63, 100), NoteOn(67, 100)]
        );
        out.clear();
        chain.process_frame(6000, &mut out);
        assert_eq!(
            messages(&out),
            [
                NoteOff(60),
                NoteOff(63),
                NoteOff(67),
                NoteOn(60, 100),
                NoteOn(63, 100),
                NoteOn(67, 100)
            ]
        );
    }

    #[test]
    fn clip_scale_override_does_not_leak_into_live_notes() {
        let mut chord = MidiEffect::new(MidiEffectKind::Chord);
        chord.params[6] = 1.0;
        let mut chain = MidiFxChain::from_effects(&[chord], 7);
        let minor = ScaleDefinition::new(PitchClass::C, ScaleMode::NaturalMinor);
        let mut out = MidiFxEventBuffer::default();
        chain.input_with_scale(0, 0, NoteOn(60, 100), Some(minor), &mut out);
        assert_eq!(
            messages(&out),
            [NoteOn(60, 100), NoteOn(63, 100), NoteOn(67, 100)]
        );
        out.clear();
        chain.input(1, 0, NoteOff(60), &mut out);
        out.clear();
        chain.input(2, 0, NoteOn(60, 100), &mut out);
        assert_eq!(
            messages(&out),
            [NoteOn(60, 100), NoteOn(64, 100), NoteOn(67, 100)]
        );
    }
}

#[cfg(test)]
mod assembly_all_device_automation {
    use super::*;
    use daw_core::params::{midi_effect_param_info, midi_effect_params};

    #[test]
    fn every_midi_fx_parameter_follows_two_sample_exact_segments() {
        for kind in MidiEffectKind::ALL {
            let effect = MidiEffect::new(kind);
            let uid = effect.uid;
            let mut chain = MidiFxChain::from_effects(&[effect], 1);
            let mut out = MidiFxEventBuffer::default();
            for &(id, _, min, max) in midi_effect_params(kind) {
                let info = midi_effect_param_info(kind, id).unwrap();
                chain.automate_param(uid, id, 0.0, 0);
                chain.automate_param(uid, id, 1.0, 4);
                for frame in 0..4 {
                    out.clear();
                    chain.process_frame(frame, &mut out);
                }
                let device = chain.devices[0].as_ref().unwrap();
                assert_eq!(device.params[usize::from(id)], max, "{kind:?} {id}");
                chain.automate_param(uid, id, 0.0, 4);
                for frame in 4..8 {
                    out.clear();
                    chain.process_frame(frame, &mut out);
                }
                assert_eq!(
                    chain.devices[0].as_ref().unwrap().params[usize::from(id)],
                    min,
                    "{kind:?} {id}"
                );
                chain.clear_automation();
                assert_eq!(
                    chain.devices[0].as_ref().unwrap().params[usize::from(id)],
                    info.default,
                    "{kind:?} {id}"
                );
            }
        }
    }
}
