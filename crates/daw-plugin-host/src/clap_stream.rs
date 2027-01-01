// SPDX-License-Identifier: GPL-3.0-or-later
//! Isolated low-latency CLAP audio-effect/instrument worker.
//!
//! Wire protocol on stdin/stdout (little-endian):
//!   parent -> child: `opcode:u8`, 128-frame interleaved stereo f32 audio,
//!                    then for instruments `count:u8` + up to 255 x
//!                    (offset,data1,data2,channel/kind)
//!   child -> parent: `status:u8`, 128-frame interleaved stereo f32 audio,
//!                    then if status bit 0 is set `len:u32` + native state bytes
//!   startup: child writes the versioned worker handshake (magic, protocol
//!            version, reported latency u32, tail u32) before blocks, then the
//!            parameter list (see `daw_engine::plugin_params`).
//!   opcode bit 1: a parameter event packet follows; bit 2: report moved values.
//!   status bit 2: a parameter value report follows the audio (and state).
//!   Editor commands, control packets and notices: `daw_engine::plugin_editor`.
//!
//! opcode bit 0 asks for a state snapshot; the answer (status bit 0 or 1)
//! may come on a later reply. The plugin still runs only in this supervised
//! child, never in the DAW audio callback. Two threads (launch 03): this
//! module's audio thread owns stdin/stdout and the processor; the main
//! thread (`clap_host`) owns the instance, its editor window and timers. No
//! stdout logging is allowed: every byte after the readiness prefix is
//! audio/state.
use crate::clap_host::{HostMain, HostShared, HostState, MainJobs, MainLoop, RustyHost, host_info};
use crate::worker_link::{AudioLink, MainJob};
use clack_host::events::event_types::{
    MidiEvent, NoteChokeEvent, NoteExpressionEvent, NoteExpressionType, NoteOffEvent, NoteOnEvent,
    ParamGestureBeginEvent, ParamGestureEndEvent, ParamValueEvent, TransportEvent, TransportFlags,
};
use clack_host::extensions::prelude::*;
use clack_host::factory::plugin::PluginFactory;
use clack_host::prelude::*;
use clack_host::stream::{InputStream, OutputStream};
use clap_sys::{
    ext::{
        audio_ports::{CLAP_EXT_AUDIO_PORTS, clap_audio_port_info, clap_plugin_audio_ports},
        latency::{CLAP_EXT_LATENCY, clap_plugin_latency},
        note_ports::{CLAP_EXT_NOTE_PORTS, CLAP_NOTE_DIALECT_MIDI, clap_plugin_note_ports},
        params::{
            CLAP_EXT_PARAMS, CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_BYPASS, CLAP_PARAM_IS_HIDDEN,
            CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED, clap_param_info, clap_plugin_params,
        },
        state::{CLAP_EXT_STATE, clap_plugin_state},
        tail::{CLAP_EXT_TAIL, clap_plugin_tail},
    },
    plugin::clap_plugin,
};
use daw_engine::live_plugin::{
    LIVE_MIDI_CAPACITY, LIVE_MIDI_PACKET_BYTES, LiveMidiEvent, LiveMidiMessage, PluginTiming,
    encode_worker_ready,
};
use daw_engine::plugin_editor::{
    EditorCommand, OPCODE_COMMAND, OPCODE_CONTROL, OPCODE_SIDECHAIN, STATUS_CONTROL,
    STATUS_NOTICES, encode_notices,
};
use daw_engine::plugin_params::{
    LIVE_PARAM_CAPACITY, OPCODE_REFRESH, PluginParamInfo, PluginParamValue, flags as param_flags,
};
use std::os::fd::AsFd;
use std::{
    collections::HashMap,
    ffi::CStr,
    fs,
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering, mpsc},
    time::Duration,
};

pub const STREAM_BLOCK: usize = 128;
const CHANNELS: usize = 2;
const BYTES: usize = STREAM_BLOCK * CHANNELS * 4;
/// One raw-MIDI panic expands to 16 channels x 3 controllers (64, 123, 120).
const CLAP_RAW_PANIC_EVENTS: usize = 16 * 3;
/// Preallocate the worst-case input event list for a full MIDI/parameter
/// packet so the audio thread never grows it while processing a block.
const CLAP_INPUT_EVENT_CAPACITY: usize =
    LIVE_MIDI_CAPACITY * CLAP_RAW_PANIC_EVENTS + LIVE_PARAM_CAPACITY;
const STATE_SAVED: u8 = 1;
const STATE_FAILED: u8 = 2;

/// Minimal host-side view of the CLAP state extension. Only the main-thread
/// worker calls it; the extension pointer belongs to the live plugin instance.
#[derive(Copy, Clone)]
struct PluginStateExt(RawExtension<PluginExtensionSide, clap_plugin_state>);

// SAFETY: CLAP_EXT_STATE is the CLAP state extension identifier and the raw
// pointer is ABI-compatible with `clap_plugin_state`.
unsafe impl Extension for PluginStateExt {
    const IDENTIFIERS: &[&CStr] = &[CLAP_EXT_STATE];
    type ExtensionSide = PluginExtensionSide;

    unsafe fn from_raw(raw: RawExtension<Self::ExtensionSide>) -> Self {
        // SAFETY: clack calls from_raw only with the pointer that get_extension returned for
        // CLAP_EXT_STATE, and this cast only sets the type to clap_plugin_state, the table for that identifier.
        Self(unsafe { raw.cast() })
    }
}

struct StateWriter<'a> {
    bytes: &'a mut Vec<u8>,
    overflowed: bool,
}

