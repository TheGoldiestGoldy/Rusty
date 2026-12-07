// SPDX-License-Identifier: GPL-3.0-or-later
//! Isolated realtime VST3 audio-effect/instrument processor.
//! Same fixed 128-frame interleaved stereo-f32 IPC as the CLAP worker, plus the
//! shared opcode/state extension used for native project-state recall, and
//! the editor commands/notices of `daw_engine::plugin_editor` (launch 03).
//! Third-party binaries load only in this child process. Two threads: the
//! audio thread here, the editor and its `IRunLoop` on the main thread
//! (`vst3_editor`).
use daw_engine::live_plugin::{
    LIVE_MIDI_PACKET_BYTES, LiveMidiEvent, LiveMidiMessage, PluginTransport,
};
use daw_engine::plugin_params::{
    LiveParamEvent, OPCODE_REFRESH, PluginParamInfo, PluginParamValue, flags as param_flags,
};
use std::collections::HashMap;
use vst3_host::midi::{MidiChannel, MidiEvent};
use vst3_host::plugin::TransportPosition;

use crate::worker_link::{AudioLink, MainJob};
use daw_engine::plugin_editor::{
    EditorCommand, OPCODE_COMMAND, OPCODE_CONTROL, STATUS_AUDIO_SUBSTITUTED, STATUS_CONTROL,
    STATUS_NOTICES, encode_notices,
};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};
use vst3_host::{Vst3Host, audio::AudioBuffers};

const BLOCK: usize = 128;
const BYTES: usize = BLOCK * 2 * 4;
const READY_BYTES: usize = 9;
const STATE_SAVED: u8 = 1;
const STATE_FAILED: u8 = 2;

/// VST3 parameter flag bits (`ParameterInfo::ParameterFlags`).
const VST3_CAN_AUTOMATE: u32 = 1;
const VST3_READ_ONLY: u32 = 1 << 1;
const VST3_HIDDEN: u32 = 1 << 4;
const VST3_BYPASS: u32 = 1 << 16;

/// Parameter state of one VST3 worker: the list it announced and what it
/// last reported. VST3 values are already normalized.
struct Vst3Params {
    ids: Vec<u32>,
    known: std::collections::HashSet<u32>,
    reported: crate::stream_params::Reported,
    events: Vec<LiveParamEvent>,
    /// Events of blocks answered without the plug-in (editor busy).
    carried: HashMap<u32, LiveParamEvent>,
    touched: Vec<(u32, f64)>,
}

