// SPDX-License-Identifier: GPL-3.0-or-later
//! Isolated realtime VST3 audio-effect/instrument processor.
//! Same fixed 128-frame interleaved stereo-f32 IPC as the CLAP worker, plus the
//! shared opcode/state extension used for native project-state recall, and
//! the editor commands/notices of `daw_engine::plugin_editor` (launch 03).
//! Third-party binaries load only in this child process. Two threads: the
//! audio thread here, the editor and its `IRunLoop` on the main thread
//! (`vst3_editor`).
use daw_engine::live_plugin::{
    LIVE_MIDI_CAPACITY, LIVE_MIDI_PACKET_BYTES, LiveMidiEvent, LiveMidiMessage, PluginTiming,
    PluginTransport, encode_worker_ready,
};
use daw_engine::plugin_params::{
    LiveParamEvent, OPCODE_REFRESH, PluginParamInfo, PluginParamValue, flags as param_flags,
};
use std::collections::{HashMap, HashSet};
use vst3_host::midi::{MidiChannel, MidiEvent};
use vst3_host::plugin::{
    LiveControl, LiveProcessor, LiveTransportContext, SuspendedLiveProcessor, TransportPosition,
};

use crate::worker_link::{AudioLink, MainJob};
use daw_engine::live_shm::*;
use daw_engine::plugin_editor::{
    EditorCommand, OPCODE_COMMAND, OPCODE_CONTROL, OPCODE_SIDECHAIN, STATUS_CONTROL,
    STATUS_NOTICES, encode_notices,
};
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use vst3_host::{
    Vst3Host,
    audio::{AudioBuffers, BusDirection, MediaType},
};

const BLOCK: usize = 128;
const BYTES: usize = BLOCK * 2 * 4;
const STATE_SAVED: u8 = 1;
const STATE_FAILED: u8 = 2;
const FEEDBACK_PERIOD: Duration = Duration::from_millis(16);
/// Fixed host panic-release/voice budget mirrored as a fallback when the inner host cannot
/// report a combined exact/ordinary capacity query.
const LIVE_MIDI_VOICE_BUDGET: usize = 4096;
/// Minimum audio blocks between aggregated VST3 MIDI drop diagnostics. Reporting is deferred
/// until after the block's audio reply/editor command is sent. A separate preallocated lock-free
/// queue hands notices to a non-realtime reporter, so formatting and stderr writes stay off the
/// audio thread.
const MIDI_DROP_REPORT_INTERVAL_BLOCKS: u32 = 1024;
const MIDI_DIAGNOSTIC_QUEUE_CAPACITY: usize = 8;
const _: () = assert!(MIDI_DIAGNOSTIC_QUEUE_CAPACITY.is_power_of_two());

/// Copy-only diagnostic snapshot. It can be handed off from the audio thread without allocating.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct MidiDiagnosticNotice {
    note_ons: u64,
    total_note_ons: u64,
    delivery_errors: u64,
    total_delivery_errors: u64,
    suppressed_blocks: u64,
}

fn write_midi_diagnostic(output: &mut impl Write, notice: MidiDiagnosticNotice) -> io::Result<()> {
    if notice.delivery_errors == 0 {
        writeln!(
            output,
            "VST3 MIDI diagnostics: dropped {} over-budget NoteOn event(s) in the reporting window ({} total; {} suppressed block(s))",
            notice.note_ons, notice.total_note_ons, notice.suppressed_blocks
        )
    } else {
        writeln!(
            output,
            "VST3 MIDI diagnostics: dropped {} over-budget NoteOn event(s) and {} host-rejected packet(s) in the reporting window ({} NoteOn drops, {} rejected packets total; {} suppressed block(s))",
            notice.note_ons,
            notice.delivery_errors,
            notice.total_note_ons,
            notice.total_delivery_errors,
            notice.suppressed_blocks
        )
    }
}

/// One fixed slot in the preallocated diagnostic handoff. The payload fields are plain atomics
/// so a producer never takes a lock or allocates; `sequence` publishes/consumes the slot.
struct DiagnosticSlot {
    note_ons: AtomicU64,
    total_note_ons: AtomicU64,
    delivery_errors: AtomicU64,
    total_delivery_errors: AtomicU64,
    suppressed_blocks: AtomicU64,
    sequence: AtomicUsize,
}

impl DiagnosticSlot {
    fn new(sequence: usize) -> Self {
        Self {
            note_ons: AtomicU64::new(0),
            total_note_ons: AtomicU64::new(0),
            delivery_errors: AtomicU64::new(0),
            total_delivery_errors: AtomicU64::new(0),
            suppressed_blocks: AtomicU64::new(0),
            sequence: AtomicUsize::new(sequence),
        }
    }

    fn store(&self, notice: MidiDiagnosticNotice) {
        self.note_ons.store(notice.note_ons, Ordering::Relaxed);
        self.total_note_ons
            .store(notice.total_note_ons, Ordering::Relaxed);
        self.delivery_errors
            .store(notice.delivery_errors, Ordering::Relaxed);
        self.total_delivery_errors
            .store(notice.total_delivery_errors, Ordering::Relaxed);
        self.suppressed_blocks
            .store(notice.suppressed_blocks, Ordering::Relaxed);
    }

    fn load(&self) -> MidiDiagnosticNotice {
        MidiDiagnosticNotice {
            note_ons: self.note_ons.load(Ordering::Relaxed),
            total_note_ons: self.total_note_ons.load(Ordering::Relaxed),
            delivery_errors: self.delivery_errors.load(Ordering::Relaxed),
            total_delivery_errors: self.total_delivery_errors.load(Ordering::Relaxed),
            suppressed_blocks: self.suppressed_blocks.load(Ordering::Relaxed),
        }
    }
}

/// Preallocated bounded single-producer/single-consumer handoff for diagnostics notices.
///
/// The audio thread publishes with atomic slot/position operations only: there is no `Mutex`,
/// no condition variable/waker lock, no blocking call, and no allocation or deallocation on the
/// producer path. `try_send` on `std::sync::mpsc::SyncSender` was replaced because notifying
/// the standard receiver can acquire its internal `Mutex<Waker>` from the audio thread. A full
/// queue simply returns the snapshot to the caller so it can be dropped.
struct DiagnosticQueue {
    slots: [DiagnosticSlot; MIDI_DIAGNOSTIC_QUEUE_CAPACITY],
    enqueue_pos: AtomicUsize,
    dequeue_pos: AtomicUsize,
}

impl DiagnosticQueue {
    fn new() -> Self {
        Self {
            slots: std::array::from_fn(DiagnosticSlot::new),
            enqueue_pos: AtomicUsize::new(0),
            dequeue_pos: AtomicUsize::new(0),
        }
    }

    /// Audio-thread producer: lock-free, allocation-free, and never blocks. Returns the notice
    /// unchanged when all slots are full.
    fn publish(&self, notice: MidiDiagnosticNotice) -> Result<(), MidiDiagnosticNotice> {
        let mut position = self.enqueue_pos.load(Ordering::Relaxed);
        loop {
            let slot = &self.slots[position % MIDI_DIAGNOSTIC_QUEUE_CAPACITY];
            let sequence = slot.sequence.load(Ordering::Acquire);
            let difference = sequence as isize - position as isize;
            if difference == 0 {
                if self
                    .enqueue_pos
                    .compare_exchange(
                        position,
                        position.wrapping_add(1),
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    )
                    .is_ok()
                {
                    slot.store(notice);
                    slot.sequence
                        .store(position.wrapping_add(1), Ordering::Release);
                    return Ok(());
                }
                position = self.enqueue_pos.load(Ordering::Relaxed);
            } else if difference < 0 {
                return Err(notice);
            } else {
                position = self.enqueue_pos.load(Ordering::Relaxed);
            }
        }
    }

    /// Reporter-side consumer: returns the oldest notice without blocking when empty.
    fn take(&self) -> Option<MidiDiagnosticNotice> {
        let mut position = self.dequeue_pos.load(Ordering::Relaxed);
        loop {
            let slot = &self.slots[position % MIDI_DIAGNOSTIC_QUEUE_CAPACITY];
            let sequence = slot.sequence.load(Ordering::Acquire);
            let difference = sequence as isize - position.wrapping_add(1) as isize;
            if difference == 0 {
                if self
                    .dequeue_pos
                    .compare_exchange(
                        position,
                        position.wrapping_add(1),
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    )
                    .is_ok()
                {
                    let notice = slot.load();
                    slot.sequence.store(
                        position.wrapping_add(MIDI_DIAGNOSTIC_QUEUE_CAPACITY),
                        Ordering::Release,
                    );
                    return Some(notice);
                }
                position = self.dequeue_pos.load(Ordering::Relaxed);
            } else if difference < 0 {
                return None;
            } else {
                position = self.dequeue_pos.load(Ordering::Relaxed);
            }
        }
    }
}

/// Reporter-side direct stderr writer. It intentionally does not hold `io::stderr().lock()`:
/// a stalled stderr pipe may block only the detached reporter's write syscall, never another
/// thread's standard stderr lock or the worker's fatal error exit path.
struct StderrFd;