impl Write for StateWriter<'_> {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let limit = daw_engine::live_plugin::MAX_PLUGIN_STATE_BYTES;
        if input.len() > limit.saturating_sub(self.bytes.len()) {
            self.overflowed = true;
            return Err(io::Error::other(
                "CLAP state exceeds the native state limit",
            ));
        }
        self.bytes.extend_from_slice(input);
        Ok(input.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl PluginStateExt {
    fn save(self, plugin: *const clap_plugin, out: &mut Vec<u8>) -> Result<(), String> {
        // SAFETY: the extension pointer stays valid while this worker owns the
        // plugin instance, and state save is called from its main thread.
        let state = unsafe { self.0.as_ptr().as_ref() };
        let save = state
            .save
            .ok_or("CLAP state extension has no save callback")?;
        let mut writer = StateWriter {
            bytes: out,
            overflowed: false,
        };
        let mut stream = OutputStream::from_writer(&mut writer);
        // SAFETY: `plugin` is the matching live instance and `stream` is a
        // valid host-managed output stream for the duration of the call.
        if unsafe { save(plugin, stream.as_raw_mut()) } && !writer.overflowed {
            Ok(())
        } else {
            Err("CLAP plugin refused to save state".into())
        }
    }

    fn load(self, plugin: *const clap_plugin, bytes: &[u8]) -> Result<(), String> {
        // SAFETY: see `save`; the extension and instance are still alive.
        let state = unsafe { self.0.as_ptr().as_ref() };
        let load = state
            .load
            .ok_or("CLAP state extension has no load callback")?;
        let mut reader = Cursor::new(bytes);
        let mut stream = InputStream::from_reader(&mut reader);
        // SAFETY: `plugin` is the matching live instance and `stream` is a
        // valid host-managed input stream for the duration of the call.
        if unsafe { load(plugin, stream.as_raw_mut()) } {
            Ok(())
        } else {
            Err("CLAP plugin refused the saved state".into())
        }
    }
}

#[derive(Copy, Clone)]
/// Host-side view of the CLAP audio-ports extension. The raw table is queried
/// on the main thread while the plugin is live; the audio thread only uses the
/// resulting port count.
struct PluginAudioPortsExt(RawExtension<PluginExtensionSide, clap_plugin_audio_ports>);

// SAFETY: the identifier matches the ABI-compatible `clap_plugin_audio_ports`.
unsafe impl Extension for PluginAudioPortsExt {
    const IDENTIFIERS: &[&CStr] = &[CLAP_EXT_AUDIO_PORTS];
    type ExtensionSide = PluginExtensionSide;

    #[inline]
    unsafe fn from_raw(raw: RawExtension<Self::ExtensionSide>) -> Self {
        // SAFETY: clack calls from_raw only with the pointer that get_extension returned for
        // CLAP_EXT_AUDIO_PORTS, and this cast only sets the type to clap_plugin_audio_ports, the table for that identifier.
        Self(unsafe { raw.cast() })
    }
}

impl PluginAudioPortsExt {
    /// Whether the plug-in declares exactly two stereo input ports: the main
    /// port and the second port that carries the key.
    fn has_second_input(self, plugin: *const clap_plugin) -> bool {
        // SAFETY: the extension pointer belongs to the live plugin instance.
        let ports = unsafe { self.0.as_ptr().as_ref() };
        let (Some(count), Some(get)) = (ports.count, ports.get) else {
            return false;
        };
        // SAFETY: queried for the live plugin instance on its main thread.
        unsafe {
            // We supply exactly two input buffers; a plug-in declaring more
            // ports must not be given a shorter array than it advertised.
            if count(plugin, true) != 2 {
                return false;
            }
            let mut info = clap_audio_port_info {
                id: 0,
                name: [0; clap_sys::string_sizes::CLAP_NAME_SIZE],
                flags: 0,
                channel_count: 0,
                port_type: std::ptr::null(),
                in_place_pair: 0,
            };
            // Only a stereo aux port can carry the stereo key unchanged.
            // Anything else stays unkeyed rather than being miswired.
            get(plugin, 1, true, &mut info) && info.channel_count == 2
        }
    }
}

#[derive(Copy, Clone)]
struct PluginNotePorts(RawExtension<PluginExtensionSide, clap_plugin_note_ports>);

// SAFETY: this identifier always returns the CLAP note port ABI.
unsafe impl Extension for PluginNotePorts {
    const IDENTIFIERS: &[&CStr] = &[CLAP_EXT_NOTE_PORTS];
    type ExtensionSide = PluginExtensionSide;

    unsafe fn from_raw(raw: RawExtension<Self::ExtensionSide>) -> Self {
        // SAFETY: clack calls from_raw only with the pointer that get_extension returned for
        // CLAP_EXT_NOTE_PORTS, and this cast only sets the type to clap_plugin_note_ports, the table for that identifier.
        Self(unsafe { raw.cast() })
    }
}

impl PluginNotePorts {
    fn supports_midi(self, plugin: *const clap_plugin) -> bool {
        // SAFETY: query the first input port while the matching plugin is live
        // on its main thread. The output is only read on a successful query.
        unsafe {
            let ports = self.0.as_ptr().as_ref();
            let Some(get) = ports.get else { return false };
            let mut info = std::mem::MaybeUninit::uninit();
            get(plugin, 0, true, info.as_mut_ptr())
                && info.assume_init().supported_dialects & CLAP_NOTE_DIALECT_MIDI != 0
        }
    }
}

#[derive(Clone, Copy)]
struct ClapMidiChannel {
    rpn_msb: u8,
    rpn_lsb: u8,
    bend_range: u8,
    bend: u16,
    timbre: u8,
    pressure: u8,
    bend_seen: bool,
    timbre_seen: bool,
    pressure_seen: bool,
    /// Nonzero polyphonic pressure per note key on this channel; CC121 must
    /// emit a targeted neutral pressure for each held key that used it.
    poly_pressure: [u8; 128],
}

impl Default for ClapMidiChannel {
    fn default() -> Self {
        Self {
            rpn_msb: 127,
            rpn_lsb: 127,
            bend_range: 2,
            bend: 8192,
            timbre: 64,
            pressure: 0,
            bend_seen: false,
            timbre_seen: false,
            pressure_seen: false,
            poly_pressure: [0; 128],
        }
    }
}

impl ClapMidiChannel {
    fn tuning(self) -> f64 {
        let delta = i32::from(self.bend) - 8192;
        let divisor = if delta >= 0 { 8191.0 } else { 8192.0 };
        f64::from(delta) / divisor * f64::from(self.bend_range)
    }

    fn reset_expression(&mut self) {
        let bend_range = self.bend_range;
        *self = Self {
            bend_range,
            ..Self::default()
        };
    }
}

fn deliver_midi(
    events: &mut EventBuffer,
    event: LiveMidiEvent,
    raw_midi: bool,
    states: &mut [ClapMidiChannel; 16],
) {
    let time = u32::from(event.offset);
    let channel = event.channel;
    let message = event.message();
    if raw_midi {
        let data = match message {
            LiveMidiMessage::NoteOn(note, velocity) => [0x90 | channel, note, velocity],
            LiveMidiMessage::NoteOff(note) => [0x80 | channel, note, 0],
            LiveMidiMessage::Sustain(value) => [0xb0 | channel, 64, value],
            LiveMidiMessage::PitchBend(_) => [0xe0 | channel, event.note, event.velocity],
            LiveMidiMessage::ControlChange(controller, value) => {
                [0xb0 | channel, controller, value]
            }
            LiveMidiMessage::PolyPressure(key, value) => [0xa0 | channel, key, value],
            LiveMidiMessage::ChannelPressure(value) => [0xd0 | channel, value, 0],
            LiveMidiMessage::Panic | LiveMidiMessage::ChannelPanic => {
                for target in 0..16 {
                    if message == LiveMidiMessage::Panic || target == channel {
                        for controller in [64, 123, 120] {
                            events.push(&MidiEvent::new(time, 0, [0xb0 | target, controller, 0]));
                        }
                    }
                }
                return;
            }
        };
        events.push(&MidiEvent::new(time, 0, data));
        return;
    }

    let target = Pckn::new(0u16, u16::from(channel), u16::from(event.note), 0u32);
    let mut channel_target = Pckn::match_all();
    channel_target.port_index = 0u16.into();
    channel_target.channel = u16::from(channel).into();
    let state = &mut states[usize::from(channel)];
    let member_channel = channel > 0;
    match message {
        LiveMidiMessage::NoteOn(_, velocity) => {
            state.poly_pressure[usize::from(event.note)] = 0;
            events.push(&NoteOnEvent::new(time, target, f64::from(velocity) / 127.0));
            if member_channel {
                if state.bend_seen {
                    events.push(&NoteExpressionEvent::new(
                        time,
                        target,
                        NoteExpressionType::Tuning,
                        state.tuning(),
                    ));
                }
                if state.timbre_seen {
                    events.push(&NoteExpressionEvent::new(
                        time,
                        target,
                        NoteExpressionType::Brightness,
                        f64::from(state.timbre) / 127.0,
                    ));
                }
                if state.pressure_seen {
                    events.push(&NoteExpressionEvent::new(
                        time,
                        target,
                        NoteExpressionType::Pressure,
                        f64::from(state.pressure) / 127.0,
                    ));
                }
            }
        }
        LiveMidiMessage::PolyPressure(key, value) => {
            state.poly_pressure[usize::from(key)] = value;
            events.push(&NoteExpressionEvent::new(
                time,
                target,
                NoteExpressionType::Pressure,
                f64::from(value) / 127.0,
            ));
        }
        LiveMidiMessage::PitchBend(value) if member_channel => {
            if state.bend_seen || value != 8192 {
                state.bend = value.min(16_383);
                state.bend_seen = true;
                events.push(&NoteExpressionEvent::new(
                    time,
                    channel_target,
                    NoteExpressionType::Tuning,
                    state.tuning(),
                ));
            }
        }
        LiveMidiMessage::PitchBend(_) => {}
        // Reset All Controllers also governs supported master-channel
        // polyphonic pressure, not only member channels 1..15.
        LiveMidiMessage::ControlChange(121, _) => {
            let had_bend = state.bend_seen;
            let had_timbre = state.timbre_seen;
            let had_pressure = state.pressure_seen;
            let poly_notes = state.poly_pressure;
            state.reset_expression();
            if had_bend {
                events.push(&NoteExpressionEvent::new(
                    time,
                    channel_target,
                    NoteExpressionType::Tuning,
                    0.0,
                ));
            }
            if had_timbre {
                events.push(&NoteExpressionEvent::new(
                    time,
                    channel_target,
                    NoteExpressionType::Brightness,
                    f64::from(state.timbre) / 127.0,
                ));
            }
            if had_pressure {
                events.push(&NoteExpressionEvent::new(
                    time,
                    channel_target,
                    NoteExpressionType::Pressure,
                    0.0,
                ));
            }
            for note in 0..128u8 {
                if poly_notes[usize::from(note)] == 0 {
                    continue;
                }
                let note_target = Pckn::new(0u16, u16::from(channel), u16::from(note), 0u32);
                events.push(&NoteExpressionEvent::new(
                    time,
                    note_target,
                    NoteExpressionType::Pressure,
                    0.0,
                ));
            }
        }
        LiveMidiMessage::ControlChange(controller, value) if member_channel => match controller {
            101 => state.rpn_msb = value,
            100 => state.rpn_lsb = value,
            6 if (state.rpn_msb, state.rpn_lsb) == (0, 0) => {
                state.bend_range = value.min(127);
                if state.bend_seen {
                    events.push(&NoteExpressionEvent::new(
                        time,
                        channel_target,
                        NoteExpressionType::Tuning,
                        state.tuning(),
                    ));
                }
            }
            74 if state.timbre_seen || value != 64 => {
                state.timbre = value;
                state.timbre_seen = true;
                events.push(&NoteExpressionEvent::new(
                    time,
                    channel_target,
                    NoteExpressionType::Brightness,
                    f64::from(value) / 127.0,
                ));
            }
            _ => {}
        },
        LiveMidiMessage::ControlChange(..) => {}
        LiveMidiMessage::ChannelPressure(value) if member_channel => {
            if state.pressure_seen || value != 0 {
                state.pressure = value;
                state.pressure_seen = true;
                events.push(&NoteExpressionEvent::new(
                    time,
                    channel_target,
                    NoteExpressionType::Pressure,
                    f64::from(value) / 127.0,
                ));
            }
        }
        LiveMidiMessage::ChannelPressure(_) => {}
        LiveMidiMessage::NoteOff(_) => {
            state.poly_pressure[usize::from(event.note)] = 0;
            events.push(&NoteOffEvent::new(time, target, 0.0));
        }
        LiveMidiMessage::Panic | LiveMidiMessage::ChannelPanic => {
            if message == LiveMidiMessage::Panic {
                for state in states.iter_mut() {
                    state.reset_expression();
                }
            } else {
                states[usize::from(channel)].reset_expression();
            }
            let mut target = Pckn::match_all();
            target.port_index = 0u16.into();
            if message == LiveMidiMessage::ChannelPanic {
                target.channel = u16::from(channel).into();
            }
            events.push(&NoteChokeEvent::new(time, target));
        }
        LiveMidiMessage::Sustain(_) => {}
    }
}

/// Host-side view of the CLAP params extension. Main-thread calls only; this
/// worker's single thread is both the plug-in's main and audio thread, and
/// never calls the two at once.
#[derive(Copy, Clone)]
struct PluginParamsExt(RawExtension<PluginExtensionSide, clap_plugin_params>);

// SAFETY: CLAP_EXT_PARAMS identifies the ABI-compatible clap_plugin_params table.
unsafe impl Extension for PluginParamsExt {
    const IDENTIFIERS: &[&CStr] = &[CLAP_EXT_PARAMS];
    type ExtensionSide = PluginExtensionSide;

    unsafe fn from_raw(raw: RawExtension<Self::ExtensionSide>) -> Self {
        // SAFETY: clack calls from_raw only with the pointer that get_extension returned for
        // CLAP_EXT_PARAMS, and this cast only sets the type to clap_plugin_params, the table for that identifier.
        Self(unsafe { raw.cast() })
    }
}

fn c_text(raw: &[std::ffi::c_char]) -> String {
    let bytes: Vec<u8> = raw
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

impl PluginParamsExt {
    fn table(&self) -> &clap_plugin_params {
        // SAFETY: the extension table belongs to the plug-in instance this
        // worker owns for its whole run; it is only read, never stored past it.
        unsafe { self.0.as_ptr().as_ref() }
    }

    /// Every parameter with its current value and text.
    fn list(self, plugin: *const clap_plugin) -> Vec<(PluginParamInfo, PluginParamValue)> {
        let table = self.table();
        let (Some(count), Some(get_info)) = (table.count, table.get_info) else {
            return Vec::new();
        };
        // SAFETY: `plugin` is the live instance on its main thread.
        let count = unsafe { count(plugin) }.min(65_536);
        let mut out = Vec::with_capacity(count as usize);
        for index in 0..count {
            let mut raw = std::mem::MaybeUninit::<clap_param_info>::zeroed();
            // SAFETY: the plug-in fills the info struct; it is read only when
            // the call reports success.
            if !unsafe { get_info(plugin, index, raw.as_mut_ptr()) } {
                continue;
            }
            // SAFETY: get_info returned true, so the struct is initialized.
            let raw = unsafe { raw.assume_init() };
            let mut flags = 0;
            for (clap, ours) in [
                (CLAP_PARAM_IS_AUTOMATABLE, param_flags::AUTOMATABLE),
                (CLAP_PARAM_IS_STEPPED, param_flags::STEPPED),
                (CLAP_PARAM_IS_HIDDEN, param_flags::HIDDEN),
                (CLAP_PARAM_IS_READONLY, param_flags::READ_ONLY),
                (CLAP_PARAM_IS_BYPASS, param_flags::BYPASS),
            ] {
                if raw.flags & clap != 0 {
                    flags |= ours;
                }
            }
            let stepped = flags & param_flags::STEPPED != 0;
            let span = raw.max_value - raw.min_value;
            let info = PluginParamInfo {
                id: raw.id,
                name: c_text(&raw.name),
                module: c_text(&raw.module),
                min: raw.min_value,
                max: raw.max_value,
                default: raw.default_value,
                flags,
                steps: if stepped && span.is_finite() && span > 0.0 {
                    span.round().min(f64::from(u32::MAX)) as u32
                } else {
                    0
                },
            };
            let plain = self.value(plugin, raw.id).unwrap_or(raw.default_value);
            let value = PluginParamValue {
                id: raw.id,
                value: info.to_normalized(plain),
                text: self.text(plugin, raw.id, plain),
            };
            out.push((info, value));
        }
        out
    }

    fn value(self, plugin: *const clap_plugin, id: u32) -> Option<f64> {
        let get = self.table().get_value?;
        let mut value = 0.0;
        // SAFETY: live instance, main thread, valid out pointer.
        (unsafe { get(plugin, id, &mut value) } && value.is_finite()).then_some(value)
    }

    fn text(self, plugin: *const clap_plugin, id: u32, plain: f64) -> String {
        let Some(to_text) = self.table().value_to_text else {
            return format!("{plain:.3}");
        };
        let mut buffer = [0 as std::ffi::c_char; 64];
        // SAFETY: the buffer and its capacity are valid for the call.
        if unsafe { to_text(plugin, id, plain, buffer.as_mut_ptr(), buffer.len() as u32) } {
            buffer[63] = 0;
            c_text(&buffer)
        } else {
            format!("{plain:.3}")
        }
    }
}

/// Values a block moved (set by Rusty or by the plug-in) or, on a refresh
/// request, every value that differs from the last report.
fn clap_param_report(
    ext: Option<PluginParamsExt>,
    plugin: *const clap_plugin,
    infos: &std::collections::HashMap<u32, PluginParamInfo>,
    touched: &[(u32, f64)],
    refresh: bool,
    reported: &mut crate::stream_params::Reported,
) -> Vec<PluginParamValue> {
    let Some(ext) = ext else {
        return Vec::new();
    };
    let mut ids: Vec<(u32, Option<f64>)> = touched.iter().map(|(id, v)| (*id, Some(*v))).collect();
    if refresh {
        ids.extend(infos.keys().map(|id| (*id, None)));
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (id, fallback) in ids {
        let Some(info) = infos.get(&id) else { continue };
        if !seen.insert(id) {
            continue;
        }
        let Some(plain) = ext.value(plugin, id).or(fallback) else {
            continue;
        };
        let value = info.to_normalized(plain);
        if !reported.changed(id, value) {
            continue;
        }
        reported.remember(id, value);
        out.push(PluginParamValue {
            id,
            value,
            text: ext.text(plugin, id, plain),
        });
    }
    out
}

/// Minimal host-side view of CLAP's optional latency extension.
#[derive(Copy, Clone)]
struct PluginLatencyExt(RawExtension<PluginExtensionSide, clap_plugin_latency>);

// SAFETY: CLAP_EXT_LATENCY is the CLAP latency extension identifier and the raw
// pointer is ABI-compatible with `clap_plugin_latency`.
unsafe impl Extension for PluginLatencyExt {
    const IDENTIFIERS: &[&CStr] = &[CLAP_EXT_LATENCY];
    type ExtensionSide = PluginExtensionSide;

    unsafe fn from_raw(raw: RawExtension<Self::ExtensionSide>) -> Self {
        // SAFETY: clack calls from_raw only with the pointer that get_extension returned for
        // CLAP_EXT_LATENCY, and this cast only sets the type to clap_plugin_latency, the table for that identifier.
        Self(unsafe { raw.cast() })
    }
}

impl PluginLatencyExt {
    fn get(self, plugin: *const clap_plugin) -> u32 {
        // SAFETY: extension and instance are alive for this worker iteration.
        let latency = unsafe { self.0.as_ptr().as_ref() };
        match latency.get {
            None => 0,
            // SAFETY: the function pointer comes from the matching extension.
            Some(get) => unsafe { get(plugin) },
        }
    }
}

/// Minimal host-side view of CLAP's optional tail extension. CLAP uses
/// `i32::MAX` (encoded as `u32`) for an infinite tail; the parent rejects an
/// unbounded bounce instead of silently truncating it.
#[derive(Copy, Clone)]
struct PluginTailExt(RawExtension<PluginExtensionSide, clap_plugin_tail>);

// SAFETY: CLAP_EXT_TAIL identifies the ABI-compatible clap_plugin_tail table.
unsafe impl Extension for PluginTailExt {
    const IDENTIFIERS: &[&CStr] = &[CLAP_EXT_TAIL];
    type ExtensionSide = PluginExtensionSide;

    unsafe fn from_raw(raw: RawExtension<Self::ExtensionSide>) -> Self {
        // SAFETY: clack calls from_raw only with the pointer that get_extension returned for
        // CLAP_EXT_TAIL, and this cast only sets the type to clap_plugin_tail, the table for that identifier.
        Self(unsafe { raw.cast() })
    }
}

impl PluginTailExt {
    fn get(self, plugin: *const clap_plugin) -> u32 {
        // SAFETY: extension and plugin belong to this live worker instance.
        let tail = unsafe { self.0.as_ptr().as_ref() };
        match tail.get {
            None => 0,
            // SAFETY: the function pointer comes from this extension table.
            Some(get) => unsafe { get(plugin) },
        }
    }
}

pub fn run(
    path: &Path,
    class_id: &str,
    rate: u32,
    state_path: Option<&Path>,
) -> Result<(), String> {
    run_mode(path, class_id, rate, false, state_path, None)
}

/// CLAP instruments use the same isolated child/128-frame audio return, plus a
/// fixed-size note-event trailer on each stdin block.
pub fn run_instrument(
    path: &Path,
    class_id: &str,
    rate: u32,
    state_path: Option<&Path>,
) -> Result<(), String> {
    run_mode(path, class_id, rate, true, state_path, None)
}

/// The dedicated shared-memory entry is selected only after the parent
/// prepares the three inherited descriptors.
pub fn run_shared(
    path: &Path,
    class_id: &str,
    rate: u32,
    instrument: bool,
    state_path: Option<&Path>,
) -> Result<(), String> {
    // SAFETY: this entry point is called for the explicit shared stream mode.
    // The parent duplicates the ring and event descriptors before exec.
    let shm = unsafe { daw_engine::live_shm::ChildShm::attach(rate) }
        .ok_or("Could not attach the live CLAP shared-memory exchange")?;
    run_mode(path, class_id, rate, instrument, state_path, Some(shm))
}

fn run_mode(
    path: &Path,
    class_id: &str,
    rate: u32,
    instrument: bool,
    state_path: Option<&Path>,
    shm: Option<daw_engine::live_shm::ChildShm>,
) -> Result<(), String> {
    if !(8_000..=192_000).contains(&rate) {
        return Err(format!("Unsupported live CLAP rate: {rate}"));
    }
    // SAFETY: user-provided third-party plugin code is loaded ONLY inside the
    // supervised child executable, not the real-time DAW process.
    let entry = unsafe { PluginEntry::load(path.as_os_str()) }
        .map_err(|e| format!("Load live CLAP {}: {e}", path.display()))?;
    let factory = entry
        .get_factory::<PluginFactory>()
        .ok_or("Plugin bundle has no CLAP factory")?;
    let descriptor = factory
        .plugin_descriptors()
        .find(|desc| {
            desc.id()
                .is_some_and(|id| id.to_bytes() == class_id.as_bytes())
        })
        .ok_or_else(|| format!("Unknown CLAP class: {class_id}"))?;
    if instrument
        && !descriptor
            .features()
            .any(|feature| feature.to_bytes() == b"instrument")
    {
        return Err(format!(
            "CLAP class {class_id} does not declare instrument support"
        ));
    }
    if !instrument
        && !descriptor
            .features()
            .any(|feature| feature.to_bytes() == b"audio-effect")
    {
        return Err(format!(
            "CLAP class {class_id} does not declare audio-effect support"
        ));
    }
    let id = descriptor.id().ok_or("Missing CLAP class ID")?;
    let info = host_info()?;
    let (waker, wake_reader) = crate::worker_link::wake_pipe()?;
    let host_state = HostState::new(waker.clone());
    let shared_state = Arc::clone(&host_state);
    let mut plugin = PluginInstance::<RustyHost>::new(
        move |_| HostShared(shared_state),
        |shared| HostMain(Arc::clone(&shared.0)),
        &entry,
        id,
        &info,
    )
    .map_err(|e| format!("Create live CLAP: {e}"))?;

    // Extensions and state load must happen on the main thread before audio
    // activation. Missing extensions only disable that feature; they never
    // turn a working plugin into an error.
    let (state_ext, latency_ext, tail_ext) = {
        let shared = plugin.plugin_shared_handle();
        (
            shared.get_extension::<PluginStateExt>(),
            shared.get_extension::<PluginLatencyExt>(),
            shared.get_extension::<PluginTailExt>(),
        )
    };
    if let Some(path) = state_path {
        let bytes = crate::read_native_state(path)?;
        let state_ext = state_ext.ok_or("CLAP plugin has no state extension to restore")?;
        state_ext
            .load(plugin.plugin_shared_handle().as_raw(), &bytes)
            .map_err(|e| format!("Restore live CLAP state: {e}"))?;
    }
    let shared = plugin.plugin_shared_handle();
    let params_ext = shared.get_extension::<PluginParamsExt>();
    let raw_midi = instrument
        && shared
            .get_extension::<PluginNotePorts>()
            .is_some_and(|ports| ports.supports_midi(shared.as_raw()));
    // The second input is negotiated once on the main thread. A plug-in with
    // no aux input still runs normally; its key input is simply unused.
    let sidechain_inputs = !instrument
        && shared
            .get_extension::<PluginAudioPortsExt>()
            .is_some_and(|ports| ports.has_second_input(shared.as_raw()));
    let config = PluginAudioConfiguration {
        sample_rate: f64::from(rate),
        min_frames_count: STREAM_BLOCK as u32,
        max_frames_count: STREAM_BLOCK as u32,
    };
    let (processor, timing) = activate(&mut plugin, config, latency_ext, tail_ext, &host_state)?;

    // Readiness carries the plugin's reported latency/tail so the parent can
    // count the bridge buffer honestly instead of assuming compensation.
    let param_list = params_ext
        .map(|ext| ext.list(plugin.plugin_shared_handle().as_raw()))
        .unwrap_or_default();
    let mut reported = crate::stream_params::Reported::default();
    for (_, value) in &param_list {
        reported.remember(value.id, value.value);
    }
    let infos: HashMap<u32, PluginParamInfo> = param_list
        .iter()
        .map(|(info, _)| (info.id, info.clone()))
        .collect();

    // The audio thread owns stdin/stdout and the processor from here on;
    // this (main) thread keeps the instance, its editor and timers.
    let (restart_tx, restart_rx) = mpsc::channel();
    let (activated_tx, activated_rx) = mpsc::channel();
    let flush_ext = plugin.plugin_shared_handle().get_extension();
    let mut restart = RestartAudio {
        tail_ext,
        params_ext: flush_ext,
        state: Arc::clone(&host_state),
        wake: waker.clone(),
        requests: restart_tx,
        answers: activated_rx,
        processor: None,
        timing,
    };
    let (audio_link, main_link) = crate::worker_link::link(waker);
    let done = Arc::clone(&main_link.done);
    let mut audio_infos = infos.clone();
    let audio = std::thread::Builder::new()
        .name("rusty-clap-audio".into())
        .spawn(move || {
            crate::clap_host::set_audio_thread(true);
            let mut link = audio_link;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                restart.processor = Some(
                    processor
                        .start_processing()
                        .map_err(|e| format!("Start live CLAP: {e}"))?,
                );
                // Publish readiness only after the processor accepted startup.
                {
                    let stdout = io::stdout();
                    let mut output = stdout.lock();
                    let ready = encode_worker_ready(timing);
                    output
                        .write_all(&ready)
                        .map_err(|e| format!("CLAP worker readiness: {e}"))?;
                    output
                        .flush()
                        .map_err(|e| format!("Flush CLAP worker readiness: {e}"))?;
                    crate::stream_params::write_list(&mut output, &param_list)?;
                }
                audio_loop(
                    &mut restart,
                    &mut link,
                    &mut audio_infos,
                    instrument,
                    raw_midi,
                    sidechain_inputs,
                    shm,
                )
            }))
            .unwrap_or_else(|_| Err("CLAP audio thread panicked".into()));
            done.store(true, std::sync::atomic::Ordering::Release);
            link.finish();
            (
                restart
                    .processor
                    .map(StartedPluginAudioProcessor::stop_processing),
                result,
            )
        })
        .map_err(|e| format!("Start CLAP audio thread: {e}"))?;
    let mut jobs = ClapJobs {
        state_ext,
        params_ext,
        infos,
        reported,
        config,
        latency_ext,
        tail_ext,
        state: Arc::clone(&host_state),
        restart_rx,
        activated_tx,
    };
    MainLoop::new(&plugin, host_state, main_link, wake_reader).run(&mut plugin, &mut jobs);
    let (processor, result) = audio
        .join()
        .map_err(|_| "CLAP audio thread panicked".to_string())?;
    if let Some(stopped) = processor {
        plugin.deactivate(stopped);
    }
    result
}