impl Vst3Params {
    /// Read the plug-in's parameters and send the list to the parent.
    fn announce(plugin: &vst3_host::Plugin, output: &mut impl Write) -> Result<Self, String> {
        let list: Vec<(PluginParamInfo, PluginParamValue)> = plugin
            .get_parameters()
            .unwrap_or_default()
            .into_iter()
            .map(|param| {
                let mut flags = 0;
                for (vst3, ours) in [
                    (VST3_CAN_AUTOMATE, param_flags::AUTOMATABLE),
                    (VST3_READ_ONLY, param_flags::READ_ONLY),
                    (VST3_HIDDEN, param_flags::HIDDEN),
                    (VST3_BYPASS, param_flags::BYPASS),
                ] {
                    if param.flags & vst3 != 0 {
                        flags |= ours;
                    }
                }
                let steps = param.step_count.max(0) as u32;
                if steps > 0 {
                    flags |= param_flags::STEPPED;
                }
                let value = if param.value.is_finite() {
                    param.value.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let text = plugin
                    .format_parameter(param.id, value)
                    .unwrap_or_else(|_| format!("{value:.3}"));
                (
                    PluginParamInfo {
                        id: param.id,
                        name: param.name,
                        module: String::new(),
                        min: 0.0,
                        max: 1.0,
                        default: param.default,
                        flags,
                        steps,
                    },
                    PluginParamValue {
                        id: param.id,
                        value,
                        text,
                    },
                )
            })
            .collect();
        crate::stream_params::write_list(output, &list)?;
        let mut reported = crate::stream_params::Reported::default();
        for (_, value) in &list {
            reported.remember(value.id, value.value);
        }
        let ids: Vec<u32> = list.iter().map(|(info, _)| info.id).collect();
        Ok(Self {
            known: ids.iter().copied().collect(),
            ids,
            reported,
            events: Vec::with_capacity(daw_engine::plugin_params::LIVE_PARAM_CAPACITY),
            carried: HashMap::new(),
            touched: Vec::new(),
        })
    }

    /// Queue this block's parameter events (read by the audio loop) at
    /// their sample offsets.
    fn apply(&mut self, plugin: &mut vst3_host::Plugin) -> Result<(), String> {
        self.touched.clear();
        // Recover the last missed value at frame zero unless this block
        // already sets that parameter at frame zero.
        for event in self.events.iter().filter(|event| event.offset == 0) {
            self.carried.remove(&event.id);
        }
        for event in self
            .carried
            .drain()
            .map(|(_, event)| event)
            .chain(self.events.drain(..))
        {
            if !self.known.contains(&event.id) {
                continue;
            }
            plugin
                .set_parameter_at(event.id, event.value, i32::from(event.offset))
                .map_err(|e| format!("VST3 parameter {}: {e}", event.id))?;
            self.touched.push((event.id, event.value));
        }
        Ok(())
    }

    /// Keep each parameter's final value for the next block we process.
    fn carry(&mut self) {
        self.events.sort_by_key(|event| event.offset);
        for event in self.events.drain(..) {
            if self.known.contains(&event.id) {
                self.carried
                    .insert(event.id, LiveParamEvent { offset: 0, ..event });
            }
        }
    }

    /// The trailer for this block: values set here, values the plug-in moved
    /// itself, and on request every value that differs from the last report.
    fn report(&mut self, refresh: bool, plugin: &vst3_host::Plugin) -> Option<Vec<u8>> {
        let mut moved: HashMap<u32, f64> = self.touched.iter().copied().collect();
        moved.extend(plugin.get_parameter_changes());
        if refresh {
            for id in &self.ids {
                moved.entry(*id).or_insert(f64::NAN);
            }
        }
        let mut out = Vec::new();
        for (id, fallback) in moved {
            if !self.known.contains(&id) {
                continue;
            }
            let value = plugin.get_parameter(id).unwrap_or(fallback);
            if !value.is_finite() {
                continue;
            }
            let value = value.clamp(0.0, 1.0);
            if !self.reported.changed(id, value) {
                continue;
            }
            self.reported.remember(id, value);
            let text = plugin
                .format_parameter(id, value)
                .unwrap_or_else(|_| format!("{value:.3}"));
            out.push(PluginParamValue { id, value, text });
        }
        crate::stream_params::report_bytes(&out)
    }
}

pub fn run(
    plugin_path: &Path,
    rate: u32,
    state_path: Option<&Path>,
    class_id: Option<&str>,
) -> Result<(), String> {
    run_stream(plugin_path, rate, state_path, class_id, false)
}

/// Isolated VST3 MIDI instrument with a fixed 128-frame note/audio IPC protocol.
/// The parent waits for the readiness packet before this synth replaces the
/// built-in sine fallback. The VST3 code never runs in the DAW realtime callback.
pub fn run_instrument(
    plugin_path: &Path,
    rate: u32,
    state_path: Option<&Path>,
    class_id: Option<&str>,
) -> Result<(), String> {
    run_stream(plugin_path, rate, state_path, class_id, true)
}

/// Absorb brief lock handoffs without waiting for a slow editor call. This
/// budgets mutex acquisition only, not time spent inside the plug-in.
const EDITOR_LOCK_WAIT: Duration = Duration::from_millis(1);

fn run_stream(
    plugin_path: &Path,
    rate: u32,
    state_path: Option<&Path>,
    class_id: Option<&str>,
    instrument: bool,
) -> Result<(), String> {
    if !(8_000..=192_000).contains(&rate) {
        return Err(format!("Unsupported VST3 sample rate: {rate}"));
    }
    let mut host = Vst3Host::builder()
        .sample_rate(f64::from(rate))
        .block_size(BLOCK)
        .input_channels(if instrument { 0 } else { 2 })
        .output_channels(2)
        .build()
        .map_err(|e| format!("Construct VST3 host: {e}"))?;
    let mut plugin = load_live_plugin(&mut host, plugin_path, class_id)?;
    restore_state(&mut plugin, state_path)?;
    plugin
        .start_processing()
        .map_err(|e| format!("Start live VST3: {e}"))?;
    let params = {
        let stdout = io::stdout();
        let mut output = stdout.lock();
        let (latency, tail) = (plugin.latency_samples(), plugin.tail_samples());
        write_ready(&mut output, latency, tail, &plugin.info().uid)?;
        Vst3Params::announce(&plugin, &mut output)?
    };

    // The plug-in object is shared: the audio thread processes it, this
    // (main) thread owns its editor and run loop. Each holds the lock only
    // for one call.
    let plugin = Arc::new(Mutex::new(plugin));
    let (waker, wake_reader) = crate::worker_link::wake_pipe()?;
    let (audio_link, main_link) = crate::worker_link::link(waker);
    let done = Arc::clone(&main_link.done);
    let audio_plugin = Arc::clone(&plugin);
    let audio = std::thread::Builder::new()
        .name("rusty-vst3-audio".into())
        .spawn(move || {
            let mut link = audio_link;
            let result = audio_loop(
                io::stdin().lock(),
                io::stdout().lock(),
                || lock_for_block(&audio_plugin),
                &mut link,
                params,
                rate,
                instrument,
            );
            done.store(true, std::sync::atomic::Ordering::Release);
            link.finish();
            result
        })
        .map_err(|e| format!("Start VST3 audio thread: {e}"))?;
    crate::vst3_editor::MainLoop::new(main_link, wake_reader).run(&plugin);
    let result = audio
        .join()
        .map_err(|_| "VST3 audio thread panicked".to_string())?;
    if let Ok(mut plugin) = plugin.lock() {
        plugin.stop_processing().map_err(|e| e.to_string())?;
    }
    result
}

/// Lock the plug-in for one block. The main thread holds the lock only for
/// single editor calls; one that takes long (building a heavy editor) must
/// not stall the reply past Rusty's deadline.
fn lock_for_block<T>(plugin: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    let deadline = Instant::now() + EDITOR_LOCK_WAIT;
    loop {
        match plugin.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) if Instant::now() >= deadline => return None,
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_micros(200)),
        }
    }
}

