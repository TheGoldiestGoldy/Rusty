// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded MIDI processors that sit immediately before a MIDI instrument.
//!
//! The project model is intentionally not present here. A graph compile copies
//! the persisted devices into this fixed-capacity state machine; after that,
//! note processing, generated events, and note cleanup are all allocation-free.

use crate::live_plugin::LiveMidiMessage;
use daw_core::{MidiEffect, MidiEffectKind};

pub const MIDI_FX_MAX_DEVICES: usize = 7;
pub const MIDI_FX_MAX_PENDING: usize = 256;
pub const MIDI_FX_MAX_OUTPUT: usize = 64;
const MAX_HELD: usize = 32;
const MAX_HELD_MAPPINGS: usize = 128;
const MAX_PARAMS: usize = 10;
const CHORD_INTERVALS: usize = 6;

#[derive(Clone, Copy, Debug)]
struct PendingEvent {
    at: u64,
    start: u8,
    channel: u8,
    message: LiveMidiMessage,
    strum_for: Option<u8>,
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
}

impl Default for MidiFxEventBuffer {
    fn default() -> Self {
        Self {
            events: [MidiFxEvent::default(); MIDI_FX_MAX_OUTPUT],
            len: 0,
        }
    }
}

impl MidiFxEventBuffer {
    pub fn clear(&mut self) {
        self.len = 0;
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
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct HeldNote {
    note: u8,
    velocity: u8,
    channel: u8,
    active: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct HeldMapping {
    channel: u8,
    input: u8,
    output: u8,
}

#[derive(Clone, Copy, Debug)]
struct HeldChord {
    input: u8,
    channel: u8,
    tones: [u8; CHORD_INTERVALS],
    len: usize,
}

impl HeldChord {
    fn tones(&self) -> &[u8] {
        &self.tones[..self.len]
    }
}

#[derive(Clone, Copy, Debug)]
struct ArpState {
    held: [HeldNote; MAX_HELD],
    held_len: usize,
    cursor: usize,
    current_note: u8,
    current_channel: u8,
    current_active: bool,
    next_tick: u64,
    started: bool,
}

impl Default for ArpState {
    fn default() -> Self {
        Self {
            held: [HeldNote::default(); MAX_HELD],
            held_len: 0,
            cursor: 0,
            current_note: 0,
            current_channel: 0,
            current_active: false,
            next_tick: 0,
            started: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct MidiFxDevice {
    uid: u64,
    kind: MidiEffectKind,
    enabled: bool,
    params: [f32; MAX_PARAMS],
    param_len: usize,
    rng: u64,
    alternate: bool,
    arp: ArpState,
    chords: [Option<HeldChord>; MAX_HELD],
    held_mappings: [HeldMapping; MAX_HELD_MAPPINGS],
    held_mapping_len: usize,
    mapped_notes: [u8; 128],
    mapped_valid: [bool; 128],
}

impl MidiFxDevice {
    fn from_model(effect: &MidiEffect, project_seed: u64) -> Self {
        let values = effect.param_values();
        let mut params = [0.0; MAX_PARAMS];
        let param_len = values.len().min(MAX_PARAMS);
        params[..param_len].copy_from_slice(&values[..param_len]);
        Self {
            uid: effect.uid,
            kind: effect.kind,
            enabled: effect.enabled,
            params,
            param_len,
            rng: project_seed
                ^ effect.uid.rotate_left(17)
                ^ (effect.kind as u64).wrapping_mul(0x9e37_79b9),
            alternate: false,
            arp: ArpState::default(),
            chords: [None; MAX_HELD],
            held_mappings: [HeldMapping::default(); MAX_HELD_MAPPINGS],
            held_mapping_len: 0,
            mapped_notes: [0; 128],
            mapped_valid: [false; 128],
        }
    }

    fn param(&self, index: usize, fallback: f32) -> f32 {
        if index < self.param_len {
            self.params[index]
        } else {
            fallback
        }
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
    project_scale_root: i16,
    project_scale_mode: usize,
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
            project_scale_root: 0,
            project_scale_mode: 1,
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
    pub fn automate_param(&mut self, uid: u64, param: u16, value: f32, _frames: u32) {
        let value = if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            return;
        };
        for device in self.devices[..self.len].iter_mut().flatten() {
            if device.uid != uid {
                continue;
            }
            let Some((index, _, min, max)) = daw_core::params::midi_effect_params(device.kind)
                .iter()
                .find(|&&(index, ..)| index == param)
                .copied()
            else {
                return;
            };
            let index = usize::from(index);
            if index < MAX_PARAMS {
                device.params[index] = min + (max - min) * value;
                device.param_len = device.param_len.max(index + 1);
            }
            return;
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
            current.rng = previous.rng;
            current.alternate = previous.alternate;
            current.arp = previous.arp;
            current.chords = previous.chords;
            current.held_mappings = previous.held_mappings;
            current.held_mapping_len = previous.held_mapping_len;
            current.mapped_notes = previous.mapped_notes;
            current.mapped_valid = previous.mapped_valid;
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
        match message {
            LiveMidiMessage::Panic | LiveMidiMessage::ChannelPanic => {
                self.reset_after_panic(
                    (message == LiveMidiMessage::ChannelPanic).then_some(channel),
                );
                out.push(channel, message);
            }
            _ => self.process_from(0, frame, channel, message, out),
        }
    }

    /// Drain generated notes due at one exact project frame. Called before the
    /// instrument samples each frame, in both block and frame rendering.
    pub fn process_frame(&mut self, frame: u64, out: &mut MidiFxEventBuffer) {
        for index in 0..self.len {
            let Some(device) = &self.devices[index] else {
                continue;
            };
            if !device.enabled || device.kind != MidiEffectKind::Arp {
                continue;
            }
            if device.arp.held_len == 0 || !device.arp.started || frame < device.arp.next_tick {
                continue;
            }
            self.arp_tick(index, frame, out);
        }
        let mut index = 0;
        while index < self.pending_len {
            let Some(event) = self.pending[index] else {
                index += 1;
                continue;
            };
            if event.at > frame {
                index += 1;
                continue;
            }
            self.pending[index] = self.pending[self.pending_len - 1];
            self.pending[self.pending_len - 1] = None;
            self.pending_len -= 1;
            self.process_from(
                usize::from(event.start),
                frame,
                event.channel,
                event.message,
                out,
            );
        }
    }

    pub fn reset(&mut self) {
        self.reset_after_panic(None);
    }

    fn reset_after_panic(&mut self, channel: Option<u8>) {
        self.pending.fill(None);
        self.pending_len = 0;
        for device in self.devices[..self.len].iter_mut().flatten() {
            device.arp = ArpState::default();
            device.chords.fill(None);
            let len = std::mem::take(&mut device.held_mapping_len);
            if let Some(channel) = channel {
                // Other channels can still hold notes on multitimbral instruments.
                for slot in 0..len {
                    let mapping = device.held_mappings[slot];
                    if mapping.channel != channel {
                        device.held_mappings[device.held_mapping_len] = mapping;
                        device.held_mapping_len += 1;
                    }
                }
            }
            device.mapped_valid = [false; 128];
            device.alternate = false;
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
        let Some(device) = self.devices[index].as_mut() else {
            return;
        };
        let start = index + 1;
        match message {
            LiveMidiMessage::NoteOn(note, velocity) if velocity > 0 => {
                if device.arp.held_len < MAX_HELD
                    && !device.arp.held[..device.arp.held_len]
                        .iter()
                        .any(|held| held.active && held.note == note && held.channel == channel)
                {
                    device.arp.held[device.arp.held_len] = HeldNote {
                        note,
                        velocity,
                        channel,
                        active: true,
                    };
                    device.arp.held_len += 1;
                }
                if !device.arp.started {
                    device.arp.started = true;
                    device.arp.next_tick = frame;
                    self.arp_tick(index, frame, out);
                }
            }
            LiveMidiMessage::NoteOff(note) => {
                let keep = device.param(8, 0.0) >= 0.5 || device.param(7, 0.0) >= 0.5;
                if !keep {
                    for held in &mut device.arp.held[..device.arp.held_len] {
                        if held.active && held.note == note && held.channel == channel {
                            held.active = false;
                        }
                    }
                    let mut write = 0;
                    for read in 0..device.arp.held_len {
                        if device.arp.held[read].active {
                            device.arp.held[write] = device.arp.held[read];
                            write += 1;
                        }
                    }
                    device.arp.held_len = write;
                }
                if device.arp.held_len == 0 && device.arp.current_active {
                    let current = device.arp.current_note;
                    let current_channel = device.arp.current_channel;
                    device.arp.current_active = false;
                    self.process_from(
                        start,
                        frame,
                        current_channel,
                        LiveMidiMessage::NoteOff(current),
                        out,
                    );
                }
            }
            _ => self.process_from(start, frame, channel, message, out),
        }
    }

    fn arp_tick(&mut self, index: usize, frame: u64, out: &mut MidiFxEventBuffer) {
        let Some(mut device) = self.devices[index] else {
            return;
        };
        if device.arp.held_len == 0 {
            device.arp.started = false;
            self.devices[index] = Some(device);
            return;
        }
        let step = arp_step(&device);
        let next = arp_pick(&mut device, step);
        let interval = arp_interval_frames(&device, self.sample_rate, self.bpm, step);
        let gate = device.param(2, 0.8).clamp(0.0, 1.0);
        let start = index + 1;
        if device.arp.current_active {
            self.process_from(
                start,
                frame,
                device.arp.current_channel,
                LiveMidiMessage::NoteOff(device.arp.current_note),
                out,
            );
        }
        device.arp.current_note = next.note;
        device.arp.current_channel = next.channel;
        device.arp.current_active = true;
        let note = transpose_note(next.note, device.param(5, 0.0) as i16);
        let octaves = device.param(3, 1.0).round().clamp(1.0, 4.0) as u8;
        let octave = (step / device.arp.held_len.max(1)) as u8 % octaves;
        let note = note.saturating_add(octave.saturating_mul(12)).min(127);
        device.arp.current_note = note;
        self.process_from(
            start,
            frame,
            next.channel,
            LiveMidiMessage::NoteOn(note, arp_velocity(&device, next.velocity)),
            out,
        );
        if gate < 1.0 {
            self.schedule(
                frame.saturating_add(((interval as f32) * gate) as u64),
                start,
                next.channel,
                LiveMidiMessage::NoteOff(note),
                None,
            );
        }
        device.arp.next_tick = frame.saturating_add(interval.max(1));
        self.devices[index] = Some(device);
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
                self.release_chord(index, frame, channel, note, out);
                self.process_from(start, frame, channel, message, out);
                let Some(device) = self.devices[index].as_mut() else {
                    return;
                };
                let in_key = device.param(6, 0.0) >= 0.5;
                let strum =
                    (device.param(7, 0.0).max(0.0) * self.sample_rate as f32 / 1000.0) as u64;
                let Some(slot) = device.chords.iter_mut().find(|slot| slot.is_none()) else {
                    // The root already sounds; skip tones we couldn't track for release.
                    return;
                };
                let mut chord = HeldChord {
                    input: note,
                    channel,
                    tones: [0; CHORD_INTERVALS],
                    len: 0,
                };
                for &interval in &device.params[..CHORD_INTERVALS] {
                    if interval != 0.0 {
                        chord.tones[chord.len] = chord_note(note, interval as i16, in_key);
                        chord.len += 1;
                    }
                }
                *slot = Some(chord);
                for (offset, &tone) in chord.tones().iter().enumerate() {
                    let event = LiveMidiMessage::NoteOn(tone, velocity);
                    if strum == 0 {
                        self.process_from(start, frame, channel, event, out);
                    } else {
                        let at = frame.saturating_add(strum.saturating_mul(offset as u64 + 1));
                        self.schedule(at, start, channel, event, Some(note));
                    }
                }
            }
            LiveMidiMessage::NoteOff(note) => {
                self.process_from(start, frame, channel, message, out);
                self.release_chord(index, frame, channel, note, out);
            }
            _ => self.process_from(start, frame, channel, message, out),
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
                .find(|slot| {
                    slot.is_some_and(|chord| chord.channel == channel && chord.input == note)
                })
                .and_then(Option::take)
        }) else {
            return;
        };
        let start = index + 1;
        self.cancel_strum(start, channel, note);
        for &tone in chord.tones() {
            self.process_from(start, frame, channel, LiveMidiMessage::NoteOff(tone), out);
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
        let root = if use_project {
            self.project_scale_root
        } else {
            device.param(0, 0.0) as i16
        };
        let scale = if use_project {
            self.project_scale_mode
        } else {
            device.param(1, 0.0) as usize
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
        let device = self.devices[index]
            .as_ref()
            .unwrap_or_else(|| unreachable!());
        let start = index + 1;
        match message {
            LiveMidiMessage::NoteOn(note, velocity) if velocity > 0 => {
                let length = device.param(0, 100.0).max(1.0) as u64;
                let gate = device.param(3, 1.0).clamp(0.0, 1.0);
                self.process_from(start, frame, channel, message, out);
                self.schedule(
                    frame.saturating_add(
                        ((length as f32 * self.sample_rate as f32 / 1000.0) * gate) as u64,
                    ),
                    start,
                    channel,
                    LiveMidiMessage::NoteOff(note),
                    None,
                );
            }
            LiveMidiMessage::NoteOff(_) if device.param(2, 1.0) >= 0.5 => {
                self.process_from(start, frame, channel, message, out)
            }
            _ => self.process_from(start, frame, channel, message, out),
        }
    }

    fn process_random(
        &mut self,
        index: usize,
        frame: u64,
        channel: u8,
        message: LiveMidiMessage,
        out: &mut MidiFxEventBuffer,
    ) {
        let start = index + 1;
        let Some(device) = self.devices[index].as_mut() else {
            return;
        };
        match message {
            LiveMidiMessage::NoteOn(note, velocity) if velocity > 0 => {
                let chance = device.param(0, 1.0).clamp(0.0, 1.0);
                if (device.next_random() as f32 / u32::MAX as f32) > chance {
                    device.mapped_valid[note as usize] = false;
                    return;
                }
                let choices = device.param(1, 1.0).round().clamp(1.0, 12.0) as i16;
                let interval = device.param(2, 0.0) as i16;
                let offset = if device.param(3, 0.0) >= 0.5 {
                    device.alternate = !device.alternate;
                    if device.alternate { choices - 1 } else { 0 }
                } else {
                    (device.next_random() % choices as u32) as i16
                };
                let mapped = transpose_note(note, interval + offset - (choices - 1) / 2);
                device.mapped_notes[note as usize] = mapped;
                device.mapped_valid[note as usize] = true;
                self.process_from(
                    start,
                    frame,
                    channel,
                    LiveMidiMessage::NoteOn(mapped, velocity),
                    out,
                );
            }
            LiveMidiMessage::NoteOff(note) => {
                if device.mapped_valid[note as usize] {
                    let mapped = device.mapped_notes[note as usize];
                    device.mapped_valid[note as usize] = false;
                    self.process_from(start, frame, channel, LiveMidiMessage::NoteOff(mapped), out);
                }
            }
            _ => self.process_from(start, frame, channel, message, out),
        }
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
            (low + (high - low) * (shaped + jitter * random * 0.2).clamp(0.0, 1.0)).round() as u8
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
                transpose_note(note, transpose)
            } else {
                note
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
        map: impl FnOnce(u8) -> u8,
    ) {
        let start = index + 1;
        let (input, velocity) = match message {
            LiveMidiMessage::NoteOn(note, velocity) => (note, velocity),
            LiveMidiMessage::NoteOff(note) => (note, 0),
            _ => {
                self.process_from(start, frame, channel, message, out);
                return;
            }
        };
        let device = self.devices[index].as_mut().unwrap();
        let held = device.held_mappings[..device.held_mapping_len]
            .iter()
            .position(|note| note.channel == channel && note.input == input);
        if velocity == 0 {
            if let Some(slot) = held {
                let output = device.held_mappings[slot].output;
                device.held_mapping_len -= 1;
                device.held_mappings[slot] = device.held_mappings[device.held_mapping_len];
                self.process_from(start, frame, channel, LiveMidiMessage::NoteOff(output), out);
            }
            return;
        }

        let output = map(input);
        let previous = if let Some(slot) = held {
            let previous = device.held_mappings[slot].output;
            device.held_mappings[slot].output = output;
            (previous != output).then_some(previous)
        } else {
            // Only start a note if we can track its release, including dry notes
            // whose pitch may stop being dry after a parameter edit.
            if device.held_mapping_len == MAX_HELD_MAPPINGS {
                return;
            }
            device.held_mappings[device.held_mapping_len] = HeldMapping {
                channel,
                input,
                output,
            };
            device.held_mapping_len += 1;
            None
        };
        if let Some(previous) = previous {
            self.process_from(
                start,
                frame,
                channel,
                LiveMidiMessage::NoteOff(previous),
                out,
            );
        }
        self.process_from(
            start,
            frame,
            channel,
            LiveMidiMessage::NoteOn(output, velocity),
            out,
        );
    }

    fn schedule(
        &mut self,
        at: u64,
        start: usize,
        channel: u8,
        message: LiveMidiMessage,
        strum_for: Option<u8>,
    ) {
        if self.pending_len < MIDI_FX_MAX_PENDING {
            self.pending[self.pending_len] = Some(PendingEvent {
                at,
                start: start as u8,
                channel,
                message,
                strum_for,
            });
            self.pending_len += 1;
        }
    }

    fn cancel_strum(&mut self, start: usize, channel: u8, note: u8) {
        let mut index = 0;
        while index < self.pending_len {
            let cancel = self.pending[index].is_some_and(|event| {
                usize::from(event.start) == start
                    && event.channel == channel
                    && event.strum_for == Some(note)
            });
            if cancel {
                self.pending[index] = self.pending[self.pending_len - 1];
                self.pending[self.pending_len - 1] = None;
                self.pending_len -= 1;
            } else {
                index += 1;
            }
        }
    }
}

fn arp_interval_frames(device: &MidiFxDevice, sample_rate: u32, bpm: f32, step: usize) -> u64 {
    let quarter = sample_rate as f32 * 60.0 / bpm.max(1.0);
    let division = device.param(0, 4.0).round().clamp(0.0, 7.0) as usize;
    let quarters = [4.0, 2.0, 1.0, 0.5, 0.25, 0.125, 1.0 / 3.0, 1.0 / 6.0][division];
    let swing = device.param(6, 0.5).clamp(0.0, 1.0);
    let swing_delta = swing - 0.5;
    let multiplier = if step % 2 == 1 {
        1.0 + swing_delta
    } else {
        1.0 - swing_delta
    };
    (quarter * quarters * multiplier).max(1.0) as u64
}

fn arp_step(device: &MidiFxDevice) -> usize {
    device.arp.cursor
}

fn arp_pick(device: &mut MidiFxDevice, step: usize) -> HeldNote {
    let count = device.arp.held_len.max(1);
    let mode = device.param(1, 0.0).round().clamp(0.0, 8.0) as usize;
    let index = match mode {
        0 => step % count,
        1 => count - 1 - (step % count),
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
            let center = (count - 1) / 2;
            let distance = step.div_ceil(2);
            if step.is_multiple_of(2) {
                center.saturating_sub(distance)
            } else {
                (center + distance).min(count - 1)
            }
        }
        6 => step % count,
        7 => (device.next_random() as usize) % count,
        _ => step % count,
    };
    device.arp.cursor = device.arp.cursor.wrapping_add(1);
    device.arp.held[index]
}

fn arp_velocity(device: &MidiFxDevice, velocity: u8) -> u8 {
    match device.param(9, 0.0).round() as u8 {
        1 => 100,
        2 => velocity.saturating_add(12).min(127),
        _ => velocity,
    }
}

fn transpose_note(note: u8, interval: i16) -> u8 {
    (i16::from(note) + interval).clamp(0, 127) as u8
}

fn chord_note(note: u8, interval: i16, in_key: bool) -> u8 {
    if !in_key {
        return transpose_note(note, interval);
    }
    let degree_interval = nearest_major_degree(interval);
    diatonic_shift(note, degree_interval)
}

fn nearest_major_degree(interval: i16) -> i16 {
    let major: [i16; 7] = [0, 2, 4, 5, 7, 9, 11];
    let octave = interval.div_euclid(12);
    let pc = interval.rem_euclid(12);
    let degree = major
        .iter()
        .enumerate()
        .min_by_key(|(_, value)| (**value - pc).abs())
        .map_or(0, |(index, _)| index as i16);
    octave * 7 + degree
}

fn diatonic_shift(note: u8, degrees: i16) -> u8 {
    let major = [0, 2, 4, 5, 7, 9, 11];
    let octave = i16::from(note).div_euclid(12);
    let pc = i16::from(note).rem_euclid(12);
    let base_degree = major
        .iter()
        .enumerate()
        .min_by_key(|(_, value)| (**value - pc).abs())
        .map_or(0, |(index, _)| index as i16);
    let target = base_degree + degrees;
    let target_octave = target.div_euclid(7);
    let target_degree = target.rem_euclid(7) as usize;
    (octave + target_octave)
        .saturating_mul(12)
        .saturating_add(major[target_degree])
        .clamp(0, 127) as u8
}

fn scale_note(note: u8, root: i16, scale: usize, fold: bool) -> u8 {
    let patterns: [&[i16]; 13] = [
        &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
        &[0, 2, 4, 5, 7, 9, 11],
        &[0, 2, 3, 5, 7, 8, 10],
        &[0, 2, 3, 5, 7, 9, 10],
        &[0, 2, 4, 5, 7, 9, 11],
        &[0, 2, 3, 5, 7, 9, 10],
        &[0, 1, 3, 5, 7, 8, 10],
        &[0, 2, 4, 6, 7, 9, 11],
        &[0, 2, 4, 5, 7, 9, 10],
        &[0, 1, 3, 5, 6, 8, 10],
        &[0, 2, 4, 7, 9],
        &[0, 3, 5, 7, 10],
        &[0, 3, 5, 6, 7, 10],
    ];
    let pattern = patterns
        .get(scale.min(patterns.len() - 1))
        .copied()
        .unwrap_or(patterns[0]);
    if pattern.len() == 12 {
        return note;
    }
    let pitch = i16::from(note) - root;
    let octave = pitch.div_euclid(12);
    let pc = pitch.rem_euclid(12);
    if let Some(&allowed) = pattern.iter().find(|&&value| value == pc) {
        return (octave * 12 + root + allowed).clamp(0, 127) as u8;
    }
    if !fold {
        return note;
    }
    let nearest = pattern
        .iter()
        .min_by_key(|value| (**value - pc).abs())
        .copied()
        .unwrap_or(0);
    (octave * 12 + root + nearest).clamp(0, 127) as u8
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
        assert_eq!(
            collect(&mut chain, 0, LiveMidiMessage::NoteOn(60, 100)),
            vec![(0, LiveMidiMessage::NoteOn(60, 100))]
        );
        assert!(collect(&mut chain, 0, LiveMidiMessage::NoteOn(64, 100)).is_empty());
        assert!(collect(&mut chain, 0, LiveMidiMessage::NoteOn(67, 100)).is_empty());
        let mut output = MidiFxEventBuffer::default();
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
        assert_eq!(release.len(), 3);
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