type Activated = Result<(StoppedPluginAudioProcessor<RustyHost>, PluginTiming), String>;

fn activate(
    plugin: &mut PluginInstance<RustyHost>,
    config: PluginAudioConfiguration,
    latency: Option<PluginLatencyExt>,
    tail: Option<PluginTailExt>,
    state: &Arc<HostState>,
) -> Activated {
    let processor = plugin
        .activate(
            |_, _| crate::clap_host::HostAudio(Arc::clone(state)),
            config,
        )
        .map_err(|e| format!("Activate live CLAP: {e}"))?;
    let raw = plugin.plugin_shared_handle().as_raw();
    let timing = PluginTiming {
        latency: latency.map_or(0, |ext| ext.get(raw)),
        tail: tail.map_or(0, |ext| ext.get(raw)),
    };
    Ok((processor, timing))
}

/// The worker audio thread suspends only between plug-in blocks. Lifecycle
/// calls stay on the owner thread, including when a plug-in has an open editor.
struct RestartAudio {
    state: Arc<HostState>,
    wake: crate::worker_link::Waker,
    requests: mpsc::Sender<StoppedPluginAudioProcessor<RustyHost>>,
    answers: mpsc::Receiver<Activated>,
    processor: Option<StartedPluginAudioProcessor<RustyHost>>,
    timing: PluginTiming,
    tail_ext: Option<PluginTailExt>,
    params_ext: Option<clack_extensions::params::PluginParams>,
}