fn read_block(input: &mut impl Read, bytes: &mut [u8], what: &str) -> Result<bool, String> {
    let mut filled = 0;
    while filled < bytes.len() {
        match input.read(&mut bytes[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => return Err(format!("Truncated live VST3 {what}")),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Read live VST3 {what}: {e}")),
        }
    }
    Ok(true)
}

fn audio_loop<'plugin>(
    mut input: impl Read,
    mut output: impl Write,
    acquire_plugin: impl Fn() -> Option<MutexGuard<'plugin, vst3_host::Plugin>>,
    link: &mut AudioLink,
    mut params: Vst3Params,
    rate: u32,
    instrument: bool,
) -> Result<(), String> {
    let mut buffers = AudioBuffers::new(if instrument { 0 } else { 2 }, 2, BLOCK, f64::from(rate));
    let mut audio = [0u8; BYTES];
    let mut notes = [0u8; LIVE_MIDI_PACKET_BYTES];
    let mut held = [[0_u8; 128]; 16];
    let mut sustained = [false; 16];
    let mut panic_next = false;
    let mut refresh_pending = false;
    let mut reply = Vec::with_capacity(BYTES + 64);
    loop {
        let mut opcode = [0u8; 1];
        if !read_block(&mut input, &mut opcode, "opcode")? {
            break;
        }
        let opcode = opcode[0];
        let control = opcode & OPCODE_CONTROL != 0;
        let mut transport = None;
        if !control {
            transport = Some(PluginTransport::read_from(&mut input)?);
            if !read_block(&mut input, &mut audio, "audio")? {
                break;
            }
            if instrument {
                input
                    .read_exact(&mut notes)
                    .map_err(|e| format!("Truncated VST3 instrument MIDI: {e}"))?;
            }
            crate::stream_params::read_events(opcode, &mut input, &mut params.events)?;
        }
        let command = if opcode & OPCODE_COMMAND != 0 {
            Some(EditorCommand::read(&mut input)?)
        } else {
            None
        };
        let want_state = opcode & 1 != 0;
        refresh_pending |= opcode & OPCODE_REFRESH != 0;

        let mut status = if control { STATUS_CONTROL } else { 0 };
        let mut report = None;
        let mut saved_state = None;
        let guard = (!control || refresh_pending || want_state)
            .then(&acquire_plugin)
            .flatten();
        match guard {
            Some(mut plugin) => {
                if !control {
                    let transport = transport.expect("audio blocks have transport");
                    plugin
                        .set_tempo(transport.tempo)
                        .map_err(|e| format!("Set VST3 tempo: {e}"))?;
                    plugin
                        .set_time_signature(
                            i32::from(transport.time_signature_numerator),
                            i32::from(transport.time_signature_denominator),
                        )
                        .map_err(|e| format!("Set VST3 time signature: {e}"))?;
                    plugin
                        .set_playing(transport.playing())
                        .map_err(|e| format!("Set VST3 playing state: {e}"))?;
                    plugin
                        .set_transport_position(TransportPosition {
                            samples: transport.project_frame.min(i64::MAX as u64) as i64,
                            quarter_notes: transport.song_pos_beats,
                        })
                        .map_err(|e| format!("Set VST3 transport position: {e}"))?;
                    params.apply(&mut plugin)?;
                    buffers.clear();
                    if instrument {
                        if std::mem::take(&mut panic_next) {
                            let _ = plugin.midi_panic();
                        }
                        for event in LiveMidiEvent::decode_packet(&notes)? {
                            let event = event?;
                            deliver_midi(event, &mut held, &mut sustained, |message, offset| {
                                plugin
                                    .send_midi_event_at(message, offset)
                                    .map_err(|e| format!("VST3 instrument MIDI delivery: {e}"))
                            })?;
                        }
                    } else {
                        for (channel, samples) in buffers.inputs.iter_mut().enumerate() {
                            for (i, dest) in samples.iter_mut().enumerate().take(BLOCK) {
                                let start = (i * 2 + channel) * 4;
                                let sample = f32::from_le_bytes(
                                    audio[start..start + 4].try_into().expect("float sample"),
                                );
                                *dest = if sample.is_finite() { sample } else { 0.0 };
                            }
                        }
                    }
                    plugin
                        .process_audio(&mut buffers)
                        .map_err(|e| format!("Process live VST3 audio: {e}"))?;
                    for i in 0..BLOCK {
                        for channel in 0..2 {
                            let sample = buffers
                                .outputs
                                .get(channel)
                                .and_then(|ch| ch.get(i))
                                .copied()
                                .unwrap_or(0.0);
                            let safe = if sample.is_finite() {
                                sample.clamp(-4.0, 4.0)
                            } else {
                                0.0
                            };
                            let start = (i * 2 + channel) * 4;
                            audio[start..start + 4].copy_from_slice(&safe.to_le_bytes());
                        }
                    }
                } else {
                    params.touched.clear();
                }
                report = params.report(std::mem::take(&mut refresh_pending), &plugin);
                if want_state && params.carried.is_empty() {
                    saved_state = Some(plugin.save_state());
                }
            }
            None if !control => {
                // The editor holds the plug-in: answer without it. An effect
                // passes its input through; an instrument is silent, and
                // releases its notes once it is back.
                status |= STATUS_AUDIO_SUBSTITUTED;
                if instrument {
                    audio.fill(0);
                    panic_next |= notes[0] != 0;
                }
                if !params.events.is_empty() {
                    // Keep the values: they land with the next block.
                    params.carry();
                }
            }
            None => {}
        }
        reply.clear();
        reply.push(0);
        if !control {
            reply.extend_from_slice(&audio);
        }
        match saved_state {
            Some(Ok(state)) if state.len() <= daw_engine::live_plugin::MAX_PLUGIN_STATE_BYTES => {
                status |= STATE_SAVED;
                reply.extend_from_slice(&(state.len() as u32).to_le_bytes());
                reply.extend_from_slice(&state);
            }
            Some(_) => status |= STATE_FAILED,
            None if want_state => status |= STATE_FAILED,
            None => {}
        }
        if let Some(report) = &report {
            status |= crate::stream_params::STATUS;
            reply.extend_from_slice(report);
        }
        let collected = link.collect(false);
        if !collected.notices.is_empty() {
            status |= STATUS_NOTICES;
            encode_notices(&collected.notices, &mut reply);
        }
        reply[0] = status;
        output
            .write_all(&reply)
            .map_err(|e| format!("Write live VST3 reply: {e}"))?;
        output
            .flush()
            .map_err(|e| format!("Flush VST3 audio: {e}"))?;
        // The command must not take the plug-in away from the block that
        // carried it. Later blocks can still contend with the editor.
        if let Some(command) = command {
            link.send([MainJob::Editor(command)]);
        }
    }
    Ok(())
}

