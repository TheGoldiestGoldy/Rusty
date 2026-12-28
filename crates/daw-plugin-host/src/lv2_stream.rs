// SPDX-License-Identifier: GPL-3.0-or-later
//! Isolated LV2 audio/MIDI worker (launch 290).
//!
//! The wire protocol is the one already used by the CLAP and VST3 workers:
//! parent -> child `opcode:u8`, 80-byte transport header, 128 stereo frames,
//! an optional fixed-size MIDI packet for instruments, an optional parameter
//! packet, and an optional editor command. Child -> parent `status:u8`, the
//! processed stereo frames (not for control packets), then optional state,
//! parameter report and editor notices in the same order as the other
//! formats. No plug-in code runs in the UI or audio-callback process.
use crate::lv2_host::{LV2_BLOCK, Lv2Instance, World};
use daw_engine::live_plugin::{
    LIVE_MIDI_CAPACITY, LIVE_MIDI_PACKET_BYTES, LiveMidiEvent, PluginTiming, PluginTransport,
    encode_worker_ready,
};
use daw_engine::plugin_editor::{EditorCommand, OPCODE_COMMAND, OPCODE_CONTROL, STATUS_CONTROL};
use daw_engine::plugin_params::{OPCODE_REFRESH, PluginParamValue, STATUS_PARAMS};
use daw_engine::plugin_state_parts::OutgoingState;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const AUDIO_BYTES: usize = LV2_BLOCK * 2 * 4;
const STATE_SAVED: u8 = 1;
const STATE_FAILED: u8 = 2;

fn valid_rate(rate: u32) -> Result<(), String> {
    if (8_000..=192_000).contains(&rate) {
        Ok(())
    } else {
        Err(format!("Unsupported LV2 sample rate: {rate}"))
    }
}

fn read_exact_block(input: &mut impl Read, bytes: &mut [u8], what: &str) -> Result<bool, String> {
    match input.read_exact(bytes) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(format!("Read LV2 {what}: {error}")),
    }
}

fn decode_audio(encoded: &[u8]) -> ([f32; LV2_BLOCK], [f32; LV2_BLOCK]) {
    let mut left = [0.0_f32; LV2_BLOCK];
    let mut right = [0.0_f32; LV2_BLOCK];
    for index in 0..LV2_BLOCK {
        let at = index * 8;
        let l = f32::from_le_bytes(encoded[at..at + 4].try_into().expect("four"));
        let r = f32::from_le_bytes(encoded[at + 4..at + 8].try_into().expect("four"));
        left[index] = if l.is_finite() { l } else { 0.0 };
        right[index] = if r.is_finite() { r } else { 0.0 };
    }
    (left, right)
}

fn encode_audio(left: &[f32; LV2_BLOCK], right: &[f32; LV2_BLOCK], out: &mut [u8]) {
    for index in 0..LV2_BLOCK {
        let at = index * 8;
        let l = left[index].clamp(-4.0, 4.0);
        let r = right[index].clamp(-4.0, 4.0);
        out[at..at + 4].copy_from_slice(&l.to_le_bytes());
        out[at + 4..at + 8].copy_from_slice(&r.to_le_bytes());
    }
}

fn param_list(
    instance: &Lv2Instance,
) -> Vec<(daw_engine::plugin_params::PluginParamInfo, PluginParamValue)> {
    let values: std::collections::HashMap<u32, f64> = instance.param_values().into_iter().collect();
    instance
        .params()
        .iter()
        .map(|param| {
            let value = PluginParamValue {
                id: param.index,
                value: values.get(&param.index).copied().unwrap_or(0.0),
                text: String::new(),
            };
            (param.info.clone(), value)
        })
        .collect()
}

fn report(values: Vec<(u32, f64)>) -> Vec<PluginParamValue> {
    values
        .into_iter()
        .map(|(id, value)| PluginParamValue {
            id,
            value,
            text: String::new(),
        })
        .collect()
}