impl Write for StderrFd {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        loop {
            // SAFETY: writes from `bytes`' valid slice bounds to the process stderr descriptor.
            let written =
                unsafe { libc::write(libc::STDERR_FILENO, bytes.as_ptr().cast(), bytes.len()) };
            if written >= 0 {
                return Ok(written as usize);
            }
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn report_midi_diagnostics(queue: &DiagnosticQueue) {
    let mut output = StderrFd;
    loop {
        let mut drained = false;
        while let Some(notice) = queue.take() {
            let _ = write_midi_diagnostic(&mut output, notice);
            drained = true;
        }
        if !drained {
            std::thread::park_timeout(Duration::from_millis(25));
        }
    }
}

/// Deferred, rate-limited VST3 MIDI diagnostics for the realtime worker. Only bounded integer
/// counters are touched on the audio thread; the copy-only report snapshot is formatted elsewhere.
#[derive(Default)]
struct DeferredMidiDiagnostics {
    pending_note_ons: u64,
    total_note_ons: u64,
    pending_delivery_errors: u64,
    total_delivery_errors: u64,
    cooldown_blocks: u32,
    suppressed_blocks: u64,
}

impl DeferredMidiDiagnostics {
    fn record_note_ons(&mut self, dropped: u64) {
        if dropped > 0 {
            self.pending_note_ons = self.pending_note_ons.saturating_add(dropped);
            self.total_note_ons = self.total_note_ons.saturating_add(dropped);
        }
    }

    fn record_delivery_error(&mut self) {
        self.pending_delivery_errors = self.pending_delivery_errors.saturating_add(1);
        self.total_delivery_errors = self.total_delivery_errors.saturating_add(1);
    }

    fn finish_block(&mut self) -> Option<MidiDiagnosticNotice> {
        if self.cooldown_blocks > 0 {
            self.cooldown_blocks -= 1;
            if self.pending_note_ons > 0 || self.pending_delivery_errors > 0 {
                self.suppressed_blocks = self.suppressed_blocks.saturating_add(1);
            }
            return None;
        }
        if self.pending_note_ons == 0 && self.pending_delivery_errors == 0 {
            return None;
        }
        let notice = MidiDiagnosticNotice {
            note_ons: std::mem::take(&mut self.pending_note_ons),
            total_note_ons: self.total_note_ons,
            delivery_errors: std::mem::take(&mut self.pending_delivery_errors),
            total_delivery_errors: self.total_delivery_errors,
            suppressed_blocks: std::mem::take(&mut self.suppressed_blocks),
        };
        self.cooldown_blocks = MIDI_DROP_REPORT_INTERVAL_BLOCKS;
        Some(notice)
    }
}

/// VST3 parameter flag bits (`ParameterInfo::ParameterFlags`).
const VST3_CAN_AUTOMATE: u32 = 1;
const VST3_READ_ONLY: u32 = 1 << 1;
const VST3_HIDDEN: u32 = 1 << 4;
const VST3_BYPASS: u32 = 1 << 16;

/// Parameter state of one VST3 worker: the list it announced and what it
/// last reported. VST3 values are already normalized.
struct Vst3Params {
    known: Arc<HashSet<u32>>,
    events: Vec<LiveParamEvent>,
    touched: HashMap<u32, f64>,
    refresh_pending: bool,
    report_in_flight: bool,
    last_report_request: Instant,
}

pub(crate) struct Vst3Reports {
    known: Arc<HashSet<u32>>,
    reported: crate::stream_params::Reported,
}

impl Vst3Params {
    /// Read the plug-in's parameters and send the list to the parent.
    fn announce(
        plugin: &vst3_host::Plugin,
        output: &mut impl Write,
    ) -> Result<(Self, Vst3Reports), String> {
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
        let known = Arc::new(list.iter().map(|(info, _)| info.id).collect());
        Ok((
            Self {
                known: Arc::clone(&known),
                events: Vec::with_capacity(daw_engine::plugin_params::LIVE_PARAM_CAPACITY),
                touched: HashMap::new(),
                refresh_pending: false,
                report_in_flight: false,
                last_report_request: Instant::now(),
            },
            Vst3Reports { known, reported },
        ))
    }

    fn apply(&mut self, processor: &mut LiveProcessor<'_>) -> Result<(), String> {
        // The last sample-offset edit supplies the fallback display value.
        self.events.sort_by_key(|event| event.offset);
        for event in self.events.drain(..) {
            if self.known.contains(&event.id) {
                processor
                    .set_parameter_at(event.id, event.value, i32::from(event.offset))
                    .map_err(|e| format!("VST3 parameter {}: {e}", event.id))?;
                self.touched.insert(event.id, event.value);
            }
        }
        Ok(())
    }

    fn request_report(&mut self, link: &mut AudioLink) {
        let due = self.refresh_pending
            || !self.touched.is_empty()
            || self.last_report_request.elapsed() >= FEEDBACK_PERIOD;
        if !self.report_in_flight && due {
            self.report_in_flight = true;
            self.last_report_request = Instant::now();
            link.send([MainJob::ParamReport {
                touched: self.touched.drain().collect(),
                refresh: std::mem::take(&mut self.refresh_pending),
            }]);
        }
    }
}

impl Vst3Reports {
    pub(crate) fn report(
        &mut self,
        plugin: &LiveControl,
        touched: Vec<(u32, f64)>,
        refresh: bool,
    ) -> Vec<PluginParamValue> {
        let mut moved: HashMap<u32, f64> = touched.into_iter().collect();
        moved.extend(plugin.get_parameter_changes());
        if refresh || plugin.take_parameter_values_changed() {
            for id in self.known.iter() {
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
        out
    }
}

pub fn run(
    plugin_path: &Path,
    rate: u32,
    state_path: Option<&Path>,
    class_id: Option<&str>,
) -> Result<(), String> {
    run_stream(plugin_path, rate, state_path, class_id, false, None)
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
    run_stream(plugin_path, rate, state_path, class_id, true, None)
}

pub fn run_shared(
    path: &Path,
    rate: u32,
    state: Option<&Path>,
    class: Option<&str>,
    instrument: bool,
) -> Result<(), String> {
    // SAFETY: the explicit shared CLI mode inherits the parent's ring/event fds.
    let shm =
        unsafe { ChildShm::attach(rate) }.ok_or("Invalid VST3 shared-memory descriptors/header")?;
    run_stream(path, rate, state, class, instrument, Some(shm))
}

fn run_stream(
    plugin_path: &Path,
    rate: u32,
    state_path: Option<&Path>,
    class_id: Option<&str>,
    instrument: bool,
    shm: Option<ChildShm>,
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
    // Aux input buses usually start inactive. Activate bus 1 while the
    // component is still inactive so the key reaches a real sidechain bus.
    // Plug-ins without one keep working with the main input alone.
    let sidechain_inputs = !instrument
        && plugin.audio_bus_layout().is_ok_and(|layout| {
            layout.inputs.len() >= 2
                && layout.inputs[0].active
                && layout.inputs[0].channel_count == 2
                && layout.inputs[1].channel_count == 2
        })
        && plugin
            .set_bus_active(MediaType::Audio, BusDirection::Input, 1, true)
            .is_ok()
        // Flat buffers map to active buses in index order. Require exactly
        // the two expected active buses so a plug-in with a different layout
        // runs unkeyed instead of silently miswiring the key channels.
        && plugin
            .audio_bus_layout()
            .is_ok_and(|layout| layout.inputs.iter().filter(|bus| bus.active).count() == 2);
    plugin
        .start_processing()
        .map_err(|e| format!("Start live VST3: {e}"))?;
    let timing = PluginTiming {
        latency: plugin.latency_samples(),
        tail: plugin.tail_samples(),
    };
    let (params, reports) = {
        let stdout = io::stdout();
        let mut output = stdout.lock();
        write_ready(&mut output, timing.latency, timing.tail, &plugin.info().uid)?;
        Vst3Params::announce(&plugin, &mut output)?
    };

    let result = plugin
        .with_live_split(|processor, control| {
            std::thread::scope(|scope| {
                let diagnostics = Arc::new(DiagnosticQueue::new());
                let reporter_diagnostics = Arc::clone(&diagnostics);
                // Detached reporter: stderr writes stay off the audio thread, and a deliberately
                // full/stalled stderr pipe can only block this best-effort reporter. Dropping the
                // handle detaches it, so worker shutdown never joins a blocked writer; process
                // exit terminates the reporter without delaying the clean exit code.
                let reporter = std::thread::Builder::new()
                    .name("rusty-vst3-diagnostics".into())
                    .spawn(move || report_midi_diagnostics(&reporter_diagnostics))
                    .map_err(|e| format!("Start VST3 diagnostic reporter: {e}"))?;
                drop(reporter);
                let (waker, wake_reader) = crate::worker_link::wake_pipe()?;
                let (requests, restart_rx) = mpsc::channel::<SuspendedLiveProcessor<'_>>();
                let (reactivated_tx, answers) = mpsc::channel();
                let mut restart = RestartAudio {
                    processor: Some(processor),
                    wake: waker.clone(),
                    requests,
                    answers,
                    timing,
                };
                let (mut link, main_link) = crate::worker_link::link(waker);
                let done = Arc::clone(&main_link.done);
                let audio = std::thread::Builder::new()
                    .name("rusty-vst3-audio".into())
                    .spawn_scoped(scope, move || {
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            audio_loop(
                                io::stdin().lock(),
                                io::stdout().lock(),
                                &mut restart,
                                &mut link,
                                AudioLoopConfig {
                                    params,
                                    rate,
                                    instrument,
                                    sidechain_inputs,
                                    diagnostics,
                                },
                                shm,
                            )
                        }));
                        done.store(true, Ordering::Release);
                        link.finish();
                        result.unwrap_or_else(|_| Err("VST3 audio thread panicked".into()))
                    })
                    .map_err(|e| format!("Start VST3 audio thread: {e}"))?;
                crate::vst3_editor::MainLoop::new(main_link, wake_reader).run(
                    control,
                    reports,
                    || {
                        if let Ok(mut suspended) = restart_rx.try_recv() {
                            let answer = suspended
                                .reactivate()
                                .map(|(latency, tail)| (suspended, PluginTiming { latency, tail }))
                                .map_err(|error| error.to_string());
                            let _ = reactivated_tx.send(answer);
                        }
                    },
                );
                audio
                    .join()
                    .map_err(|_| "VST3 audio thread panicked".to_string())?
            })
        })
        .map_err(|e| format!("Split live VST3: {e}"))?;
    plugin.stop_processing().map_err(|e| e.to_string())?;
    result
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

type Reactivated<'a> = Result<(SuspendedLiveProcessor<'a>, PluginTiming), String>;

struct RestartAudio<'a> {
    processor: Option<LiveProcessor<'a>>,
    wake: crate::worker_link::Waker,
    requests: mpsc::Sender<SuspendedLiveProcessor<'a>>,
    answers: mpsc::Receiver<Reactivated<'a>>,
    timing: PluginTiming,
}