/// Load a VST3 bundle once and report the class the host selected. This is the
/// same loader/integrity path used for live work; the report is descriptive,
/// not a compatibility promise.
pub fn inspect(plugin_path: &Path) -> Result<(), String> {
    let mut host = Vst3Host::builder()
        .sample_rate(48_000.0)
        .block_size(BLOCK)
        .input_channels(2)
        .output_channels(2)
        .build()
        .map_err(|e| format!("Construct VST3 host: {e}"))?;
    let plugin = host
        .load_plugin(plugin_path)
        .map_err(|e| format!("Load VST3: {e}"))?;
    let info = plugin.info();
    println!(
        "format=vst3\tname={}\tvendor={}\tversion={}\tcategory={}\tuid={}\taudio_in={}\taudio_out={}\tmidi_in={}\tmidi_out={}\tgui={}\tlatency_samples={}\ttail_samples={}",
        info.name,
        info.vendor,
        info.version,
        info.category,
        info.uid,
        info.audio_inputs,
        info.audio_outputs,
        info.has_midi_input,
        info.has_midi_output,
        info.has_gui,
        plugin.latency_samples(),
        plugin.tail_samples(),
    );
    Ok(())
}

/// Capture the opaque native state of a live VST3 plugin.
pub fn save_state(
    plugin_path: &Path,
    rate: u32,
    state_in: Option<&Path>,
    state_out: &Path,
) -> Result<(), String> {
    if !(8_000..=192_000).contains(&rate) {
        return Err(format!("Unsupported VST3 sample rate: {rate}"));
    }
    let mut host = Vst3Host::builder()
        .sample_rate(f64::from(rate))
        .block_size(BLOCK)
        .input_channels(2)
        .output_channels(2)
        .build()
        .map_err(|e| format!("Construct VST3 host: {e}"))?;
    let mut plugin = host
        .load_plugin(plugin_path)
        .map_err(|e| format!("Load VST3: {e}"))?;
    restore_state(&mut plugin, state_in)?;
    let state = plugin
        .save_state()
        .map_err(|e| format!("Save VST3 state: {e}"))?;
    plugin.stop_processing().map_err(|e| e.to_string())?;
    std::fs::write(state_out, &state).map_err(|e| format!("Write VST3 state file: {e}"))?;
    println!(
        "Saved {} bytes of native VST3 state to {}",
        state.len(),
        state_out.display()
    );
    Ok(())
}