impl RestartAudio {
    fn service(&mut self) -> Result<Option<PluginTiming>, String> {
        if !self.state.restart_requested.swap(false, Ordering::AcqRel) {
            return Ok(None);
        }
        let stopped = self
            .processor
            .take()
            .expect("active processor")
            .stop_processing();
        self.requests
            .send(stopped)
            .map_err(|_| "CLAP restart main thread exited")?;
        self.wake.wake();
        let (stopped, timing) = self
            .answers
            .recv_timeout(Duration::from_secs(5))
            .map_err(|e| format!("CLAP restart did not complete: {e}"))??;
        self.processor = Some(
            stopped
                .start_processing()
                .map_err(|e| format!("Resume live CLAP: {e}"))?,
        );
        Ok((std::mem::replace(&mut self.timing, timing) != timing).then_some(timing))
    }

    fn flush(&mut self, events: &mut EventBuffer) {
        if self.state.flush_requested.swap(false, Ordering::AcqRel)
            && let Some(ext) = self.params_ext
        {
            events.clear();
            ext.flush_active(
                &mut self.processor().plugin_handle(),
                &InputEvents::from_buffer(&EventBuffer::new()),
                &mut OutputEvents::from_buffer(events),
            );
        }
    }

    fn finish_timing(&mut self, timing: Option<PluginTiming>) -> Option<PluginTiming> {
        if self.state.tail_changed.swap(false, Ordering::AcqRel)
            && let Some(ext) = self.tail_ext
        {
            let tail = ext.get(self.processor().shared_plugin_handle().as_raw());
            if tail != self.timing.tail {
                self.timing.tail = tail;
                return Some(self.timing);
            }
        }
        timing
    }

    fn processor(&mut self) -> &mut StartedPluginAudioProcessor<RustyHost> {
        self.processor.as_mut().expect("active processor")
    }
}

/// Main-thread plug-in calls the audio thread asks for.
struct ClapJobs {
    state_ext: Option<PluginStateExt>,
    params_ext: Option<PluginParamsExt>,
    infos: HashMap<u32, PluginParamInfo>,
    reported: crate::stream_params::Reported,
    config: PluginAudioConfiguration,
    latency_ext: Option<PluginLatencyExt>,
    tail_ext: Option<PluginTailExt>,
    state: Arc<HostState>,
    restart_rx: mpsc::Receiver<StoppedPluginAudioProcessor<RustyHost>>,
    activated_tx: mpsc::Sender<Activated>,
}

impl MainJobs for ClapJobs {
    fn service_restart(&mut self, plugin: &mut PluginInstance<RustyHost>) {
        if let Ok(stopped) = self.restart_rx.try_recv() {
            plugin.deactivate(stopped);
            let result = activate(
                plugin,
                self.config,
                self.latency_ext,
                self.tail_ext,
                &self.state,
            );
            let _ = self.activated_tx.send(result);
        }
    }

    fn param_list(
        &mut self,
        plugin: &PluginInstance<RustyHost>,
    ) -> Vec<(PluginParamInfo, PluginParamValue)> {
        let list = self
            .params_ext
            .map(|ext| ext.list(plugin.plugin_shared_handle().as_raw()))
            .unwrap_or_default();
        self.infos = list
            .iter()
            .map(|(info, _)| (info.id, info.clone()))
            .collect();
        self.reported = Default::default();
        for (_, value) in &list {
            self.reported.remember(value.id, value.value);
        }
        list
    }

    fn save_state(&mut self, plugin: &mut PluginInstance<RustyHost>) -> Result<Vec<u8>, String> {
        let mut state = Vec::new();
        let Some(ext) = self.state_ext else {
            return Ok(state); // Nothing to save, which is not a failure.
        };
        ext.save(plugin.plugin_shared_handle().as_raw(), &mut state)?;
        if state.len() > daw_engine::live_plugin::MAX_PLUGIN_STATE_BYTES {
            return Err("CLAP state exceeds the native state limit".into());
        }
        Ok(state)
    }

    fn param_report(
        &mut self,
        plugin: &mut PluginInstance<RustyHost>,
        touched: &[(u32, f64)],
        refresh: bool,
    ) -> Vec<PluginParamValue> {
        clap_param_report(
            self.params_ext,
            plugin.plugin_shared_handle().as_raw(),
            &self.infos,
            touched,
            refresh,
            &mut self.reported,
        )
    }
}