impl RestartAudio<'_> {
    fn service(&mut self) -> Result<Option<PluginTiming>, String> {
        if !self
            .processor
            .as_ref()
            .expect("active VST3 processor")
            .take_latency_change()
        {
            return Ok(None);
        }
        let suspended = self
            .processor
            .take()
            .expect("active VST3 processor")
            .suspend_for_latency()
            .map_err(|e| e.to_string())?;
        self.requests
            .send(suspended)
            .map_err(|_| "VST3 restart main thread exited")?;
        self.wake.wake();
        let (reactivated, timing) = self
            .answers
            .recv_timeout(Duration::from_secs(5))
            .map_err(|e| format!("VST3 latency restart did not complete: {e}"))??;
        self.processor = Some(reactivated.resume().map_err(|e| e.to_string())?);
        Ok((std::mem::replace(&mut self.timing, timing) != timing).then_some(timing))
    }
}

struct AudioLoopConfig {
    params: Vst3Params,
    rate: u32,
    instrument: bool,
    sidechain_inputs: bool,
    diagnostics: Arc<DiagnosticQueue>,
}

/// What the next block is told about the song.
fn set_transport(
    processor: &mut LiveProcessor<'_>,
    transport: &PluginTransport,
) -> Result<(), String> {
    processor
        .set_transport(
            TransportPosition {
                samples: transport.project_frame.min(i64::MAX as u64) as i64,
                quarter_notes: transport.song_pos_beats,
            },
            transport.tempo,
            i32::from(transport.time_signature_numerator),
            i32::from(transport.time_signature_denominator),
            transport.playing(),
        )
        .map_err(|e| format!("Set VST3 transport: {e}"))?;
    processor
        .set_transport_context(LiveTransportContext {
            bar_start_quarters: transport.bar_start_beats,
            cycle_quarters: transport
                .loop_active()
                .then_some((transport.loop_start_beats, transport.loop_end_beats)),
            recording: transport.recording(),
        })
        .map_err(|e| format!("Set VST3 transport context: {e}"))
}

fn audio_loop(
    mut input: impl Read + AsFd,
    mut output: impl Write,
    restart: &mut RestartAudio<'_>,
    link: &mut AudioLink,
    config: AudioLoopConfig,
    mut shm: Option<ChildShm>,
) -> Result<(), String> {
    let AudioLoopConfig {
        mut params,
        rate,
        instrument,
        sidechain_inputs,
        diagnostics,
    } = config;
    crate::worker_link::raise_for_playback(shm.is_some());
    let inputs = if instrument {
        0
    } else if sidechain_inputs {
        4
    } else {
        2
    };
    let mut buffers = AudioBuffers::new(inputs, 2, BLOCK, f64::from(rate));
    let mut idle = crate::idle_block::IdleBlocks::default();
    let mut last_transport = PluginTransport::default();
    let mut audio = [0u8; BYTES];
    let mut key_audio = [0u8; BYTES];
    let mut notes = [0u8; LIVE_MIDI_PACKET_BYTES];
    let mut midi_events = [LiveMidiEvent::default(); LIVE_MIDI_CAPACITY];
    let mut midi_voice_admissions = [true; LIVE_MIDI_CAPACITY];
    let mut midi_diagnostics = DeferredMidiDiagnostics::default();
    let mut held = [[0_u32; 128]; 16];
    let mut sustained = [false; 16];
    let mut reply = Vec::with_capacity(BYTES + 64);
    loop {
        let shared_mode = shm.is_some();
        let mut shared_job = None;
        let (opcode, transport) = if let Some(ring) = shm.as_mut() {
            match ring.wait_ready_with_control(input.as_fd()) {
                ChildWake::Closed => break,
                ChildWake::Control => {
                    let mut opcode = [0];
                    if !read_block(&mut input, &mut opcode, "control opcode")? {
                        break;
                    }
                    if opcode[0] & OPCODE_CONTROL == 0 {
                        return Err("Audio packet on shared control pipe".into());
                    }
                    (opcode[0], None)
                }
                ChildWake::Audio => {
                    let Some(seq) = ring.newest_ready() else {
                        continue;
                    };
                    ring.resolve_skipped_before(seq);
                    let Some(job) = ring.begin(seq) else {
                        continue;
                    };
                    let Some(transport) = job.transport() else {
                        continue;
                    };
                    let flags = job.input_flags();
                    for (i, frame) in job.input_frames().iter().enumerate() {
                        audio[i * 8..i * 8 + 4].copy_from_slice(&frame.left.to_le_bytes());
                        audio[i * 8 + 4..i * 8 + 8].copy_from_slice(&frame.right.to_le_bytes());
                    }
                    for (i, frame) in job.input_sidechain_frames().iter().enumerate() {
                        key_audio[i * 8..i * 8 + 4].copy_from_slice(&frame.left.to_le_bytes());
                        key_audio[i * 8 + 4..i * 8 + 8].copy_from_slice(&frame.right.to_le_bytes());
                    }
                    notes = job.midi_packet();
                    let packet = job.param_packet();
                    params.events.clear();
                    for chunk in packet[1..]
                        .chunks_exact(daw_engine::plugin_params::LIVE_PARAM_EVENT_BYTES)
                        .take(usize::from(packet[0]))
                    {
                        params.events.push(LiveParamEvent::from_wire(
                            chunk.try_into().expect("fixed parameter record"),
                        )?);
                    }
                    shared_job = Some(job);
                    (
                        (if flags & FLAG_WANT_STATE != 0 { 1 } else { 0 })
                            | (if flags & FLAG_WANT_REFRESH != 0 {
                                OPCODE_REFRESH
                            } else {
                                0
                            }),
                        Some(transport),
                    )
                }
            }
        } else {
            let mut opcode = [0u8; 1];
            if !read_block(&mut input, &mut opcode, "opcode")? {
                break;
            }
            let transport = if opcode[0] & OPCODE_CONTROL == 0 {
                let transport = PluginTransport::read_from(&mut input)?;
                if !read_block(&mut input, &mut audio, "audio")? {
                    break;
                }
                if opcode[0] & OPCODE_SIDECHAIN != 0 {
                    if !read_block(&mut input, &mut key_audio, "sidechain")? {
                        break;
                    }
                } else {
                    // An untagged block must never replay the previous key.
                    key_audio.fill(0);
                }
                if instrument {
                    input.read_exact(&mut notes).map_err(|e| e.to_string())?;
                }
                crate::stream_params::read_events(opcode[0], &mut input, &mut params.events)?;
                Some(transport)
            } else {
                None
            };
            (opcode[0], transport)
        };
        let control = opcode & OPCODE_CONTROL != 0;
        let command = if opcode & OPCODE_COMMAND != 0 {
            Some(EditorCommand::read(&mut input)?)
        } else {
            None
        };
        if opcode & 1 != 0 {
            idle.save_asked();
        }
        let mut owed = false;
        params.refresh_pending |= opcode & OPCODE_REFRESH != 0;
        let mut status = if control { STATUS_CONTROL } else { 0 };
        let audio_block = transport.is_some();
        let mut timing = None;
        if let Some(transport) = transport {
            idle.played();
            timing = restart.service()?;
            let processor = restart.processor.as_mut().expect("active VST3 processor");
            set_transport(processor, &transport)?;
            last_transport = transport;
            params.apply(processor)?;
            buffers.clear();
            if instrument {
                // Validate the whole packet before queueing any event. Voice admissions are
                // resolved first so the raw event-budget preflight counts only admitted events
                // and the actual panic expansions they produce (an over-budget NoteOn omitted
                // before a Panic must not count against the panic's 4096 release slots).
                let count = LiveMidiEvent::decode_packet_into(&notes, &mut midi_events)?;
                let remaining_voices =
                    processor
                        .remaining_midi_voice_capacity()
                        .unwrap_or_else(|| {
                            LIVE_MIDI_VOICE_BUDGET.saturating_sub(
                                held.iter()
                                    .flatten()
                                    .map(|&count| count as usize)
                                    .sum::<usize>(),
                            )
                        });
                check_midi_voice_budget(
                    &midi_events[..count],
                    &held,
                    remaining_voices,
                    &mut midi_voice_admissions[..count],
                )?;
                check_midi_event_budget_admitted(
                    &midi_events[..count],
                    &held,
                    &sustained,
                    Some(&midi_voice_admissions[..count]),
                    processor.remaining_input_event_capacity(),
                )?;
                let mut dropped_note_ons = 0u64;
                for (event, admitted) in midi_events[..count]
                    .iter()
                    .zip(&midi_voice_admissions[..count])
                {
                    if !*admitted {
                        dropped_note_ons = dropped_note_ons.saturating_add(1);
                        continue;
                    }
                    if deliver_midi(*event, &mut held, &mut sustained, |message, offset| {
                        processor
                            .send_midi_event_at(message, offset)
                            .map_err(|_| "VST3 instrument MIDI delivery rejected")
                    })
                    .is_err()
                    {
                        // If the host refuses an event (for example an unexpected queue
                        // contraction), stop this packet at the accepted prefix; deliver_midi
                        // commits accounting only after accepted sends, so worker state stays
                        // coherent and later release packets/stream liveness continue.
                        midi_diagnostics.record_delivery_error();
                        break;
                    }
                }
                midi_diagnostics.record_note_ons(dropped_note_ons);
            } else {
                for (channel, samples) in buffers.inputs.iter_mut().enumerate() {
                    // Flat channel order is active buses in VST3 bus order:
                    // main L/R first, then the activated aux/sidechain L/R.
                    let (source, index) = if channel < 2 {
                        (&audio, channel)
                    } else {
                        (&key_audio, channel - 2)
                    };
                    for (i, dest) in samples.iter_mut().enumerate().take(BLOCK) {
                        let start = (i * 2 + index) * 4;
                        let sample = f32::from_le_bytes(
                            source[start..start + 4].try_into().expect("float sample"),
                        );
                        *dest = if sample.is_finite() { sample } else { 0.0 };
                    }
                }
            }
            processor
                .process(&mut buffers)
                .map_err(|e| format!("Process live VST3 audio: {e}"))?;
            idle.played();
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
        } else if let Some(processor) = restart.processor.as_mut()
            && processor.has_editor_edits()
        {
            // The stream is parked, and the processor learns of a knob turned
            // in the plug-in's window only in a block. See `idle_block`. Some
            // plug-ins ignore a block without samples, which would lose the
            // value, so it is a whole one: silence in, no events, the
            // transport stopped where it was, and the output thrown away.
            owed = !idle.due();
            if !owed {
                let stopped = PluginTransport {
                    flags: 0,
                    ..last_transport
                };
                set_transport(processor, &stopped)?;
                buffers.clear();
                processor
                    .process(&mut buffers)
                    .map_err(|e| format!("Live VST3 block without a stream: {e}"))?;
            }
        }

        if idle.save_now(owed) {
            link.send([MainJob::SaveState]);
        }
        let collected = link.collect();
        if collected.report_received {
            params.report_in_flight = false;
        }
        params.request_report(link);
        reply.clear();
        reply.push(0);
        if let Some(mut job) = shared_job.take() {
            let mut frames = [daw_engine::graph::StereoFrame::ZERO; BLOCK];
            for (i, frame) in frames.iter_mut().enumerate() {
                frame.left = f32::from_le_bytes(audio[i * 8..i * 8 + 4].try_into().unwrap());
                frame.right = f32::from_le_bytes(audio[i * 8 + 4..i * 8 + 8].try_into().unwrap());
            }
            job.output(&frames);
            let mut flags = 0;
            if timing.is_some() {
                flags |= PluginTiming::SHM_FLAG;
            }
            if collected.state.is_some() {
                flags |= FLAG_STATE_REPLY;
            }
            if !collected.report.is_empty() {
                flags |= FLAG_PARAMS_REPORT;
            }
            if !collected.notices.is_empty() {
                flags |= FLAG_EDITOR_NOTICES;
            }
            if !job.finish(flags) {
                break;
            }
            reply.clear();
        } else if !control {
            reply.extend_from_slice(&audio);
        }
        let shared_audio = shared_mode && !control;
        if let Some(timing) = timing {
            status |= PluginTiming::STATUS;
            reply.extend_from_slice(&timing.encode());
        }
        let report = crate::stream_params::report_bytes(&collected.report);
        if report.is_some() {
            status |= crate::stream_params::STATUS;
        }
        if shared_audio && let Some(report) = &report {
            reply.extend_from_slice(report);
        }
        match collected.state {
            Some(Ok(part)) => {
                status |= STATE_SAVED;
                if shared_audio {
                    reply.push(STATE_SAVED_MARKER);
                }
                reply.extend_from_slice(&part);
            }
            Some(Err(_)) => {
                status |= STATE_FAILED;
                if shared_audio {
                    reply.push(STATE_FAILED_MARKER);
                }
            }
            None => {}
        }
        if !shared_audio && let Some(report) = &report {
            reply.extend_from_slice(report);
        }
        if !collected.notices.is_empty() {
            status |= STATUS_NOTICES;
            encode_notices(&collected.notices, &mut reply);
        }
        if !shared_audio {
            reply[0] = status;
        }
        output
            .write_all(&reply)
            .map_err(|e| format!("Write live VST3 reply: {e}"))?;
        output
            .flush()
            .map_err(|e| format!("Flush VST3 audio: {e}"))?;
        if let Some(command) = command {
            link.send([MainJob::Editor(command)]);
        }
        if audio_block && let Some(notice) = midi_diagnostics.finish_block() {
            // The audio reply and editor wakeup are already delivered. Publishing touches only
            // preallocated slot atomics; a full queue drops this snapshot without blocking.
            let _ = diagnostics.publish(notice);
        }
    }
    Ok(())
}