/// Capture the opaque native state of a live VST3 MIDI instrument.
pub fn save_state_instrument(
    plugin_path: &Path,
    rate: u32,
    state_in: Option<&Path>,
    state_out: &Path,
) -> Result<(), String> {
    if !(8_000..=192_000).contains(&rate) {
        return Err(format!("Unsupported VST3 instrument rate: {rate}"));
    }
    let mut host = Vst3Host::builder()
        .sample_rate(f64::from(rate))
        .block_size(BLOCK)
        .input_channels(0)
        .output_channels(2)
        .build()
        .map_err(|e| format!("Construct VST3 instrument host: {e}"))?;
    let mut plugin = host
        .load_plugin(plugin_path)
        .map_err(|e| format!("Load VST3 instrument: {e}"))?;
    if let Some(path) = state_in {
        let bytes =
            std::fs::read(path).map_err(|e| format!("Read VST3 state {}: {e}", path.display()))?;
        if bytes.len() > daw_engine::live_plugin::MAX_PLUGIN_STATE_BYTES {
            return Err(format!(
                "VST3 state {} exceeds the {}-byte limit",
                path.display(),
                daw_engine::live_plugin::MAX_PLUGIN_STATE_BYTES
            ));
        }
        plugin
            .load_state(&bytes)
            .map_err(|e| format!("Restore VST3 state: {e}"))?;
    }
    let state = plugin
        .save_state()
        .map_err(|e| format!("Save VST3 state: {e}"))?;
    plugin.stop_processing().map_err(|e| e.to_string())?;
    std::fs::write(state_out, &state).map_err(|e| format!("Write VST3 state file: {e}"))?;
    println!(
        "Saved {} bytes of native VST3 instrument state to {}",
        state.len(),
        state_out.display()
    );
    Ok(())
}