/// Shared loop for the effect and instrument roles.
fn run_worker(
    bundle: &Path,
    uri: &str,
    rate: u32,
    instrument: bool,
    state_path: Option<&Path>,
) -> Result<(), String> {
    valid_rate(rate)?;
    let world = World::load_bundle(bundle)?;
    let plugin = world.find(uri)?;
    let info = world.describe(plugin);
    if instrument != info.instrument {
        return Err(if instrument {
            format!("LV2 plug-in {uri} does not declare instrument ports")
        } else {
            format!("LV2 plug-in {uri} is an instrument, not an audio effect")
        });
    }
    let state = match state_path {
        Some(path) => Some(crate::read_native_state(path)?),
        None => None,
    };
    let mut instance = Lv2Instance::new(plugin, &info, rate, instrument, state.as_deref())?;

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut input = stdin.lock();
    let mut output = stdout.lock();

    // Activation succeeded: report readiness and the parameter model before
    // the first audio block. The parent waits for both.
    let ready = encode_worker_ready(PluginTiming::default());
    output
        .write_all(&ready)
        .map_err(|e| format!("LV2 worker readiness: {e}"))?;
    let list = param_list(&instance);
    crate::stream_params::write_list(&mut output, &list)?;
    output
        .flush()
        .map_err(|e| format!("Flush LV2 worker readiness: {e}"))?;

    let mut encoded_audio = [0_u8; AUDIO_BYTES];
    let mut midi_packet = [0_u8; LIVE_MIDI_PACKET_BYTES];
    let mut midi_events = [LiveMidiEvent::default(); LIVE_MIDI_CAPACITY];
    let mut param_events = Vec::with_capacity(daw_engine::plugin_params::LIVE_PARAM_CAPACITY);
    let mut reply = Vec::with_capacity(1 + AUDIO_BYTES + 64);

    // The state being sent, or why the last save failed.
    let mut saving: Option<Result<OutgoingState, String>> = None;
    loop {
        let mut opcode = [0_u8; 1];
        if !read_exact_block(&mut input, &mut opcode, "opcode")? {
            break;
        }
        let opcode = opcode[0];
        let control = opcode & OPCODE_CONTROL != 0;
        if !control {
            let transport = PluginTransport::read_from(&mut input)?;
            if !read_exact_block(&mut input, &mut encoded_audio, "audio block")? {
                break;
            }
            let (left, right) = decode_audio(&encoded_audio);
            let midi_count = if instrument {
                if !read_exact_block(&mut input, &mut midi_packet, "MIDI packet")? {
                    break;
                }
                LiveMidiEvent::decode_packet_into(&midi_packet, &mut midi_events)?
            } else {
                0
            };
            crate::stream_params::read_events(opcode, &mut input, &mut param_events)?;
            let (out_left, out_right) = instance.process(
                &left,
                &right,
                transport,
                &midi_events[..midi_count],
                &param_events,
            )?;
            encode_audio(&out_left, &out_right, &mut encoded_audio);
            let refresh = opcode & OPCODE_REFRESH != 0;
            let changed = instance.changed_params();
            let report_values = if refresh {
                instance.param_values()
            } else {
                changed
            };
            if opcode & 1 != 0 {
                saving = Some(instance.save_state().and_then(OutgoingState::new));
            }
            write_reply(
                &mut output,
                &mut reply,
                false,
                &encoded_audio,
                report_values,
                &mut saving,
            )?;
        } else {
            if opcode & OPCODE_COMMAND != 0 {
                // LV2 editors are brief 300. Consume the command so the
                // stream stays aligned, then answer without notices.
                let _ = EditorCommand::read(&mut input)?;
            }
            let refresh = opcode & OPCODE_REFRESH != 0;
            let report_values = if refresh {
                instance.param_values()
            } else {
                instance.changed_params()
            };
            if opcode & 1 != 0 {
                saving = Some(instance.save_state().and_then(OutgoingState::new));
            }
            write_reply(
                &mut output,
                &mut reply,
                true,
                &encoded_audio,
                report_values,
                &mut saving,
            )?;
        }
    }
    Ok(())
}

fn write_reply(
    output: &mut impl Write,
    reply: &mut Vec<u8>,
    control: bool,
    audio: &[u8; AUDIO_BYTES],
    report_values: Vec<(u32, f64)>,
    saving: &mut Option<Result<OutgoingState, String>>,
) -> Result<(), String> {
    reply.clear();
    let mut status = if control { STATUS_CONTROL } else { 0 };
    reply.push(0);
    if !control {
        reply.extend_from_slice(audio);
    }
    match saving {
        Some(Ok(state)) => {
            status |= STATE_SAVED;
            if state.write_part(reply) {
                *saving = None;
            }
        }
        Some(Err(_)) => {
            status |= STATE_FAILED;
            *saving = None;
        }
        None => {}
    }
    let report = report(report_values);
    if let Some(bytes) = crate::stream_params::report_bytes(&report) {
        status |= STATUS_PARAMS;
        reply.extend_from_slice(&bytes);
    }
    // No replacement parameter list and no notices from the LV2 worker in
    // this slice; the bits stay clear so the parent reads no extra bytes.
    reply[0] = status;
    output
        .write_all(reply)
        .map_err(|e| format!("Write LV2 reply: {e}"))?;
    output
        .flush()
        .map_err(|e| format!("Flush LV2 reply: {e}"))?;
    Ok(())
}

pub fn run_effect(
    bundle: &Path,
    uri: &str,
    rate: u32,
    state_path: Option<&Path>,
) -> Result<(), String> {
    run_worker(bundle, uri, rate, false, state_path)
}

pub fn run_instrument(
    bundle: &Path,
    uri: &str,
    rate: u32,
    state_path: Option<&Path>,
) -> Result<(), String> {
    run_worker(bundle, uri, rate, true, state_path)
}

/// Read an optional command-line state file path (shared with the other
/// workers).
pub fn parse_state_path(raw: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    raw.filter(|path| !path.is_empty()).map(PathBuf::from)
}