/// Report every audio class of a bundle, one line each.
pub fn inspect(plugin_path: &Path) -> Result<(), String> {
    let classes =
        vst3_host::list_audio_classes(plugin_path).map_err(|e| format!("Load VST3: {e}"))?;
    // Listing creates nothing. Loading the default class as well means a bundle
    // that crashes or fails on load is caught here, where one failure blocks it.
    let mut host = Vst3Host::builder()
        .sample_rate(48_000.0)
        .block_size(BLOCK)
        .input_channels(2)
        .output_channels(2)
        .build()
        .map_err(|e| format!("Construct VST3 host: {e}"))?;
    drop(
        host.load_plugin(plugin_path)
            .map_err(|e| format!("Load VST3: {e}"))?,
    );
    // One line per class, tab-separated, so plug-in text must hold neither.
    let field = |text: &str| text.replace(|c: char| c.is_control(), " ");
    let mut output = std::io::stdout().lock();
    for class in classes {
        writeln!(
            output,
            "format=vst3\tname={}\tvendor={}\tversion={}\tcategory={}\tuid={}",
            field(&class.name),
            field(&class.vendor),
            field(&class.version),
            field(&class.category),
            class.uid,
        )
        .map_err(|e| format!("Report VST3 classes: {e}"))?;
    }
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

/// Count the exact events a block will queue, including panic releases from
/// earlier held notes, without mutating the live accounting. A bounded queue
/// must reject an oversized block before any release is dropped. Held-note
/// counts are truthful across packets; admission is bounded by the actual
/// event-list capacity, not by an arbitrary per-pitch cap.
fn required_midi_events_with_admissions(
    events: &[LiveMidiEvent],
    held: &[[u32; 128]; 16],
    sustained: &[bool; 16],
    admissions: Option<&[bool]>,
) -> Result<usize, String> {
    if admissions.is_some_and(|admissions| admissions.len() != events.len()) {
        return Err("VST3 MIDI admission buffer length mismatch".into());
    }
    let mut held = *held;
    let mut sustained = *sustained;
    let mut required = 0usize;
    let mut add = |count: usize| -> Result<(), String> {
        required = required
            .checked_add(count)
            .ok_or_else(|| "VST3 MIDI event count overflow".to_string())?;
        Ok(())
    };
    for (index, event) in events.iter().enumerate() {
        if admissions.is_some_and(|admissions| !admissions[index]) {
            // Omitted over-budget NoteOns neither consume an event slot nor add a held voice
            // for a later panic expansion.
            continue;
        }
        let channel = usize::from(event.channel);
        if channel >= 16 {
            return Err("Invalid VST3 MIDI channel".into());
        }
        match event.message() {
            LiveMidiMessage::Panic | LiveMidiMessage::ChannelPanic => {
                for (target, notes) in held.iter_mut().enumerate() {
                    if event.message() == LiveMidiMessage::ChannelPanic && target != channel {
                        continue;
                    }
                    // Sustain/controller releases route through IMidiMapping's
                    // parameter queue, not the IEventList. Keep the state
                    // transition for delivery, but charge no event slot.
                    sustained[target] = false;
                    for count in notes.iter_mut() {
                        let taken = usize::try_from(std::mem::take(count))
                            .map_err(|_| "VST3 held-note count overflow".to_string())?;
                        add(taken)?;
                    }
                }
            }
            LiveMidiMessage::NoteOn(note, velocity) => {
                add(1)?;
                if usize::from(note) >= 128 {
                    return Err("Invalid VST3 MIDI note".into());
                }
                let count = &mut held[channel][usize::from(note)];
                if velocity == 0 {
                    // A zero-velocity note-on is the MIDI note-off alias and
                    // the VST3 host delivers it as kNoteOffEvent.
                    *count = count.saturating_sub(1);
                } else {
                    *count = (*count).checked_add(1).ok_or_else(|| {
                        "VST3 MIDI capacity exceeded: held-note count overflow".to_string()
                    })?;
                }
            }
            LiveMidiMessage::NoteOff(note) => {
                add(1)?;
                if usize::from(note) >= 128 {
                    return Err("Invalid VST3 MIDI note".into());
                }
                let count = &mut held[channel][usize::from(note)];
                *count = count.saturating_sub(1);
            }
            LiveMidiMessage::Sustain(value) => {
                // Controller messages route through the parameter queue and
                // consume no IEventList slot.
                sustained[channel] = value >= 64;
            }
            LiveMidiMessage::ControlChange(controller, value) => {
                if controller == 64 {
                    sustained[channel] = value >= 64;
                }
            }
            LiveMidiMessage::PitchBend(_) | LiveMidiMessage::ChannelPressure(_) => {}
            LiveMidiMessage::PolyPressure(_, _) => add(1)?,
        }
    }
    Ok(required)
}

#[cfg(test)]
fn required_midi_events(
    events: &[LiveMidiEvent],
    held: &[[u32; 128]; 16],
    sustained: &[bool; 16],
) -> Result<usize, String> {
    required_midi_events_with_admissions(events, held, sustained, None)
}

fn check_midi_event_budget_admitted(
    events: &[LiveMidiEvent],
    held: &[[u32; 128]; 16],
    sustained: &[bool; 16],
    admissions: Option<&[bool]>,
    capacity: usize,
) -> Result<(), String> {
    let required = required_midi_events_with_admissions(events, held, sustained, admissions)?;
    if required > capacity {
        return Err(format!(
            "VST3 MIDI capacity exceeded: block expands to {required} events; input queue has {capacity} slots"
        ));
    }
    Ok(())
}

#[cfg(test)]
fn check_midi_event_budget(
    events: &[LiveMidiEvent],
    held: &[[u32; 128]; 16],
    sustained: &[bool; 16],
    capacity: usize,
) -> Result<(), String> {
    check_midi_event_budget_admitted(events, held, sustained, None, capacity)
}

/// Simulate one packet's sequential voice admissions/releases against the host's cross-block
/// remaining release capacity without mutating the live `held` accounting. Starting from the
/// combined ordinary/exact/pending remainder, each admitted NoteOn consumes one slot, each
/// NoteOff (or zero-velocity alias) frees one slot only when a held voice actually exists, and
/// panic releases free all held voices they cover. Over-budget NoteOns are marked for omission
/// without preventing later releases in the packet from reaching the plug-in.
fn check_midi_voice_budget(
    events: &[LiveMidiEvent],
    held: &[[u32; 128]; 16],
    remaining_voice_capacity: usize,
    admissions: &mut [bool],
) -> Result<(), String> {
    if admissions.len() != events.len() {
        return Err("VST3 MIDI admission buffer length mismatch".into());
    }
    let mut live_held = *held;
    let mut remaining = remaining_voice_capacity;
    for (event, admitted) in events.iter().zip(admissions) {
        *admitted = true;
        let channel = usize::from(event.channel);
        if channel >= 16 {
            return Err("Invalid VST3 MIDI channel".into());
        }
        match event.message() {
            LiveMidiMessage::Panic | LiveMidiMessage::ChannelPanic => {
                let channel_panic = event.message() == LiveMidiMessage::ChannelPanic;
                for (target, notes) in live_held.iter_mut().enumerate() {
                    if channel_panic && target != channel {
                        continue;
                    }
                    for count in notes.iter_mut() {
                        let released = usize::try_from(std::mem::take(count))
                            .map_err(|_| "VST3 held-note count overflow".to_string())?;
                        remaining = remaining
                            .checked_add(released)
                            .ok_or_else(|| "VST3 MIDI voice count overflow".to_string())?;
                    }
                }
            }
            LiveMidiMessage::NoteOn(note, velocity) => {
                if usize::from(note) >= 128 {
                    return Err("Invalid VST3 MIDI note".into());
                }
                let count = &mut live_held[channel][usize::from(note)];
                if velocity == 0 {
                    if *count > 0 {
                        *count -= 1;
                        remaining = remaining.saturating_add(1);
                    }
                } else if remaining == 0 {
                    *admitted = false;
                } else {
                    remaining -= 1;
                    *count = (*count).checked_add(1).ok_or_else(|| {
                        "VST3 MIDI capacity exceeded: held-note count overflow".to_string()
                    })?;
                }
            }
            LiveMidiMessage::NoteOff(note) => {
                if usize::from(note) >= 128 {
                    return Err("Invalid VST3 MIDI note".into());
                }
                let count = &mut live_held[channel][usize::from(note)];
                if *count > 0 {
                    *count -= 1;
                    remaining = remaining.saturating_add(1);
                }
            }
            LiveMidiMessage::Sustain(_)
            | LiveMidiMessage::ControlChange(_, _)
            | LiveMidiMessage::PitchBend(_)
            | LiveMidiMessage::ChannelPressure(_)
            | LiveMidiMessage::PolyPressure(_, _) => {}
        }
    }
    Ok(())
}

fn deliver_midi(
    event: LiveMidiEvent,
    held: &mut [[u32; 128]; 16],
    sustained: &mut [bool; 16],
    mut send: impl FnMut(MidiEvent, i32) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let index = usize::from(event.channel);
    let channel = MidiChannel::from_index(event.channel).ok_or("Invalid VST3 MIDI channel")?;
    let mut send = |message| send(message, i32::from(event.offset));
    let message = match event.message() {
        LiveMidiMessage::NoteOn(note, velocity) => {
            if velocity == 0 {
                // Normalize the MIDI zero-velocity note-on alias to an explicit
                // note-off consistently with the VST3 host's own conversion.
                let message = MidiEvent::NoteOff {
                    channel,
                    note,
                    velocity: 0,
                };
                send(message)?;
                let count = &mut held[index][usize::from(note)];
                *count = count.saturating_sub(1);
                return Ok(());
            }
            let count = held[index][usize::from(note)]
                .checked_add(1)
                .ok_or("VST3 MIDI capacity exceeded: held-note count overflow")?;
            let message = MidiEvent::NoteOn {
                channel,
                note,
                velocity,
            };
            send(message)?;
            held[index][usize::from(note)] = count;
            return Ok(());
        }
        LiveMidiMessage::NoteOff(note) => {
            let message = MidiEvent::NoteOff {
                channel,
                note,
                velocity: 0,
            };
            send(message)?;
            let count = &mut held[index][usize::from(note)];
            *count = count.saturating_sub(1);
            return Ok(());
        }
        LiveMidiMessage::Sustain(value) => {
            let message = MidiEvent::ControlChange {
                channel,
                controller: 64,
                value,
            };
            send(message)?;
            sustained[index] = value >= 64;
            return Ok(());
        }
        LiveMidiMessage::PitchBend(value) => MidiEvent::PitchBend { channel, value },
        LiveMidiMessage::ControlChange(controller, value) => {
            let message = MidiEvent::ControlChange {
                channel,
                controller,
                value,
            };
            send(message)?;
            if controller == 64 {
                sustained[index] = value >= 64;
            }
            return Ok(());
        }
        LiveMidiMessage::PolyPressure(note, pressure) => MidiEvent::PolyAftertouch {
            channel,
            note,
            pressure,
        },
        LiveMidiMessage::ChannelPressure(pressure) => {
            MidiEvent::ChannelAftertouch { channel, pressure }
        }
        panic @ (LiveMidiMessage::Panic | LiveMidiMessage::ChannelPanic) => {
            for (i, notes) in held.iter_mut().enumerate() {
                if panic == LiveMidiMessage::ChannelPanic && i != index {
                    continue;
                }
                let channel = MidiChannel::from_index(i as u8).expect("16 MIDI channels");
                if sustained[i] {
                    send(MidiEvent::ControlChange {
                        channel,
                        controller: 64,
                        value: 0,
                    })?;
                    sustained[i] = false;
                }
                for (note, count) in notes.iter_mut().enumerate() {
                    while *count > 0 {
                        send(MidiEvent::NoteOff {
                            channel,
                            note: note as u8,
                            velocity: 0,
                        })?;
                        *count -= 1;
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

pub(crate) fn load_live_plugin(
    host: &mut Vst3Host,
    path: &Path,
    class_id: Option<&str>,
) -> Result<vst3_host::Plugin, String> {
    let plugin = match class_id {
        Some(class) => host.load_plugin_class(path, class),
        None => host.load_plugin(path),
    }
    .map_err(|e| format!("Load VST3: {e}"))?;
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
    let ready = encode_worker_ready(PluginTiming { latency, tail });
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
    fn forwards_vst3_expression_and_releases_sustain_on_panic() {
        let mut held = [[0; 128]; 16];
        let mut sustained = [false; 16];
        let mut sent = Vec::new();
        for (offset, note, velocity, kind) in [
            (1, 60, 80, 1),
            (3, 64, 127, 3),
            (16, 0, 65, 4),
            (27, 60, 93, 8),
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
                    MidiEvent::PolyAftertouch {
                        channel,
                        note: 60,
                        pressure: 93
                    },
                    27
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
    fn tracks_same_pitch_notes_across_packets_without_a_per_note_cap() {
        let note_on = LiveMidiEvent {
            offset: 0,
            note: 60,
            velocity: 100,
            channel: 0,
            kind: 1,
        };
        let panic = LiveMidiEvent {
            offset: 0,
            note: 0,
            velocity: 0,
            channel: 0,
            kind: 2,
        };
        let mut live_held = [[0_u32; 128]; 16];
        let mut live_sustained = [false; 16];
        let mut delivered = Vec::new();

        let first_packet = vec![note_on; 255];
        assert_eq!(
            required_midi_events(&first_packet, &live_held, &live_sustained).unwrap(),
            255
        );
        for event in &first_packet {
            deliver_midi(*event, &mut live_held, &mut live_sustained, |message, _| {
                delivered.push(message);
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(live_held[0][60], 255);
        assert_eq!(delivered.len(), 255);

        // A second packet may hold a 256th same-pitch voice; panic then needs
        // 256 releases + the second packet's note-on = 257 event-list slots.
        let second_packet = [note_on, panic];
        assert_eq!(
            required_midi_events(&second_packet, &live_held, &live_sustained).unwrap(),
            257
        );
        let budget_error =
            check_midi_event_budget(&second_packet, &live_held, &live_sustained, 256).unwrap_err();
        assert!(
            budget_error.contains("expands to 257 events"),
            "{budget_error}"
        );
        check_midi_event_budget(&second_packet, &live_held, &live_sustained, 257).unwrap();
        for event in &second_packet {
            deliver_midi(*event, &mut live_held, &mut live_sustained, |message, _| {
                delivered.push(message);
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(live_held[0][60], 0);
        assert_eq!(delivered.len(), 255 + 1 + 256);
        assert!(delivered[..255].iter().all(|message| matches!(
            message,
            MidiEvent::NoteOn {
                channel: MidiChannel::Ch1,
                note: 60,
                velocity: 100
            }
        )));
        assert!(matches!(
            delivered[255],
            MidiEvent::NoteOn {
                channel: MidiChannel::Ch1,
                note: 60,
                velocity: 100
            }
        ));
        assert!(delivered[256..].iter().all(|message| matches!(
            message,
            MidiEvent::NoteOff {
                channel: MidiChannel::Ch1,
                note: 60,
                velocity: 0
            }
        )));
    }

    #[test]
    fn held_release_budget_fails_closed_only_above_event_list_capacity() {
        let mut held = [[0_u32; 128]; 16];
        held[0][60] = 4096;
        let sustained = [false; 16];
        let panic = LiveMidiEvent {
            offset: 0,
            note: 0,
            velocity: 0,
            channel: 0,
            kind: 2,
        };
        let tail = LiveMidiEvent {
            offset: 64,
            note: 60,
            velocity: 100,
            channel: 0,
            kind: 1,
        };

        assert_eq!(
            required_midi_events(&[panic], &held, &sustained).unwrap(),
            4096
        );
        check_midi_event_budget(&[panic], &held, &sustained, 4096).unwrap();
        assert_eq!(
            required_midi_events(&[panic, tail], &held, &sustained).unwrap(),
            4097
        );
        let error = check_midi_event_budget(&[panic, tail], &held, &sustained, 4096).unwrap_err();
        assert!(error.contains("expands to 4097 events"), "{error}");
        check_midi_event_budget(&[panic, tail], &held, &sustained, 4097).unwrap();

        let mut live_held = held;
        let mut live_sustained = sustained;
        let mut released = 0usize;
        deliver_midi(panic, &mut live_held, &mut live_sustained, |message, _| {
            assert!(matches!(
                message,
                MidiEvent::NoteOff {
                    channel: MidiChannel::Ch1,
                    note: 60,
                    velocity: 0
                }
            ));
            released += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(released, 4096);
        assert_eq!(live_held[0][60], 0);
    }

    #[test]
    fn preflight_rejects_3984_held_note_overflow_before_clearing_accounting() {
        let mut held = [[0_u32; 128]; 16];
        let mut slots = 0;
        'fill: for notes in held.iter_mut() {
            for count in notes.iter_mut() {
                if slots == 249 {
                    break 'fill;
                }
                *count = 16;
                slots += 1;
            }
        }
        assert_eq!(slots, 249);
        assert_eq!(
            held.iter().flatten().copied().sum::<u32>(),
            3984,
            "fixture must hold 3984 note-ons"
        );
        let sustained = [false; 16];
        let panic = LiveMidiEvent {
            offset: 0,
            note: 0,
            velocity: 0,
            channel: 0,
            kind: 2,
        };
        let note = LiveMidiEvent {
            offset: 64,
            note: 60,
            velocity: 100,
            channel: 0,
            kind: 1,
        };
        for (pressures, before_panic, fits) in
            [(111, false, true), (111, true, true), (112, false, false)]
        {
            let mut events = Vec::new();
            let pressure = |index: usize| LiveMidiEvent {
                offset: (1 + (index % 120)) as u8,
                note: 60,
                velocity: 100,
                channel: 0,
                kind: 8,
            };
            if before_panic {
                events.extend((0..pressures).map(pressure));
                events.push(panic);
            } else {
                events.push(panic);
                events.extend((0..pressures).map(pressure));
            }
            events.push(note);
            assert_eq!(
                required_midi_events(&events, &held, &sustained).unwrap(),
                3984 + pressures + 1
            );
            let checked = check_midi_event_budget(&events, &held, &sustained, 4096);
            assert_eq!(
                checked.is_ok(),
                fits,
                "pressures={pressures} before={before_panic}"
            );
            if !fits {
                assert!(
                    checked.unwrap_err().contains("expands to 4097 events"),
                    "explicit bounded failure must name the expansion"
                );
            }
        }
    }

    #[test]
    fn preflight_count_matches_delivery_order_for_pressure_sustain_and_panic() {
        let events = [
            LiveMidiEvent {
                offset: 1,
                note: 60,
                velocity: 100,
                channel: 1,
                kind: 1,
            },
            LiveMidiEvent {
                offset: 2,
                note: 60,
                velocity: 101,
                channel: 2,
                kind: 1,
            },
            LiveMidiEvent {
                offset: 3,
                note: 60,
                velocity: 90,
                channel: 1,
                kind: 8,
            },
            LiveMidiEvent {
                offset: 4,
                note: 0,
                velocity: 127,
                channel: 0,
                kind: 3,
            },
            LiveMidiEvent {
                offset: 10,
                note: 0,
                velocity: 0,
                channel: 0,
                kind: 2,
            },
            LiveMidiEvent {
                offset: 20,
                note: 64,
                velocity: 77,
                channel: 3,
                kind: 1,
            },
        ];
        let held = [[0_u32; 128]; 16];
        let sustained = [false; 16];
        let required = required_midi_events(&events, &held, &sustained).unwrap();
        let mut live_held = held;
        let mut live_sustained = sustained;
        let mut delivered = Vec::new();
        for event in events {
            deliver_midi(
                event,
                &mut live_held,
                &mut live_sustained,
                |message, offset| {
                    delivered.push((message, offset));
                    Ok(())
                },
            )
            .unwrap();
        }
        assert_eq!(required, 6);
        let input_event_calls = delivered
            .iter()
            .filter(|(message, _)| {
                matches!(
                    message,
                    MidiEvent::NoteOn { .. }
                        | MidiEvent::NoteOff { .. }
                        | MidiEvent::PolyAftertouch { .. }
                )
            })
            .count();
        assert_eq!(input_event_calls, required);
        assert_eq!(delivered.len(), 8);
        let ch1 = MidiChannel::from_index(1).unwrap();
        let ch2 = MidiChannel::from_index(2).unwrap();
        let ch3 = MidiChannel::from_index(3).unwrap();
        let ch0 = MidiChannel::from_index(0).unwrap();
        assert_eq!(
            delivered[0],
            (
                MidiEvent::NoteOn {
                    channel: ch1,
                    note: 60,
                    velocity: 100
                },
                1
            )
        );
        assert_eq!(
            delivered[1],
            (
                MidiEvent::NoteOn {
                    channel: ch2,
                    note: 60,
                    velocity: 101
                },
                2
            )
        );
        assert_eq!(
            delivered[2],
            (
                MidiEvent::PolyAftertouch {
                    channel: ch1,
                    note: 60,
                    pressure: 90
                },
                3
            )
        );
        assert_eq!(
            delivered[3],
            (
                MidiEvent::ControlChange {
                    channel: ch0,
                    controller: 64,
                    value: 127
                },
                4
            )
        );
        // The sustain release and both held-note releases precede the later note.
        assert_eq!(
            delivered[4],
            (
                MidiEvent::ControlChange {
                    channel: ch0,
                    controller: 64,
                    value: 0
                },
                10
            )
        );
        assert_eq!(
            delivered[5],
            (
                MidiEvent::NoteOff {
                    channel: ch1,
                    note: 60,
                    velocity: 0
                },
                10
            )
        );
        assert_eq!(
            delivered[6],
            (
                MidiEvent::NoteOff {
                    channel: ch2,
                    note: 60,
                    velocity: 0
                },
                10
            )
        );
        assert_eq!(
            delivered[7],
            (
                MidiEvent::NoteOn {
                    channel: ch3,
                    note: 64,
                    velocity: 77
                },
                20
            )
        );
    }

    #[test]
    fn controller_and_sustain_traffic_consumes_no_event_list_budget() {
        let mut held = [[0_u32; 128]; 16];
        let mut slots = 0;
        'fill: for notes in held.iter_mut() {
            for count in notes.iter_mut() {
                if slots == 249 {
                    break 'fill;
                }
                *count = 16;
                slots += 1;
            }
        }
        assert_eq!(slots, 249);
        let mut sustained = [false; 16];
        sustained[0] = true;

        let panic = LiveMidiEvent {
            offset: 0,
            note: 0,
            velocity: 0,
            channel: 0,
            kind: 2,
        };
        let mapped_cc = |index: usize| LiveMidiEvent {
            offset: 10,
            note: 1,
            velocity: 100,
            channel: (index % 16) as u8,
            kind: 6,
        };
        let unmapped_cc = LiveMidiEvent {
            offset: 20,
            note: 2,
            velocity: 64,
            channel: 0,
            kind: 6,
        };
        let tail = LiveMidiEvent {
            offset: 64,
            note: 60,
            velocity: 100,
            channel: 0,
            kind: 1,
        };
        let mut events = vec![panic];
        events.extend((0..112).map(mapped_cc));
        events.extend(std::iter::repeat_n(unmapped_cc, 8));
        events.push(tail);

        assert_eq!(
            required_midi_events(&events, &held, &sustained).unwrap(),
            3984 + 1,
            "IEventList needs only panic releases and the trailing note"
        );
        assert!(check_midi_event_budget(&events, &held, &sustained, 4096).is_ok());

        let mut live_held = held;
        let mut live_sustained = sustained;
        let mut delivered = Vec::new();
        for event in events {
            deliver_midi(
                event,
                &mut live_held,
                &mut live_sustained,
                |message, offset| {
                    delivered.push((message, offset));
                    Ok(())
                },
            )
            .unwrap();
        }
        assert_eq!(
            delivered
                .iter()
                .filter(|(message, _)| matches!(
                    message,
                    MidiEvent::NoteOn { .. }
                        | MidiEvent::NoteOff { .. }
                        | MidiEvent::PolyAftertouch { .. }
                ))
                .count(),
            3985
        );
        assert_eq!(
            delivered[0],
            (
                MidiEvent::ControlChange {
                    channel: MidiChannel::from_index(0).unwrap(),
                    controller: 64,
                    value: 0,
                },
                0
            ),
            "panic-generated sustain release remains ordered first"
        );
        assert_eq!(
            delivered
                .iter()
                .filter(|(message, _)| matches!(
                    message,
                    MidiEvent::ControlChange { controller: 1, .. }
                ))
                .count(),
            112
        );
        assert_eq!(
            delivered
                .iter()
                .filter(|(message, _)| matches!(
                    message,
                    MidiEvent::ControlChange { controller: 2, .. }
                ))
                .count(),
            8,
            "unmapped controller traffic is still delivered to the host"
        );
        assert_eq!(
            delivered.last().copied(),
            Some((
                MidiEvent::NoteOn {
                    channel: MidiChannel::from_index(0).unwrap(),
                    note: 60,
                    velocity: 100,
                },
                64
            ))
        );
        assert_eq!(live_held.iter().flatten().copied().sum::<u32>(), 1);
    }

    #[test]
    fn zero_velocity_note_on_normalizes_and_releases_held_note() {
        let zero_velocity = LiveMidiEvent {
            offset: 5,
            note: 60,
            velocity: 0,
            channel: 0,
            kind: 1,
        };
        let mut held = [[0_u32; 128]; 16];
        let mut sustained = [false; 16];
        // A zero-velocity note-on with no held voice consumes one input slot,
        // but creates no outstanding voice and later panic emits nothing.
        assert_eq!(
            required_midi_events(&[zero_velocity], &held, &sustained).unwrap(),
            1
        );
        let mut delivered = Vec::new();
        deliver_midi(
            zero_velocity,
            &mut held,
            &mut sustained,
            |message, offset| {
                delivered.push((message, offset));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            delivered,
            [(
                MidiEvent::NoteOff {
                    channel: MidiChannel::from_index(0).unwrap(),
                    note: 60,
                    velocity: 0,
                },
                5
            )]
        );
        assert_eq!(held[0][60], 0);
        let panic = LiveMidiEvent {
            offset: 9,
            note: 0,
            velocity: 0,
            channel: 0,
            kind: 2,
        };
        assert_eq!(
            required_midi_events(&[panic], &held, &sustained).unwrap(),
            0,
            "no fictitious panic releases remain"
        );
        let mut panic_delivered = Vec::new();
        deliver_midi(panic, &mut held, &mut sustained, |message, offset| {
            panic_delivered.push((message, offset));
            Ok(())
        })
        .unwrap();
        assert!(panic_delivered.is_empty());

        // A zero-velocity note-on releases a real held note and matches the
        // simulation's outstanding-count state.
        let note_on = LiveMidiEvent {
            offset: 1,
            note: 60,
            velocity: 100,
            channel: 0,
            kind: 1,
        };
        assert_eq!(
            required_midi_events(&[note_on, zero_velocity], &[[0; 128]; 16], &sustained).unwrap(),
            2
        );
        let mut live_held = [[0_u32; 128]; 16];
        let mut live_sustained = [false; 16];
        let mut events = Vec::new();
        for event in [note_on, zero_velocity] {
            deliver_midi(
                event,
                &mut live_held,
                &mut live_sustained,
                |message, offset| {
                    events.push((message, offset));
                    Ok(())
                },
            )
            .unwrap();
        }
        assert_eq!(events.len(), 2);
        assert!(matches!(events[0].0, MidiEvent::NoteOn { .. }));
        assert_eq!(
            events[1],
            (
                MidiEvent::NoteOff {
                    channel: MidiChannel::from_index(0).unwrap(),
                    note: 60,
                    velocity: 0,
                },
                5
            )
        );
        assert_eq!(live_held[0][60], 0);
        assert_eq!(
            required_midi_events(&[panic], &live_held, &live_sustained).unwrap(),
            0
        );
    }

    #[test]
    fn pcm_protocol_matches_live_clap_bridge() {
        assert_eq!(BLOCK, 128);
        assert_eq!(BYTES, 1024);
        let mut ready = Vec::new();
        write_ready(&mut ready, 12, 34, &"a".repeat(32)).unwrap();
        let mut handshake = [0_u8; daw_engine::live_plugin::LIVE_WORKER_READY_BYTES];
        handshake.copy_from_slice(&ready[..daw_engine::live_plugin::LIVE_WORKER_READY_BYTES]);
        assert_eq!(
            daw_engine::live_plugin::decode_worker_ready(&handshake),
            Ok(PluginTiming {
                latency: 12,
                tail: 34
            })
        );
        assert_eq!(ready.len(), 16 + 32);
        assert_eq!(STATE_SAVED & STATE_FAILED, 0);
    }

    #[test]
    fn cross_block_voice_budget_skips_only_overflowing_note_ons() {
        let note_on = |note: u8, velocity: u8| LiveMidiEvent {
            offset: 0,
            note,
            velocity,
            channel: 0,
            kind: 1,
        };
        let note_off = |note: u8| LiveMidiEvent {
            offset: 64,
            note,
            velocity: 0,
            channel: 0,
            kind: 0,
        };
        let mut held = [[0_u32; 128]; 16];
        held[0][60] = 4096;
        let before = held;
        let mut overflow_then_release = [true; 2];
        check_midi_voice_budget(
            &[note_on(60, 100), note_off(60)],
            &held,
            0,
            &mut overflow_then_release,
        )
        .expect("an over-budget NoteOn is skipped without rejecting a following release");
        assert_eq!(overflow_then_release, [false, true]);
        assert_eq!(held, before, "simulation must not mutate live accounting");

        let mut release_then_admit = [true; 2];
        check_midi_voice_budget(
            &[note_off(60), note_on(60, 100)],
            &held,
            0,
            &mut release_then_admit,
        )
        .expect("release before NoteOn frees the slot needed for recovery");
        assert_eq!(release_then_admit, [true, true]);

        let mut zero_velocity_release = [true; 1];
        check_midi_voice_budget(&[note_on(60, 0)], &held, 0, &mut zero_velocity_release)
            .expect("zero-velocity note-on releases a held voice without needing a slot");
        assert_eq!(zero_velocity_release, [true]);
        let mut empty_zero_velocity_then_admit = [true; 2];
        check_midi_voice_budget(
            &[note_on(61, 0), note_on(62, 100)],
            &held,
            0,
            &mut empty_zero_velocity_then_admit,
        )
        .expect("an empty zero-velocity release cannot create admission capacity");
        assert_eq!(empty_zero_velocity_then_admit, [true, false]);

        let mut one_slot = [[0_u32; 128]; 16];
        one_slot[0][60] = 1;
        let mut one_slot_admissions = [true; 2];
        check_midi_voice_budget(
            &[note_on(60, 100), note_off(60)],
            &one_slot,
            1,
            &mut one_slot_admissions,
        )
        .expect("one remaining slot admits NoteOn then releases it");
        assert_eq!(one_slot_admissions, [true, true]);

        let mut full_exact_and_ordinary = [[0_u32; 128]; 16];
        full_exact_and_ordinary[0][60] = 2;
        let panic = LiveMidiEvent {
            offset: 0,
            note: 0,
            velocity: 0,
            channel: 0,
            kind: 2,
        };
        let mut panic_admissions = [true; 2];
        check_midi_voice_budget(
            &[panic, note_on(62, 100)],
            &full_exact_and_ordinary,
            0,
            &mut panic_admissions,
        )
        .expect("panic releases held voices before a trailing NoteOn");
        assert_eq!(panic_admissions, [true, true]);
    }
    #[test]
    fn admitted_event_budget_counts_admitted_note_ons_and_actual_panic_expansions() {
        let note_on = LiveMidiEvent {
            offset: 0,
            note: 61,
            velocity: 100,
            channel: 0,
            kind: 1,
        };
        for panic_kind in [2u8, 5u8] {
            let panic = LiveMidiEvent {
                offset: 64,
                note: 0,
                velocity: 0,
                channel: 0,
                kind: panic_kind,
            };
            let mut held = [[0_u32; 128]; 16];
            held[0][60] = 4096;
            let sustained = [false; 16];
            let events = [note_on, panic];
            // The raw preflight counted the omitted NoteOn plus 4097 releases; admitted
            // counting must skip that NoteOn and charge exactly the 4096 actual releases.
            assert_eq!(
                required_midi_events(&events, &held, &sustained).unwrap(),
                4098
            );
            let mut admissions = [true; 2];
            check_midi_voice_budget(&events, &held, 0, &mut admissions).unwrap();
            assert_eq!(admissions, [false, true]);
            assert_eq!(
                required_midi_events_with_admissions(&events, &held, &sustained, Some(&admissions))
                    .unwrap(),
                4096
            );
            check_midi_event_budget_admitted(&events, &held, &sustained, Some(&admissions), 4096)
                .expect("omitted NoteOn must not block panic release expansion");

            let mut live_held = held;
            let mut live_sustained = sustained;
            let mut released = 0usize;
            for (event, admitted) in events.iter().zip(admissions) {
                if !admitted {
                    continue;
                }
                deliver_midi(*event, &mut live_held, &mut live_sustained, |message, _| {
                    assert!(matches!(
                        message,
                        MidiEvent::NoteOff {
                            channel: MidiChannel::Ch1,
                            note: 60,
                            velocity: 0
                        }
                    ));
                    released += 1;
                    Ok(())
                })
                .unwrap();
            }
            assert_eq!(released, 4096);
            assert_eq!(live_held[0][60], 0);
        }
    }

    #[test]
    fn midi_drop_diagnostics_are_deferred_aggregated_and_rate_limited() {
        let mut diagnostics = DeferredMidiDiagnostics::default();
        diagnostics.record_note_ons(255);
        let first = diagnostics
            .finish_block()
            .expect("first dropped burst reports one aggregate notice");
        assert_eq!(
            first,
            MidiDiagnosticNotice {
                note_ons: 255,
                total_note_ons: 255,
                delivery_errors: 0,
                total_delivery_errors: 0,
                suppressed_blocks: 0,
            }
        );
        let mut output = Vec::new();
        write_midi_diagnostic(&mut output, first).unwrap();
        let first_line = String::from_utf8(output).unwrap();
        assert!(first_line.contains("255 over-budget"), "{first_line}");
        assert_eq!(first_line.lines().count(), 1);

        for _ in 0..MIDI_DROP_REPORT_INTERVAL_BLOCKS {
            diagnostics.record_note_ons(1);
            assert!(
                diagnostics.finish_block().is_none(),
                "diagnostics must remain rate-limited during cooldown"
            );
        }
        diagnostics.record_note_ons(1);
        let second = diagnostics
            .finish_block()
            .expect("aggregate report after cooldown");
        assert_eq!(second.note_ons, 1025);
        assert_eq!(
            second.suppressed_blocks,
            u64::from(MIDI_DROP_REPORT_INTERVAL_BLOCKS)
        );
        assert_eq!(
            second.total_note_ons,
            255 + u64::from(MIDI_DROP_REPORT_INTERVAL_BLOCKS) + 1
        );

        for _ in 0..MIDI_DROP_REPORT_INTERVAL_BLOCKS {
            assert!(diagnostics.finish_block().is_none());
        }
        diagnostics.record_delivery_error();
        let third = diagnostics
            .finish_block()
            .expect("host refusal reports through the same aggregate path");
        assert_eq!(third.delivery_errors, 1);
        assert_eq!(third.total_delivery_errors, 1);
        let mut output = Vec::new();
        write_midi_diagnostic(&mut output, third).unwrap();
        let third_line = String::from_utf8(output).unwrap();
        assert!(third_line.contains("1 host-rejected"), "{third_line}");
    }

    #[test]
    fn midi_diagnostic_handoff_preserves_order_and_drops_when_full() {
        let queue = DiagnosticQueue::new();
        let notice = |note_ons| MidiDiagnosticNotice {
            note_ons,
            total_note_ons: note_ons,
            delivery_errors: 0,
            total_delivery_errors: 0,
            suppressed_blocks: 0,
        };
        for index in 1..=MIDI_DIAGNOSTIC_QUEUE_CAPACITY as u64 {
            assert_eq!(queue.publish(notice(index)), Ok(()));
        }
        let extra = notice(999);
        assert_eq!(queue.publish(extra), Err(extra));
        for index in 1..=MIDI_DIAGNOSTIC_QUEUE_CAPACITY as u64 {
            assert_eq!(queue.take(), Some(notice(index)));
        }
        assert_eq!(queue.take(), None);
        // Reuse slots after wrap-around without reallocating.
        for index in 0..64u64 {
            assert_eq!(queue.publish(notice(index)), Ok(()));
            assert_eq!(queue.take(), Some(notice(index)));
        }
    }

    #[test]
    fn midi_diagnostic_producer_is_allocation_free_and_nonblocking_when_full() {
        let queue = DiagnosticQueue::new();
        let notice = MidiDiagnosticNotice {
            note_ons: 1,
            total_note_ons: 1,
            delivery_errors: 0,
            total_delivery_errors: 0,
            suppressed_blocks: 0,
        };
        assert_no_alloc::assert_no_alloc(|| {
            for _ in 0..MIDI_DIAGNOSTIC_QUEUE_CAPACITY {
                assert_eq!(queue.publish(notice), Ok(()));
            }
            for _ in 0..100_000 {
                assert_eq!(queue.publish(notice), Err(notice));
            }
            for _ in 0..MIDI_DIAGNOSTIC_QUEUE_CAPACITY {
                assert_eq!(queue.take(), Some(notice));
            }
            assert_eq!(queue.take(), None);
        });
    }

    #[test]
    fn midi_diagnostic_full_publish_does_not_wait_for_consumer() {
        let queue = Arc::new(DiagnosticQueue::new());
        let notice = MidiDiagnosticNotice {
            note_ons: 7,
            total_note_ons: 7,
            delivery_errors: 0,
            total_delivery_errors: 0,
            suppressed_blocks: 0,
        };
        for _ in 0..MIDI_DIAGNOSTIC_QUEUE_CAPACITY {
            assert_eq!(queue.publish(notice), Ok(()));
        }
        let (started_tx, started_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let producer_queue = Arc::clone(&queue);
        let producer = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            assert_no_alloc::assert_no_alloc(|| {
                for _ in 0..100_000 {
                    assert_eq!(producer_queue.publish(notice), Err(notice));
                }
            });
            done_tx.send(()).unwrap();
        });
        started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("producer started");
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("full-queue publish blocked waiting for a consumer");
        producer.join().unwrap();
        for _ in 0..MIDI_DIAGNOSTIC_QUEUE_CAPACITY {
            assert_eq!(queue.take(), Some(notice));
        }
    }

    #[test]
    fn delivery_failure_commits_only_accepted_prefix_and_keeps_state_coherent() {
        let mut held = [[0_u32; 128]; 16];
        held[0][60] = 1;
        held[0][62] = 2;
        let mut sustained = [false; 16];
        sustained[0] = true;
        let mut events = Vec::new();
        let mut fail_after = Some(3usize);
        let result = deliver_midi(
            LiveMidiEvent {
                offset: 0,
                note: 0,
                velocity: 0,
                channel: 0,
                kind: 2,
            },
            &mut held,
            &mut sustained,
            |message, offset| {
                if let Some(remaining) = fail_after.as_mut() {
                    if *remaining == 0 {
                        return Err("injected queue rejection");
                    }
                    *remaining -= 1;
                }
                events.push((message, offset));
                Ok(())
            },
        );
        assert!(result.is_err());
        // CC64 reset, pitch 60 release, then one of the two pitch 62 releases were accepted
        // before the injected failure; worker accounting reflects exactly that accepted prefix.
        assert_eq!(events.len(), 3);
        assert!(!sustained[0]);
        assert_eq!(held[0][60], 0);
        assert_eq!(held[0][62], 1);

        // A later release packet succeeds and clears the remaining worker voice.
        deliver_midi(
            LiveMidiEvent {
                offset: 0,
                note: 62,
                velocity: 0,
                channel: 0,
                kind: 0,
            },
            &mut held,
            &mut sustained,
            |message, offset| {
                events.push((message, offset));
                Ok(())
            },
        )
        .expect("subsequent release recovers");
        assert_eq!(held[0][62], 0);

        // A failed NoteOn is not counted; a subsequent successful NoteOn is counted once.
        assert!(
            deliver_midi(
                LiveMidiEvent {
                    offset: 0,
                    note: 64,
                    velocity: 100,
                    channel: 0,
                    kind: 1,
                },
                &mut held,
                &mut sustained,
                |_, _| Err("reject"),
            )
            .is_err()
        );
        assert_eq!(held[0][64], 0);
        deliver_midi(
            LiveMidiEvent {
                offset: 0,
                note: 64,
                velocity: 100,
                channel: 0,
                kind: 1,
            },
            &mut held,
            &mut sustained,
            |_, _| Ok(()),
        )
        .expect("accepted NoteOn");
        assert_eq!(held[0][64], 1);
    }
}