fn deliver_midi(
    event: LiveMidiEvent,
    held: &mut [[u8; 128]; 16],
    sustained: &mut [bool; 16],
    mut send: impl FnMut(MidiEvent, i32) -> Result<(), String>,
) -> Result<(), String> {
    let index = usize::from(event.channel);
    let channel = MidiChannel::from_index(event.channel).ok_or("Invalid VST3 MIDI channel")?;
    let mut send = |message| send(message, i32::from(event.offset));
    let message = match event.message() {
        LiveMidiMessage::NoteOn(note, velocity) => {
            let count = &mut held[index][usize::from(note)];
            *count = count.saturating_add(1);
            MidiEvent::NoteOn {
                channel,
                note,
                velocity,
            }
        }
        LiveMidiMessage::NoteOff(note) => {
            let count = &mut held[index][usize::from(note)];
            *count = count.saturating_sub(1);
            MidiEvent::NoteOff {
                channel,
                note,
                velocity: 0,
            }
        }
        LiveMidiMessage::Sustain(value) => {
            sustained[index] = value >= 64;
            MidiEvent::ControlChange {
                channel,
                controller: 64,
                value,
            }
        }
        LiveMidiMessage::PitchBend(value) => MidiEvent::PitchBend { channel, value },
        LiveMidiMessage::ControlChange(controller, value) => {
            if controller == 64 {
                sustained[index] = value >= 64;
            }
            MidiEvent::ControlChange {
                channel,
                controller,
                value,
            }
        }
        LiveMidiMessage::ChannelPressure(pressure) => {
            MidiEvent::ChannelAftertouch { channel, pressure }
        }
        panic @ (LiveMidiMessage::Panic | LiveMidiMessage::ChannelPanic) => {
            for (i, notes) in held.iter_mut().enumerate() {
                if panic == LiveMidiMessage::ChannelPanic && i != index {
                    continue;
                }
                let channel = MidiChannel::from_index(i as u8).expect("16 MIDI channels");
                if std::mem::take(&mut sustained[i]) {
                    send(MidiEvent::ControlChange {
                        channel,
                        controller: 64,
                        value: 0,
                    })?;
                }
                for (note, count) in notes.iter_mut().enumerate() {
                    for _ in 0..std::mem::take(count) {
                        send(MidiEvent::NoteOff {
                            channel,
                            note: note as u8,
                            velocity: 0,
                        })?;
                    }
                }
            }
            return Ok(());
        }
    };
    send(message)
}

fn restore_state(plugin: &mut vst3_host::Plugin, state_path: Option<&Path>) -> Result<(), String> {
    let Some(path) = state_path else {
        return Ok(());
    };
    let bytes = crate::read_native_state(path)?;
    plugin
        .load_state(&bytes)
        .map_err(|e| format!("Restore live VST3 state: {e}"))
}

fn load_live_plugin(
    host: &mut Vst3Host,
    path: &Path,
    class_id: Option<&str>,
) -> Result<vst3_host::Plugin, String> {
    let plugin = match class_id {
        Some(class) => host.load_plugin_class(path, class),
        None => host.load_plugin(path),
    }
    .map_err(|e| format!("Load live VST3: {e}"))?;
    if let Some(class) = class_id.filter(|class| !plugin.info().uid.eq_ignore_ascii_case(class)) {
        return Err(format!(
            "VST3 requested class {class}, loaded {}",
            plugin.info().uid
        ));
    }
    Ok(plugin)
}