/// Read exactly `bytes.len()` bytes, or `Ok(false)` on a clean end of input
/// before the first byte.
fn read_block(input: &mut impl Read, bytes: &mut [u8], what: &str) -> Result<bool, String> {
    let mut filled = 0_usize;
    while filled < bytes.len() {
        match input.read(&mut bytes[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => return Err(format!("Truncated live CLAP {what}")),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Read live CLAP {what}: {e}")),
        }
    }
    Ok(true)
}

fn append_param_list(
    list: Vec<(PluginParamInfo, PluginParamValue)>,
    infos: &mut HashMap<u32, PluginParamInfo>,
    reply: &mut Vec<u8>,
) -> Result<(), String> {
    let payload = daw_engine::plugin_params::encode_param_list(&list);
    if payload.len() > daw_engine::plugin_params::MAX_PARAM_LIST_BYTES {
        return Err("CLAP parameter rescan exceeds the parameter list limit".into());
    }
    *infos = list.into_iter().map(|(info, _)| (info.id, info)).collect();
    reply.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    reply.extend_from_slice(&payload);
    Ok(())
}

fn collect_clap_feedback(
    events: &EventBuffer,
    touched: &mut Vec<(u32, f64)>,
    gestures: &mut Vec<daw_engine::plugin_editor::Notice>,
) {
    use daw_engine::plugin_editor::{Notice, notice};
    for event in events.iter() {
        if let Some(change) = event.as_event::<ParamValueEvent>()
            && let Some(id) = change.param_id()
        {
            touched.push((id.get(), change.value()));
        }
        let gesture = event
            .as_event::<ParamGestureBeginEvent>()
            .and_then(|event| event.param_id())
            .or_else(|| {
                event
                    .as_event::<ParamGestureEndEvent>()
                    .and_then(|event| event.param_id())
            });
        if let Some(id) = gesture {
            // Touch-to-arm only needs the most recent parameter.
            gestures.clear();
            gestures.push(Notice {
                kind: notice::PARAM_TOUCHED,
                value: id.get(),
            });
        }
    }
}

/// The worker's audio thread: one reply per packet from Rusty.
fn audio_loop(
    restart: &mut RestartAudio,
    link: &mut AudioLink,
    infos: &mut HashMap<u32, PluginParamInfo>,
    instrument: bool,
    raw_midi: bool,
    sidechain_inputs: bool,
    mut shm: Option<daw_engine::live_shm::ChildShm>,
) -> Result<(), String> {
    // `with_capacity(total_channels, port_count)`.
    let mut in_ports = AudioPorts::with_capacity(
        if sidechain_inputs { 4 } else { 2 },
        if sidechain_inputs { 2 } else { 1 },
    );
    let mut out_ports = AudioPorts::with_capacity(2, 1);
    let mut input_buf = [[0.0_f32; STREAM_BLOCK]; CHANNELS];
    let mut sidechain_buf = [[0.0_f32; STREAM_BLOCK]; CHANNELS];
    let mut output_buf = [[0.0_f32; STREAM_BLOCK]; CHANNELS];
    let mut in_events = EventBuffer::with_capacity(if instrument {
        CLAP_INPUT_EVENT_CAPACITY
    } else {
        LIVE_PARAM_CAPACITY
    });
    let mut out_events = EventBuffer::new();
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut input = stdin.lock();
    let mut output = stdout.lock();
    let mut encoded = [0_u8; BYTES];
    let mut key_encoded = [0_u8; BYTES];
    let mut midi_bytes = [0_u8; LIVE_MIDI_PACKET_BYTES];
    let mut midi_events = [LiveMidiEvent::default(); LIVE_MIDI_CAPACITY];
    let mut midi_states = [ClapMidiChannel::default(); 16];
    let mut param_events = Vec::with_capacity(LIVE_PARAM_CAPACITY);
    let mut touched = Vec::new();
    let mut gestures = Vec::new();
    let mut reply = Vec::with_capacity(BYTES + 64);
    let mut idle = crate::idle_block::IdleBlocks::default();
    let mut last_transport: Option<TransportEvent> = None;
    macro_rules! effect_inputs {
        ($ports:expr) => {
            if sidechain_inputs {
                $ports.with_input_buffers([
                    AudioPortBuffer {
                        latency: 0,
                        channels: AudioPortBufferType::f32_input_only(
                            input_buf.iter_mut().map(InputChannel::variable),
                        ),
                    },
                    AudioPortBuffer {
                        latency: 0,
                        channels: AudioPortBufferType::f32_input_only(
                            sidechain_buf.iter_mut().map(InputChannel::variable),
                        ),
                    },
                ])
            } else {
                $ports.with_input_buffers([AudioPortBuffer {
                    latency: 0,
                    channels: AudioPortBufferType::f32_input_only(
                        input_buf.iter_mut().map(InputChannel::variable),
                    ),
                }])
            }
        };
    }

    // A parked plug-in asked for a block: silence in, no events, the transport
    // where it stopped, and the output thrown away. What the block moved is
    // collected as after any other. True while the plug-in still waits for its
    // block. See `idle_block`.
    macro_rules! idle_block {
        () => {{
            let asked = restart.state.process_requested.load(Ordering::Acquire);
            let runs = asked && idle.due();
            if runs {
                restart
                    .state
                    .process_requested
                    .store(false, Ordering::Release);
                restart
                    .state
                    .flush_requested
                    .store(false, Ordering::Release);
                for channel in input_buf.iter_mut().chain(&mut sidechain_buf) {
                    channel.fill(0.0);
                }
                in_events.clear();
                out_events.clear();
                let stopped = last_transport.map(|mut transport| {
                    transport
                        .flags
                        .remove(TransportFlags::IS_PLAYING | TransportFlags::IS_RECORDING);
                    transport
                });
                let processor = restart.processor();
                let ins = if instrument {
                    in_ports.with_input_buffers(std::iter::empty::<
                        AudioPortBuffer<
                            std::iter::Empty<InputChannel<'_, f32>>,
                            std::iter::Empty<InputChannel<'_, f64>>,
                        >,
                    >())
                } else {
                    effect_inputs!(&mut in_ports)
                };
                let mut outs = out_ports.with_output_buffers([AudioPortBuffer {
                    latency: 0,
                    channels: AudioPortBufferType::f32_output_only(
                        output_buf.iter_mut().map(|samples| samples.as_mut_slice()),
                    ),
                }]);
                processor
                    .process(
                        &ins,
                        &mut outs,
                        &InputEvents::from_buffer(&in_events),
                        &mut OutputEvents::from_buffer(&mut out_events),
                        None,
                        stopped.as_ref(),
                    )
                    .map_err(|e| format!("Live CLAP block without a stream: {e}"))?;
                collect_clap_feedback(&out_events, &mut touched, &mut gestures);
                // A quick turn can begin and end between two of these blocks,
                // and LSP's plug-ins then leave out the gesture. No automation
                // runs here, so one knob that moved alone was turned by hand.
                if gestures.is_empty()
                    && let Some(&(id, _)) = touched.first()
                    && touched.iter().all(|&(other, _)| other == id)
                    && infos.get(&id).is_some_and(PluginParamInfo::automatable)
                {
                    gestures.push(daw_engine::plugin_editor::Notice {
                        kind: daw_engine::plugin_editor::notice::PARAM_TOUCHED,
                        value: id,
                    });
                }
            }
            asked && !runs
        }};
    }

    crate::worker_link::raise_for_playback(shm.is_some());
    if let Some(mut shm) = shm.take() {
        loop {
            match shm.wait_ready_with_control(input.as_fd()) {
                daw_engine::live_shm::ChildWake::Closed => break,
                daw_engine::live_shm::ChildWake::Control => {
                    let mut opcode = [0_u8; 1];
                    if !read_block(&mut input, &mut opcode, "shared-memory control opcode")? {
                        break;
                    }
                    let opcode = opcode[0];
                    let command = if opcode & OPCODE_COMMAND != 0 {
                        Some(EditorCommand::read(&mut input)?)
                    } else {
                        None
                    };
                    touched.clear();
                    if opcode & 1 != 0 {
                        idle.save_asked();
                    }
                    let owed = idle_block!();
                    out_events.clear();
                    restart.flush(&mut out_events);
                    collect_clap_feedback(&out_events, &mut touched, &mut gestures);
                    let mut jobs = Vec::with_capacity(3);
                    if idle.save_now(owed) {
                        jobs.push(MainJob::SaveState);
                    }
                    if opcode & OPCODE_REFRESH != 0 || !touched.is_empty() {
                        jobs.push(MainJob::ParamReport {
                            touched: std::mem::take(&mut touched),
                            refresh: true,
                        });
                    }
                    if let Some(command) = command {
                        jobs.push(MainJob::Editor(command));
                    }
                    link.send(jobs);
                    let mut collected = link.collect();
                    collected.notices.append(&mut gestures);
                    let mut status = daw_engine::plugin_editor::STATUS_CONTROL;
                    let mut reply = Vec::new();
                    if let Some(list) = collected.param_list {
                        status |= daw_engine::plugin_params::STATUS_PARAM_LIST;
                        append_param_list(list, infos, &mut reply)?;
                    }
                    if let Some(state) = collected.state {
                        match state {
                            Ok(part) => {
                                status |= STATE_SAVED;
                                reply.extend_from_slice(&part);
                            }
                            Err(_) => status |= STATE_FAILED,
                        }
                    }
                    if let Some(report) = crate::stream_params::report_bytes(&collected.report) {
                        status |= crate::stream_params::STATUS;
                        reply.extend_from_slice(&report);
                    }
                    if !collected.notices.is_empty() {
                        status |= STATUS_NOTICES;
                        encode_notices(&collected.notices, &mut reply);
                    }
                    output
                        .write_all(&[status])
                        .map_err(|e| format!("Write shared CLAP control status: {e}"))?;
                    output
                        .write_all(&reply)
                        .map_err(|e| format!("Write shared CLAP control reply: {e}"))?;
                    output
                        .flush()
                        .map_err(|e| format!("Flush shared CLAP control reply: {e}"))?;
                }
                daw_engine::live_shm::ChildWake::Audio => {}
            }
            let Some(sequence) = shm.newest_ready() else {
                continue;
            };
            shm.resolve_skipped_before(sequence);
            let Some(mut job) = shm.begin(sequence) else {
                continue;
            };
            let timing = restart.service()?;
            restart.state.flush_requested.swap(false, Ordering::AcqRel);
            restart
                .state
                .process_requested
                .store(false, Ordering::Release);
            idle.played();
            let processor = restart.processor();
            let flags = job.input_flags();
            if flags & daw_engine::live_shm::FLAG_WANT_STATE != 0 {
                idle.save_asked();
            }
            let refresh = flags & daw_engine::live_shm::FLAG_WANT_REFRESH != 0;
            let transport = job
                .transport()
                .ok_or("Invalid shared-memory transport header")?;
            let mut transport_flags = TransportFlags::HAS_TEMPO
                | TransportFlags::HAS_BEATS_TIMELINE
                | TransportFlags::HAS_SECONDS_TIMELINE
                | TransportFlags::HAS_TIME_SIGNATURE;
            if transport.playing() {
                transport_flags |= TransportFlags::IS_PLAYING;
            }
            if transport.recording() {
                transport_flags |= TransportFlags::IS_RECORDING;
            }
            if transport.loop_active() {
                transport_flags |= TransportFlags::IS_LOOP_ACTIVE;
            }
            let transport_event = TransportEvent {
                header: EventHeader::default(),
                flags: transport_flags,
                song_pos_beats: transport.song_pos_beats.into(),
                song_pos_seconds: transport.song_pos_seconds.into(),
                tempo: transport.tempo,
                tempo_inc: 0.0,
                loop_start_beats: transport.loop_start_beats.into(),
                loop_end_beats: transport.loop_end_beats.into(),
                loop_start_seconds: transport.loop_start_seconds.into(),
                loop_end_seconds: transport.loop_end_seconds.into(),
                bar_start: transport.bar_start_beats.into(),
                bar_number: transport.bar_number,
                time_signature_numerator: u16::from(transport.time_signature_numerator),
                time_signature_denominator: u16::from(transport.time_signature_denominator),
            };
            last_transport = Some(transport_event);
            let frames = job.input_frames();
            let key = job.input_sidechain_frames();
            for (ch, channel) in sidechain_buf.iter_mut().enumerate() {
                for (i, sample) in channel.iter_mut().enumerate() {
                    let value = if ch == 0 { key[i].left } else { key[i].right };
                    *sample = if value.is_finite() { value } else { 0.0 };
                }
            }
            for (ch, channel) in input_buf.iter_mut().enumerate() {
                for (i, sample) in channel.iter_mut().enumerate() {
                    *sample = if (if ch == 0 {
                        frames[i].left
                    } else {
                        frames[i].right
                    })
                    .is_finite()
                    {
                        if ch == 0 {
                            frames[i].left
                        } else {
                            frames[i].right
                        }
                    } else {
                        0.0
                    };
                }
            }
            for channel in &mut output_buf {
                channel.fill(0.0);
            }
            in_events.clear();
            out_events.clear();
            touched.clear();
            if instrument {
                let count =
                    LiveMidiEvent::decode_packet_into(&job.midi_packet(), &mut midi_events)?;
                for event in &midi_events[..count] {
                    deliver_midi(&mut in_events, *event, raw_midi, &mut midi_states);
                }
            }
            let packet = job.param_packet();
            let count = usize::from(packet[0]).min(daw_engine::plugin_params::LIVE_PARAM_CAPACITY);
            param_events.clear();
            for index in 0..count {
                let at = 1 + index * daw_engine::plugin_params::LIVE_PARAM_EVENT_BYTES;
                let end = at + daw_engine::plugin_params::LIVE_PARAM_EVENT_BYTES;
                let event = daw_engine::plugin_params::LiveParamEvent::from_wire(
                    packet[at..end]
                        .try_into()
                        .map_err(|_| "Truncated shared-memory parameter packet")?,
                )
                .map_err(|e| format!("Invalid shared-memory parameter event: {e}"))?;
                param_events.push(event);
            }
            for event in &param_events {
                let Some(info) = infos.get(&event.id) else {
                    continue;
                };
                let Some(id) = clack_host::utils::ClapId::from_raw(event.id) else {
                    continue;
                };
                in_events.push(&ParamValueEvent::new(
                    u32::from(event.offset),
                    id,
                    Pckn::match_all(),
                    info.to_plain(event.value),
                ));
                touched.push((event.id, info.to_plain(event.value)));
            }
            if !param_events.is_empty() {
                in_events.sort();
            }
            if instrument {
                let ins = in_ports.with_input_buffers(std::iter::empty::<
                    AudioPortBuffer<
                        std::iter::Empty<InputChannel<'_, f32>>,
                        std::iter::Empty<InputChannel<'_, f64>>,
                    >,
                >());
                let mut outs = out_ports.with_output_buffers([AudioPortBuffer {
                    latency: 0,
                    channels: AudioPortBufferType::f32_output_only(
                        output_buf.iter_mut().map(|samples| samples.as_mut_slice()),
                    ),
                }]);
                processor
                    .process(
                        &ins,
                        &mut outs,
                        &InputEvents::from_buffer(&in_events),
                        &mut OutputEvents::from_buffer(&mut out_events),
                        None,
                        Some(&transport_event),
                    )
                    .map_err(|e| format!("Live CLAP instrument process: {e}"))?;
            } else {
                let ins = effect_inputs!(&mut in_ports);
                let mut outs = out_ports.with_output_buffers([AudioPortBuffer {
                    latency: 0,
                    channels: AudioPortBufferType::f32_output_only(
                        output_buf.iter_mut().map(|samples| samples.as_mut_slice()),
                    ),
                }]);
                processor
                    .process(
                        &ins,
                        &mut outs,
                        &InputEvents::from_buffer(&in_events),
                        &mut OutputEvents::from_buffer(&mut out_events),
                        None,
                        Some(&transport_event),
                    )
                    .map_err(|e| format!("Live CLAP process: {e}"))?;
            }
            let timing = restart.finish_timing(timing);
            let mut out_frames = [daw_engine::graph::StereoFrame::ZERO; STREAM_BLOCK];
            for (i, frame) in out_frames.iter_mut().enumerate() {
                frame.left = output_buf[0][i];
                frame.right = output_buf[1][i];
                if !frame.left.is_finite() {
                    frame.left = 0.0;
                }
                if !frame.right.is_finite() {
                    frame.right = 0.0;
                }
            }
            collect_clap_feedback(&out_events, &mut touched, &mut gestures);
            let mut jobs = Vec::with_capacity(2);
            if idle.save_now(false) {
                jobs.push(MainJob::SaveState);
            }
            if !touched.is_empty() || refresh {
                jobs.push(MainJob::ParamReport {
                    touched: std::mem::take(&mut touched),
                    refresh,
                });
            }
            link.send(jobs);
            let mut collected = link.collect();
            collected.notices.append(&mut gestures);
            let report = crate::stream_params::report_bytes(&collected.report);
            let mut output_flags = 0;
            if collected.param_list.is_some() {
                output_flags |= daw_engine::plugin_params::SHM_PARAM_LIST;
            }
            if report.is_some() {
                output_flags |= daw_engine::live_shm::FLAG_PARAMS_REPORT;
            }
            if collected.state.is_some() {
                output_flags |= daw_engine::live_shm::FLAG_STATE_REPLY;
            }
            if !collected.notices.is_empty() {
                output_flags |= daw_engine::live_shm::FLAG_EDITOR_NOTICES;
            }
            if timing.is_some() {
                output_flags |= PluginTiming::SHM_FLAG;
            }
            job.output(&out_frames);
            if !job.finish(output_flags) {
                break;
            }
            if let Some(timing) = timing {
                output
                    .write_all(&timing.encode())
                    .map_err(|e| format!("Write CLAP timing: {e}"))?;
            }
            if let Some(list) = collected.param_list {
                reply.clear();
                append_param_list(list, infos, &mut reply)?;
                output
                    .write_all(&reply)
                    .map_err(|e| format!("Write CLAP parameter list: {e}"))?;
            }
            if let Some(report) = report {
                output
                    .write_all(&report)
                    .map_err(|e| format!("Write live CLAP parameters: {e}"))?;
            }
            if let Some(state) = collected.state {
                let marker = if state.is_ok() {
                    daw_engine::live_shm::STATE_SAVED_MARKER
                } else {
                    daw_engine::live_shm::STATE_FAILED_MARKER
                };
                output
                    .write_all(&[marker])
                    .map_err(|e| format!("Write live CLAP state marker: {e}"))?;
                if let Ok(part) = state {
                    output
                        .write_all(&part)
                        .map_err(|e| format!("Write live CLAP state: {e}"))?;
                }
            }
            if !collected.notices.is_empty() {
                reply.clear();
                encode_notices(&collected.notices, &mut reply);
                output
                    .write_all(&reply)
                    .map_err(|e| format!("Write shared CLAP editor notices: {e}"))?;
            }
            output
                .flush()
                .map_err(|e| format!("Flush shared live CLAP reply: {e}"))?;
        }
        return Ok(());
    }

    loop {
        let mut opcode = [0_u8; 1];
        if !read_block(&mut input, &mut opcode, "opcode")? {
            break;
        }
        let opcode = opcode[0];
        let control = opcode & OPCODE_CONTROL != 0;
        let mut timing = None;
        touched.clear();
        let mut transport_event = None;
        if !control {
            timing = restart.service()?;
            let transport = daw_engine::live_plugin::PluginTransport::read_from(&mut input)?;
            let mut flags = TransportFlags::HAS_TEMPO
                | TransportFlags::HAS_BEATS_TIMELINE
                | TransportFlags::HAS_SECONDS_TIMELINE
                | TransportFlags::HAS_TIME_SIGNATURE;
            if transport.playing() {
                flags |= TransportFlags::IS_PLAYING;
            }
            if transport.recording() {
                flags |= TransportFlags::IS_RECORDING;
            }
            if transport.loop_active() {
                flags |= TransportFlags::IS_LOOP_ACTIVE;
            }
            transport_event = Some(TransportEvent {
                header: EventHeader::default(),
                flags,
                song_pos_beats: transport.song_pos_beats.into(),
                song_pos_seconds: transport.song_pos_seconds.into(),
                tempo: transport.tempo,
                tempo_inc: 0.0,
                loop_start_beats: transport.loop_start_beats.into(),
                loop_end_beats: transport.loop_end_beats.into(),
                loop_start_seconds: transport.loop_start_seconds.into(),
                loop_end_seconds: transport.loop_end_seconds.into(),
                bar_start: transport.bar_start_beats.into(),
                bar_number: transport.bar_number,
                time_signature_numerator: u16::from(transport.time_signature_numerator),
                time_signature_denominator: u16::from(transport.time_signature_denominator),
            });
            last_transport = transport_event;
            if !read_block(&mut input, &mut encoded, "audio")? {
                break;
            }
            let keyed = opcode & OPCODE_SIDECHAIN != 0;
            if keyed && !read_block(&mut input, &mut key_encoded, "sidechain")? {
                break;
            }
            for (ch, channel) in sidechain_buf.iter_mut().enumerate() {
                for (i, sample_out) in channel.iter_mut().enumerate() {
                    let offset = (i * CHANNELS + ch) * 4;
                    let sample = if keyed {
                        f32::from_le_bytes(
                            key_encoded[offset..offset + 4]
                                .try_into()
                                .expect("slice has four bytes"),
                        )
                    } else {
                        0.0
                    };
                    *sample_out = if sample.is_finite() { sample } else { 0.0 };
                }
            }
            for (ch, channel) in input_buf.iter_mut().enumerate() {
                for (i, sample_out) in channel.iter_mut().enumerate() {
                    let offset = (i * CHANNELS + ch) * 4;
                    let sample = f32::from_le_bytes(
                        encoded[offset..offset + 4]
                            .try_into()
                            .expect("slice has four bytes"),
                    );
                    *sample_out = if sample.is_finite() { sample } else { 0.0 };
                }
            }
            for channel in &mut output_buf {
                channel.fill(0.0);
            }
            out_events.clear();
            in_events.clear();
            if instrument {
                input
                    .read_exact(&mut midi_bytes)
                    .map_err(|e| format!("Read live instrument note packet: {e}"))?;
                let count = LiveMidiEvent::decode_packet_into(&midi_bytes, &mut midi_events)?;
                for event in &midi_events[..count] {
                    deliver_midi(&mut in_events, *event, raw_midi, &mut midi_states);
                }
            }
            crate::stream_params::read_events(opcode, &mut input, &mut param_events)?;
            for event in &param_events {
                let Some(info) = infos.get(&event.id) else {
                    continue;
                };
                let Some(id) = clack_host::utils::ClapId::from_raw(event.id) else {
                    continue;
                };
                let plain = info.to_plain(event.value);
                in_events.push(&ParamValueEvent::new(
                    u32::from(event.offset),
                    id,
                    Pckn::match_all(),
                    plain,
                ));
                touched.push((event.id, plain));
            }
            if !param_events.is_empty() {
                // CLAP wants one list in time order; MIDI and parameter events
                // arrive as two sorted runs.
                in_events.sort();
            }
        }
        let command = if opcode & OPCODE_COMMAND != 0 {
            Some(EditorCommand::read(&mut input)?)
        } else {
            None
        };

        if !control {
            restart.state.flush_requested.swap(false, Ordering::AcqRel);
            restart
                .state
                .process_requested
                .store(false, Ordering::Release);
            idle.played();
            let processor = restart.processor();
            if instrument {
                let ins = in_ports.with_input_buffers(std::iter::empty::<
                    AudioPortBuffer<
                        std::iter::Empty<InputChannel<'_, f32>>,
                        std::iter::Empty<InputChannel<'_, f64>>,
                    >,
                >());
                let mut outs = out_ports.with_output_buffers([AudioPortBuffer {
                    latency: 0,
                    channels: AudioPortBufferType::f32_output_only(
                        output_buf.iter_mut().map(|samples| samples.as_mut_slice()),
                    ),
                }]);
                processor
                    .process(
                        &ins,
                        &mut outs,
                        &InputEvents::from_buffer(&in_events),
                        &mut OutputEvents::from_buffer(&mut out_events),
                        None,
                        transport_event.as_ref(),
                    )
                    .map_err(|e| format!("Live CLAP instrument process: {e}"))?;
            } else {
                let ins = effect_inputs!(&mut in_ports);
                let mut outs = out_ports.with_output_buffers([AudioPortBuffer {
                    latency: 0,
                    channels: AudioPortBufferType::f32_output_only(
                        output_buf.iter_mut().map(|samples| samples.as_mut_slice()),
                    ),
                }]);
                processor
                    .process(
                        &ins,
                        &mut outs,
                        &InputEvents::from_buffer(&in_events),
                        &mut OutputEvents::from_buffer(&mut out_events),
                        None,
                        transport_event.as_ref(),
                    )
                    .map_err(|e| format!("Live CLAP process: {e}"))?;
            }
            for (ch, channel) in output_buf.iter().enumerate() {
                for (i, sample) in channel.iter().enumerate() {
                    let safe = if sample.is_finite() {
                        sample.clamp(-4.0, 4.0)
                    } else {
                        0.0
                    };
                    let offset = (i * CHANNELS + ch) * 4;
                    encoded[offset..offset + 4].copy_from_slice(&safe.to_le_bytes());
                }
            }
            collect_clap_feedback(&out_events, &mut touched, &mut gestures);
        }

        if opcode & 1 != 0 {
            idle.save_asked();
        }
        let mut owed = false;
        if control {
            owed = idle_block!();
            out_events.clear();
            restart.flush(&mut out_events);
            collect_clap_feedback(&out_events, &mut touched, &mut gestures);
        } else {
            timing = restart.finish_timing(timing);
        }

        // Main-thread work: answers that the plug-in's own thread rules
        // keep off this thread. An editor command never makes audio wait.
        let refresh = opcode & OPCODE_REFRESH != 0;
        let mut jobs = Vec::with_capacity(3);
        if idle.save_now(owed) {
            jobs.push(MainJob::SaveState);
        }
        if !touched.is_empty() || refresh {
            jobs.push(MainJob::ParamReport {
                touched: touched.clone(),
                refresh,
            });
        }

        if let Some(command) = command {
            jobs.push(MainJob::Editor(command));
        }
        link.send(jobs);
        let mut collected = link.collect();
        collected.notices.append(&mut gestures);

        let mut status = if control { STATUS_CONTROL } else { 0 };
        reply.clear();
        reply.push(0);
        if !control {
            reply.extend_from_slice(&encoded);
        }
        if let Some(timing) = timing {
            status |= PluginTiming::STATUS;
            reply.extend_from_slice(&timing.encode());
        }
        if let Some(list) = collected.param_list {
            status |= daw_engine::plugin_params::STATUS_PARAM_LIST;
            append_param_list(list, infos, &mut reply)?;
        }
        match collected.state {
            Some(Ok(part)) => {
                status |= STATE_SAVED;
                reply.extend_from_slice(&part);
            }
            Some(Err(_)) => status |= STATE_FAILED,
            None => {}
        }
        if let Some(report) = crate::stream_params::report_bytes(&collected.report) {
            status |= crate::stream_params::STATUS;
            reply.extend_from_slice(&report);
        }
        if !collected.notices.is_empty() {
            status |= STATUS_NOTICES;
            encode_notices(&collected.notices, &mut reply);
        }
        reply[0] = status;
        output
            .write_all(&reply)
            .map_err(|e| format!("Write live CLAP reply: {e}"))?;
        // StdoutLock is buffered when connected to a pipe. Without flushing
        // each fixed block the parent waits for 128 samples while this child
        // waits for more input: an IPC deadlock, not an audio DSP failure.
        output
            .flush()
            .map_err(|e| format!("Flush live CLAP block: {e}"))?;
    }
    Ok(())
}

/// Read an optional command-line state file path.
pub fn parse_state_path(raw: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    raw.filter(|path| !path.is_empty()).map(PathBuf::from)
}

/// Load a live CLAP instance and capture (or accept) its opaque native state.
/// The plugin still runs only inside this supervised child process.
pub fn save_state(
    path: &Path,
    class_id: &str,
    rate: u32,
    state_in: Option<&Path>,
    state_out: &Path,
) -> Result<(), String> {
    if !(8_000..=192_000).contains(&rate) {
        return Err(format!("Unsupported live CLAP rate: {rate}"));
    }
    // SAFETY: user-provided third-party plugin code is loaded ONLY inside the
    // supervised child executable, not the real-time DAW process.
    let entry = unsafe { PluginEntry::load(path.as_os_str()) }
        .map_err(|e| format!("Load live CLAP {}: {e}", path.display()))?;
    let factory = entry
        .get_factory::<PluginFactory>()
        .ok_or("Plugin bundle has no CLAP factory")?;
    let descriptor = factory
        .plugin_descriptors()
        .find(|desc| {
            desc.id()
                .is_some_and(|id| id.to_bytes() == class_id.as_bytes())
        })
        .ok_or_else(|| format!("Unknown CLAP class: {class_id}"))?;
    if !descriptor
        .features()
        .any(|feature| feature.to_bytes() == b"audio-effect")
    {
        return Err(format!(
            "CLAP class {class_id} does not declare audio-effect support"
        ));
    }
    let id = descriptor.id().ok_or("Missing CLAP class ID")?;
    let info = HostInfo::new(
        "Slate Studio",
        "Rustie",
        "https://github.com/TheGoldiestGoldy/Rustie",
        "0.1",
    )
    .map_err(|e| e.to_string())?;
    let mut plugin = PluginInstance::<()>::new(|_| (), |_| (), &entry, id, &info)
        .map_err(|e| format!("Create live CLAP: {e}"))?;
    let shared = plugin.plugin_shared_handle();
    let state_ext = shared.get_extension::<PluginStateExt>();
    if let Some(state) = state_in {
        let bytes = crate::read_native_state(state)?;
        state_ext
            .as_ref()
            .ok_or("CLAP plugin has no state extension to restore")?
            .load(shared.as_raw(), &bytes)
            .map_err(|e| format!("Restore live CLAP state: {e}"))?;
    }
    let processor = plugin
        .activate(
            |_, _| (),
            PluginAudioConfiguration {
                sample_rate: f64::from(rate),
                min_frames_count: STREAM_BLOCK as u32,
                max_frames_count: STREAM_BLOCK as u32,
            },
        )
        .map_err(|e| format!("Activate live CLAP: {e}"))?;

    let mut state = Vec::new();
    state_ext
        .as_ref()
        .ok_or("CLAP plugin has no state extension to save")?
        .save(processor.shared_plugin_handle().as_raw(), &mut state)
        .map_err(|e| format!("Save live CLAP state: {e}"))?;
    plugin.deactivate(processor);
    fs::write(state_out, &state).map_err(|e| format!("Write CLAP state file: {e}"))?;
    println!(
        "Saved {} bytes of native CLAP state to {}",
        state.len(),
        state_out.display()
    );
    Ok(())
}

/// Capture the opaque native state of a live CLAP MIDI instrument.
pub fn save_state_instrument(
    path: &Path,
    class_id: &str,
    rate: u32,
    state_in: Option<&Path>,
    state_out: &Path,
) -> Result<(), String> {
    if !(8_000..=192_000).contains(&rate) {
        return Err(format!("Unsupported live CLAP instrument rate: {rate}"));
    }
    // SAFETY: user-provided third-party plugin code is loaded ONLY inside the
    // supervised child executable, not the real-time DAW process.
    let entry = unsafe { PluginEntry::load(path.as_os_str()) }
        .map_err(|e| format!("Load live CLAP {}: {e}", path.display()))?;
    let factory = entry
        .get_factory::<PluginFactory>()
        .ok_or("Plugin bundle has no CLAP factory")?;
    let descriptor = factory
        .plugin_descriptors()
        .find(|desc| {
            desc.id()
                .is_some_and(|id| id.to_bytes() == class_id.as_bytes())
        })
        .ok_or_else(|| format!("Unknown CLAP class: {class_id}"))?;
    if !descriptor
        .features()
        .any(|feature| feature.to_bytes() == b"instrument")
    {
        return Err(format!(
            "CLAP class {class_id} does not declare instrument support"
        ));
    }
    let id = descriptor.id().ok_or("Missing CLAP class ID")?;
    let info = HostInfo::new(
        "Slate Studio",
        "Rustie",
        "https://github.com/TheGoldiestGoldy/Rustie",
        "0.1",
    )
    .map_err(|e| e.to_string())?;
    let mut plugin = PluginInstance::<()>::new(|_| (), |_| (), &entry, id, &info)
        .map_err(|e| format!("Create live CLAP: {e}"))?;
    let shared = plugin.plugin_shared_handle();
    let state_ext = shared.get_extension::<PluginStateExt>();
    if let Some(state) = state_in {
        let bytes = crate::read_native_state(state)?;
        state_ext
            .as_ref()
            .ok_or("CLAP plugin has no state extension to restore")?
            .load(shared.as_raw(), &bytes)
            .map_err(|e| format!("Restore live CLAP state: {e}"))?;
    }
    let processor = plugin
        .activate(
            |_, _| (),
            PluginAudioConfiguration {
                sample_rate: f64::from(rate),
                min_frames_count: STREAM_BLOCK as u32,
                max_frames_count: STREAM_BLOCK as u32,
            },
        )
        .map_err(|e| format!("Activate live CLAP: {e}"))?;

    let mut state = Vec::new();
    state_ext
        .as_ref()
        .ok_or("CLAP plugin has no state extension to save")?
        .save(processor.shared_plugin_handle().as_raw(), &mut state)
        .map_err(|e| format!("Save live CLAP state: {e}"))?;
    plugin.deactivate(processor);
    fs::write(state_out, &state).map_err(|e| format!("Write CLAP state file: {e}"))?;
    println!(
        "Saved {} bytes of native CLAP instrument state to {}",
        state.len(),
        state_out.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stream_block_is_stereo_float_and_power_of_two() {
        assert_eq!(STREAM_BLOCK, 128);
        assert_eq!(BYTES, 1024);
        assert!(STREAM_BLOCK.is_power_of_two());
        let ready = encode_worker_ready(PluginTiming {
            latency: 5,
            tail: 6,
        });
        assert_eq!(
            daw_engine::live_plugin::decode_worker_ready(&ready),
            Ok(PluginTiming {
                latency: 5,
                tail: 6
            })
        );
        assert_eq!(
            CLAP_INPUT_EVENT_CAPACITY,
            LIVE_MIDI_CAPACITY * 48 + LIVE_PARAM_CAPACITY
        );
        assert_eq!(STATE_SAVED & STATE_FAILED, 0);
    }
}

#[cfg(test)]
mod midi_tests {
    use super::*;

    #[test]
    fn state_writer_refuses_to_grow_past_the_project_limit() {
        let limit = daw_engine::live_plugin::MAX_PLUGIN_STATE_BYTES;
        let mut bytes = vec![0; limit - 1];
        let mut writer = StateWriter {
            bytes: &mut bytes,
            overflowed: false,
        };
        writer.write_all(b"a").unwrap();
        assert!(writer.write_all(b"b").is_err());
        assert!(writer.overflowed);
        assert_eq!(bytes.len(), limit);
    }

    #[test]
    fn clap_poly_pressure_addresses_only_the_target_key_and_channel() {
        use clack_host::events::event_types::{NoteExpressionEvent, NoteExpressionType};
        let mut buffer = EventBuffer::new();
        let mut states = [ClapMidiChannel::default(); 16];
        deliver_midi(
            &mut buffer,
            LiveMidiEvent {
                offset: 31,
                channel: 3,
                kind: 8,
                note: 60,
                velocity: 93,
            },
            false,
            &mut states,
        );
        assert_eq!(buffer.iter().count(), 1);
        let event = buffer.iter().next().unwrap();
        let expression = event.as_event::<NoteExpressionEvent>().unwrap();
        assert_eq!(event.header().time(), 31);
        assert_eq!(expression.as_raw().channel, 3);
        assert_eq!(expression.as_raw().key, 60);
        assert_eq!(
            expression.expression_type(),
            Some(NoteExpressionType::Pressure)
        );
        assert_eq!(expression.value(), 93.0 / 127.0);
    }

    #[test]
    fn cc121_neutralizes_master_channel_poly_pressure_without_touching_members() {
        use clack_host::events::event_types::{NoteExpressionEvent, NoteExpressionType};
        let mut buffer = EventBuffer::new();
        let mut states = [ClapMidiChannel::default(); 16];
        for event in [
            live_event(0, 0, 1, 60, 100),
            live_event(0, 0, 8, 60, 90),
            live_event(0, 1, 1, 60, 100),
            live_event(0, 1, 8, 60, 70),
        ] {
            deliver_midi(&mut buffer, event, false, &mut states);
        }
        buffer.clear();
        deliver_midi(
            &mut buffer,
            live_event(10, 0, 6, 121, 0),
            false,
            &mut states,
        );
        let events: Vec<_> = buffer.iter().collect();
        assert_eq!(
            events.len(),
            1,
            "master CC121 must emit one neutral key pressure"
        );
        let expression = events[0].as_event::<NoteExpressionEvent>().unwrap();
        assert_eq!(expression.as_raw().channel, 0);
        assert_eq!(expression.as_raw().key, 60);
        assert_eq!(
            expression.expression_type(),
            Some(NoteExpressionType::Pressure)
        );
        assert!(expression.value().abs() < 1e-9);
        buffer.clear();
        deliver_midi(
            &mut buffer,
            live_event(20, 1, 8, 60, 70),
            false,
            &mut states,
        );
        let expression = buffer
            .iter()
            .next()
            .unwrap()
            .as_event::<NoteExpressionEvent>()
            .unwrap();
        assert_eq!(expression.as_raw().channel, 1);
        assert!((expression.value() - 70.0 / 127.0).abs() < 1e-9);
    }

    #[test]
    fn cc121_neutralizes_poly_pressure_on_the_target_channel_only() {
        use clack_host::events::event_types::{NoteExpressionEvent, NoteExpressionType};
        let mut buffer = EventBuffer::new();
        let mut states = [ClapMidiChannel::default(); 16];
        for event in [
            live_event(0, 1, 1, 60, 100),
            live_event(0, 1, 8, 60, 90),
            live_event(0, 2, 1, 60, 100),
            live_event(0, 2, 8, 60, 70),
        ] {
            deliver_midi(&mut buffer, event, false, &mut states);
        }
        buffer.clear();
        deliver_midi(
            &mut buffer,
            live_event(10, 1, 6, 121, 0),
            false,
            &mut states,
        );
        let events: Vec<_> = buffer.iter().collect();
        assert_eq!(events.len(), 1, "CC121 must neutralize channel 1 pressure");
        let expression = events[0].as_event::<NoteExpressionEvent>().unwrap();
        assert_eq!(expression.as_raw().channel, 1);
        assert_eq!(expression.as_raw().key, 60);
        assert_eq!(
            expression.expression_type(),
            Some(NoteExpressionType::Pressure)
        );
        assert!(expression.value().abs() < 1e-9);
        buffer.clear();
        deliver_midi(
            &mut buffer,
            live_event(20, 2, 8, 60, 70),
            false,
            &mut states,
        );
        let expression = buffer
            .iter()
            .next()
            .unwrap()
            .as_event::<NoteExpressionEvent>()
            .unwrap();
        assert_eq!(expression.as_raw().channel, 2);
        assert!((expression.value() - 70.0 / 127.0).abs() < 1e-9);
    }

    #[test]
    fn sends_clap_midi_expression_with_channel_and_frame_offset() {
        let mut buffer = EventBuffer::new();
        let mut states = [ClapMidiChannel::default(); 16];
        for (kind, note, velocity) in [(0, 71, 0), (3, 64, 127), (4, 1, 65), (5, 0, 0)] {
            deliver_midi(
                &mut buffer,
                LiveMidiEvent {
                    offset: 17,
                    channel: 5,
                    kind,
                    note,
                    velocity,
                },
                true,
                &mut states,
            );
        }
        let messages = buffer
            .iter()
            .map(|event| {
                let midi = event.as_event::<MidiEvent>().unwrap();
                (event.header().time(), midi.data())
            })
            .collect::<Vec<_>>();
        assert_eq!(
            messages,
            [
                (17, [0x85, 71, 0]),
                (17, [0xb5, 64, 127]),
                (17, [0xe5, 1, 65]),
                (17, [0xb5, 64, 0]),
                (17, [0xb5, 123, 0]),
                (17, [0xb5, 120, 0]),
            ]
        );
    }

    fn live_event(offset: u8, channel: u8, kind: u8, note: u8, velocity: u8) -> LiveMidiEvent {
        LiveMidiEvent {
            offset,
            channel,
            kind,
            note,
            velocity,
        }
    }

    #[test]
    fn member_channel_expression_is_targeted_and_channel_isolated() {
        use clack_host::events::event_types::{
            NoteExpressionEvent, NoteExpressionType, NoteOnEvent,
        };
        let mut buffer = EventBuffer::new();
        let mut states = [ClapMidiChannel::default(); 16];
        // Channel 1 sets RPN bend range 12 before the bend is seen: no output yet.
        for (controller, value) in [(101, 0), (100, 0), (6, 12), (101, 127), (100, 127)] {
            deliver_midi(
                &mut buffer,
                live_event(0, 1, 6, controller, value),
                false,
                &mut states,
            );
        }
        assert_eq!(buffer.iter().count(), 0);
        // Channel 1: half-up bend with range 12 = +6 semitones, CC74 = 100, pressure = 65.
        deliver_midi(&mut buffer, live_event(5, 1, 4, 0, 96), false, &mut states);
        deliver_midi(
            &mut buffer,
            live_event(6, 1, 6, 74, 100),
            false,
            &mut states,
        );
        deliver_midi(&mut buffer, live_event(7, 1, 7, 0, 65), false, &mut states);
        // Channel 2: default range 2, bend 4096 = -1 semitone, CC74 = 30, pressure = 20.
        deliver_midi(&mut buffer, live_event(8, 2, 4, 0, 32), false, &mut states);
        deliver_midi(&mut buffer, live_event(9, 2, 6, 74, 30), false, &mut states);
        deliver_midi(&mut buffer, live_event(10, 2, 7, 0, 20), false, &mut states);
        // Master channel 0 channel-wide expression remains legacy/no-op.
        deliver_midi(&mut buffer, live_event(11, 0, 4, 0, 96), false, &mut states);
        deliver_midi(
            &mut buffer,
            live_event(12, 0, 6, 74, 100),
            false,
            &mut states,
        );
        deliver_midi(&mut buffer, live_event(13, 0, 7, 0, 65), false, &mut states);

        let live: Vec<_> = buffer.iter().collect();
        assert_eq!(live.len(), 6);
        let expected_live = [
            (5, 1, NoteExpressionType::Tuning, 6.0),
            (6, 1, NoteExpressionType::Brightness, 100.0 / 127.0),
            (7, 1, NoteExpressionType::Pressure, 65.0 / 127.0),
            (8, 2, NoteExpressionType::Tuning, -1.0),
            (9, 2, NoteExpressionType::Brightness, 30.0 / 127.0),
            (10, 2, NoteExpressionType::Pressure, 20.0 / 127.0),
        ];
        for (event, (time, channel, kind, value)) in live.iter().zip(expected_live) {
            let expression = event.as_event::<NoteExpressionEvent>().unwrap();
            assert_eq!(event.header().time(), time);
            assert_eq!(expression.as_raw().channel, channel);
            assert_eq!(expression.as_raw().key, -1);
            assert_eq!(expression.as_raw().note_id, -1);
            assert_eq!(expression.as_raw().port_index, 0);
            assert_eq!(expression.expression_type(), Some(kind));
            assert!((expression.value() - value).abs() < 0.002);
        }

        buffer.clear();
        deliver_midi(
            &mut buffer,
            live_event(20, 1, 1, 60, 100),
            false,
            &mut states,
        );
        deliver_midi(
            &mut buffer,
            live_event(21, 2, 1, 60, 90),
            false,
            &mut states,
        );
        let notes: Vec<_> = buffer.iter().collect();
        assert_eq!(notes.len(), 8);
        for (base, (time, channel, tuning, timbre, pressure, velocity)) in [
            (0, (20, 1, 6.0, 100.0 / 127.0, 65.0 / 127.0, 100.0)),
            (4, (21, 2, -1.0, 30.0 / 127.0, 20.0 / 127.0, 90.0)),
        ] {
            let on = notes[base].as_event::<NoteOnEvent>().unwrap();
            assert_eq!(notes[base].header().time(), time);
            assert_eq!(on.as_raw().channel, channel);
            assert_eq!(on.as_raw().key, 60);
            assert_eq!(on.as_raw().note_id, 0);
            assert!((on.velocity() - velocity / 127.0).abs() < 1e-12);
            let expected = [
                (NoteExpressionType::Tuning, tuning),
                (NoteExpressionType::Brightness, timbre),
                (NoteExpressionType::Pressure, pressure),
            ];
            for (offset, (kind, value)) in expected.into_iter().enumerate() {
                let event = &notes[base + 1 + offset];
                assert_eq!(event.header().time(), time);
                let expression = event.as_event::<NoteExpressionEvent>().unwrap();
                assert_eq!(expression.as_raw().channel, channel);
                assert_eq!(expression.as_raw().key, 60);
                assert_eq!(expression.as_raw().note_id, 0);
                assert_eq!(expression.expression_type(), Some(kind));
                assert!((expression.value() - value).abs() < 0.002);
            }
        }

        buffer.clear();
        deliver_midi(
            &mut buffer,
            live_event(30, 0, 8, 60, 70),
            false,
            &mut states,
        );
        let poly = buffer.iter().next().unwrap();
        let expression = poly.as_event::<NoteExpressionEvent>().unwrap();
        assert_eq!(
            expression.expression_type(),
            Some(NoteExpressionType::Pressure)
        );
        assert_eq!(expression.as_raw().channel, 0);
        assert!((expression.value() - 70.0 / 127.0).abs() < 1e-12);
    }

    #[test]
    fn neutral_member_controllers_do_not_mark_state_seen() {
        use clack_host::events::event_types::NoteOnEvent;
        let mut buffer = EventBuffer::new();
        let mut states = [ClapMidiChannel::default(); 16];
        for (time, kind, data1, data2) in [
            (0, 4, 0, 64),
            (1, 6, 74, 64),
            (2, 7, 0, 0),
            (3, 6, 1, 0),
            (4, 6, 121, 0),
        ] {
            deliver_midi(
                &mut buffer,
                live_event(time, 1, kind, data1, data2),
                false,
                &mut states,
            );
        }
        assert_eq!(buffer.iter().count(), 0);
        deliver_midi(
            &mut buffer,
            live_event(5, 1, 1, 60, 100),
            false,
            &mut states,
        );
        assert_eq!(buffer.iter().count(), 1);
        assert!(
            buffer
                .iter()
                .next()
                .unwrap()
                .as_event::<NoteOnEvent>()
                .is_some()
        );
    }

    #[test]
    fn panic_channel_panic_and_cc121_preserve_configured_member_bend_range() {
        use clack_host::events::event_types::{NoteExpressionEvent, NoteExpressionType};
        let mut buffer = EventBuffer::new();
        let mut states = [ClapMidiChannel::default(); 16];
        for (controller, value) in [(101, 0), (100, 0), (6, 12), (101, 127), (100, 127)] {
            deliver_midi(
                &mut buffer,
                live_event(0, 1, 6, controller, value),
                false,
                &mut states,
            );
        }
        let bend = |buffer: &mut EventBuffer, states: &mut [ClapMidiChannel; 16], time: u8| {
            deliver_midi(buffer, live_event(time, 1, 4, 0, 96), false, states);
            let expression = buffer
                .iter()
                .next()
                .unwrap()
                .as_event::<NoteExpressionEvent>()
                .unwrap();
            assert_eq!(
                expression.expression_type(),
                Some(NoteExpressionType::Tuning)
            );
            assert!((expression.value() - 6.0).abs() < 0.002);
            buffer.clear();
        };
        for (time, channel, panic) in [(10, 0, 2), (20, 1, 5)] {
            deliver_midi(
                &mut buffer,
                live_event(time, channel, panic, 0, 0),
                false,
                &mut states,
            );
            buffer.clear();
            bend(&mut buffer, &mut states, time + 5);
        }
        deliver_midi(
            &mut buffer,
            live_event(30, 1, 6, 121, 0),
            false,
            &mut states,
        );
        let reset: Vec<_> = buffer.iter().collect();
        assert_eq!(reset.len(), 1, "CC121 emits one neutral tuning update");
        let expression = reset[0].as_event::<NoteExpressionEvent>().unwrap();
        assert_eq!(
            expression.expression_type(),
            Some(NoteExpressionType::Tuning)
        );
        assert!(
            expression.value().abs() < 1e-6,
            "CC121 reset must be neutral"
        );
        buffer.clear();
        bend(&mut buffer, &mut states, 40);
    }

    #[test]
    fn panic_channel_panic_and_reset_all_controllers_clear_only_targeted_state() {
        use clack_host::events::event_types::{NoteChokeEvent, NoteExpressionEvent, NoteOnEvent};
        let mut buffer = EventBuffer::new();
        let mut states = [ClapMidiChannel::default(); 16];
        let touch = |buffer: &mut EventBuffer,
                     states: &mut [ClapMidiChannel; 16],
                     channel: u8,
                     time: u8| {
            deliver_midi(buffer, live_event(time, channel, 4, 0, 96), false, states);
            deliver_midi(
                buffer,
                live_event(time + 1, channel, 6, 74, 100),
                false,
                states,
            );
            deliver_midi(
                buffer,
                live_event(time + 2, channel, 7, 0, 65),
                false,
                states,
            );
            buffer.clear();
        };
        touch(&mut buffer, &mut states, 1, 0);
        touch(&mut buffer, &mut states, 2, 4);

        // Channel panic clears only its channel.
        deliver_midi(&mut buffer, live_event(10, 1, 5, 0, 0), false, &mut states);
        let choke = buffer.iter().next().unwrap();
        let choke = choke.as_event::<NoteChokeEvent>().unwrap();
        assert_eq!(choke.as_raw().channel, 1);
        buffer.clear();
        deliver_midi(
            &mut buffer,
            live_event(11, 1, 1, 60, 100),
            false,
            &mut states,
        );
        assert_eq!(
            buffer.iter().count(),
            1,
            "channel 1 retained stale expression"
        );
        assert!(
            buffer
                .iter()
                .next()
                .unwrap()
                .as_event::<NoteOnEvent>()
                .is_some()
        );
        buffer.clear();
        deliver_midi(
            &mut buffer,
            live_event(12, 2, 1, 60, 100),
            false,
            &mut states,
        );
        assert_eq!(
            buffer.iter().count(),
            4,
            "channel 2 lost its independent state"
        );
        buffer.clear();

        // Reset All Controllers emits resets for the seen channel only and clears it.
        deliver_midi(
            &mut buffer,
            live_event(20, 2, 6, 121, 0),
            false,
            &mut states,
        );
        let resets: Vec<_> = buffer.iter().collect();
        assert_eq!(resets.len(), 3);
        let expected_reset = [
            (
                clack_host::events::event_types::NoteExpressionType::Tuning,
                0.0,
            ),
            (
                clack_host::events::event_types::NoteExpressionType::Brightness,
                64.0 / 127.0,
            ),
            (
                clack_host::events::event_types::NoteExpressionType::Pressure,
                0.0,
            ),
        ];
        for (event, (kind, value)) in resets.iter().zip(expected_reset) {
            let expression = event.as_event::<NoteExpressionEvent>().unwrap();
            assert_eq!(expression.as_raw().channel, 2);
            assert_eq!(expression.expression_type(), Some(kind));
            assert!((expression.value() - value).abs() < 1e-12);
        }
        buffer.clear();
        deliver_midi(
            &mut buffer,
            live_event(21, 2, 1, 60, 100),
            false,
            &mut states,
        );
        assert_eq!(
            buffer.iter().count(),
            1,
            "reset channel 2 retained stale expression"
        );
        buffer.clear();

        // Global panic resets every channel.
        touch(&mut buffer, &mut states, 1, 30);
        touch(&mut buffer, &mut states, 2, 34);
        deliver_midi(&mut buffer, live_event(40, 0, 2, 0, 0), false, &mut states);
        let choke = buffer.iter().next().unwrap();
        let choke = choke.as_event::<NoteChokeEvent>().unwrap();
        assert_eq!(choke.as_raw().channel, -1);
        buffer.clear();
        deliver_midi(
            &mut buffer,
            live_event(41, 1, 1, 60, 100),
            false,
            &mut states,
        );
        deliver_midi(
            &mut buffer,
            live_event(42, 2, 1, 60, 100),
            false,
            &mut states,
        );
        let notes: Vec<_> = buffer.iter().collect();
        assert_eq!(notes.len(), 2);
        assert!(
            notes
                .iter()
                .all(|event| event.as_event::<NoteOnEvent>().is_some())
        );
    }
    #[test]
    fn retriggered_note_keeps_fresh_poly_pressure_expression() {
        use clack_host::events::event_types::{NoteExpressionEvent, NoteExpressionType};
        let mut buffer = EventBuffer::new();
        let mut states = [ClapMidiChannel::default(); 16];
        for (time, kind, note, value) in [
            (0, 1, 60, 100),
            (1, 8, 60, 80),
            (2, 0, 60, 0),
            (3, 1, 60, 100),
            (4, 8, 60, 80),
        ] {
            deliver_midi(
                &mut buffer,
                live_event(time, 1, kind, note, value),
                false,
                &mut states,
            );
        }
        let pressures: Vec<_> = buffer
            .iter()
            .filter_map(|event| event.as_event::<NoteExpressionEvent>())
            .filter(|expression| expression.expression_type() == Some(NoteExpressionType::Pressure))
            .map(|expression| expression.value())
            .collect();
        assert_eq!(
            pressures.len(),
            2,
            "fresh voice pressure must not be deduplicated"
        );
        assert!(
            pressures
                .iter()
                .all(|value| (*value - 80.0 / 127.0).abs() < 1e-12)
        );
    }
}