fn write_ready(output: &mut impl Write, latency: u32, tail: u32, uid: &str) -> Result<(), String> {
    if uid.len() != 32 || !uid.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("Invalid VST3 class ID: {uid}"));
    }
    let mut ready = [0u8; READY_BYTES];
    ready[0] = b'R';
    ready[1..5].copy_from_slice(&latency.to_le_bytes());
    ready[5..9].copy_from_slice(&tail.to_le_bytes());
    output
        .write_all(&ready)
        .map_err(|e| format!("VST3 worker readiness: {e}"))?;
    output
        .write_all(uid.as_bytes())
        .map_err(|e| format!("VST3 worker class ID: {e}"))?;
    output
        .flush()
        .map_err(|e| format!("Flush VST3 worker readiness: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_editor_marks_dry_or_silent_audio_without_marking_control_replies() {
        for instrument in [false, true] {
            let dry = [0x3e; BYTES];
            let mut packets = vec![1 | OPCODE_REFRESH];
            packets.extend_from_slice(&PluginTransport::default().encode());
            packets.extend_from_slice(&dry);
            if instrument {
                packets.extend_from_slice(&[0; LIVE_MIDI_PACKET_BYTES]);
            }
            packets.push(OPCODE_CONTROL);
            let (waker, _reader) = crate::worker_link::wake_pipe().unwrap();
            let (mut link, _main) = crate::worker_link::link(waker);
            let mut reply = Vec::new();
            audio_loop(
                packets.as_slice(),
                &mut reply,
                || None,
                &mut link,
                Vst3Params {
                    ids: vec![],
                    known: Default::default(),
                    reported: Default::default(),
                    events: vec![],
                    carried: Default::default(),
                    touched: vec![],
                },
                48_000,
                instrument,
            )
            .unwrap();
            assert_eq!(reply.len(), BYTES + 2);
            assert_eq!(reply[0], STATUS_AUDIO_SUBSTITUTED | STATE_FAILED);
            assert_eq!(
                &reply[1..=BYTES],
                if instrument { &[0; BYTES] } else { &dry }
            );
            assert_eq!(reply[BYTES + 1], STATUS_CONTROL);
        }
    }

    #[test]
    fn occupied_editor_mutex_does_not_wait_for_editor_to_finish() {
        let plugin = Mutex::new(());
        let editor = plugin.lock().unwrap();
        let started = Instant::now();
        assert!(lock_for_block(&plugin).is_none());
        // Leave scheduler headroom while detecting the old 100 ms wait.
        assert!(started.elapsed() < Duration::from_millis(100));
        drop(editor);
        assert!(lock_for_block(&plugin).is_some());
    }

    #[test]
    fn sustained_editor_contention_keeps_only_latest_known_value_per_parameter() {
        let mut params = Vst3Params {
            ids: vec![7],
            known: [7].into(),
            reported: Default::default(),
            events: Vec::new(),
            carried: HashMap::new(),
            touched: Vec::new(),
        };
        for i in 0..128 {
            params.events.extend([
                LiveParamEvent {
                    id: 7,
                    offset: 12,
                    value: f64::from(i) / 127.0,
                },
                LiveParamEvent {
                    id: 7,
                    offset: 1,
                    value: 0.2,
                },
                LiveParamEvent {
                    id: 8,
                    offset: 33,
                    value: 0.3,
                },
            ]);
            params.carry();
        }
        assert!(params.events.is_empty());
        assert_eq!(params.carried.len(), 1);
        assert_eq!(params.carried[&7].offset, 0);
        assert_eq!(params.carried[&7].value, 1.0);
    }

    #[test]
    fn forwards_vst3_expression_and_releases_sustain_on_panic() {
        let mut held = [[0; 128]; 16];
        let mut sustained = [false; 16];
        let mut sent = Vec::new();
        for (offset, note, velocity, kind) in [
            (1, 60, 80, 1),
            (3, 64, 127, 3),
            (16, 0, 65, 4),
            (80, 0, 0, 2),
        ] {
            deliver_midi(
                LiveMidiEvent {
                    offset,
                    note,
                    velocity,
                    kind,
                    channel: 2,
                },
                &mut held,
                &mut sustained,
                |event, time| {
                    sent.push((event, time));
                    Ok(())
                },
            )
            .unwrap();
        }
        let channel = MidiChannel::Ch3;
        assert_eq!(
            sent,
            [
                (
                    MidiEvent::NoteOn {
                        channel,
                        note: 60,
                        velocity: 80
                    },
                    1
                ),
                (
                    MidiEvent::ControlChange {
                        channel,
                        controller: 64,
                        value: 127
                    },
                    3
                ),
                (
                    MidiEvent::PitchBend {
                        channel,
                        value: 8320
                    },
                    16
                ),
                (
                    MidiEvent::ControlChange {
                        channel,
                        controller: 64,
                        value: 0
                    },
                    80
                ),
                (
                    MidiEvent::NoteOff {
                        channel,
                        note: 60,
                        velocity: 0
                    },
                    80
                ),
            ]
        );
    }

    #[test]
    fn pcm_protocol_matches_live_clap_bridge() {
        assert_eq!(BLOCK, 128);
        assert_eq!(BYTES, 1024);
        assert_eq!(READY_BYTES, 9);
        assert_eq!(STATE_SAVED & STATE_FAILED, 0);
    }
}
