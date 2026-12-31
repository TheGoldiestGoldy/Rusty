// SPDX-License-Identifier: GPL-3.0-or-later
//! Fixed-latency, bounded lock-free SPSC bridge for isolated CLAP effects.
//! A worker thread owns child-process stdin/stdout; the callback owns ONLY
//! the ring endpoints and does not block, allocate, lock, or invoke plugin code.
use crate::arrangement_schedule::AutomationSpan;
use crate::graph::StereoFrame;
use crate::plugin_editor::{EditorCommand, EditorFailure, EditorState};
use crate::plugin_params::{
    LIVE_PARAM_CAPACITY, LiveParamEvent, PluginParamInfo, PluginParamTable, PluginParamValue,
};
use daw_core::{PPQ, TempoMap, TimeSignature, meter::MeterTimeline, time::TempoTimeline};
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering},
};
use std::time::Duration;

/// Set on a worker that serves playback. Its audio thread then asks for
/// real-time priority. An export's worker does not get it: pipes carry both.
pub const LIVE_WORKER_ENV: &str = "RUSTY_LIVE_WORKER";

pub const LIVE_BLOCK: usize = 128;
/// Maximum number of timestamped note messages per 128-frame callback block.
/// The wire count is a little-endian `u16`. This bounds one full-zone chase:
/// all 16 channels x 128 controller rests, setup RPNs and note expression
/// traffic fit without dropping required state; the VST3 input/voice budget
/// is also 4096 events.
pub const LIVE_MIDI_CAPACITY: usize = 4096;
pub const LIVE_MIDI_COUNT_BYTES: usize = 2;
pub const LIVE_MIDI_EVENT_BYTES: usize = 4;
pub const LIVE_MIDI_PACKET_BYTES: usize =
    LIVE_MIDI_COUNT_BYTES + LIVE_MIDI_CAPACITY * LIVE_MIDI_EVENT_BYTES;
const _: () = assert!(
    LIVE_MIDI_CAPACITY > 0 && LIVE_MIDI_CAPACITY <= u16::MAX as usize,
    "the MIDI packet count is a u16"
);
/// Version of the isolated plug-in worker wire protocol. Shared-memory
/// geometry and the startup handshake both carry this version; bump it
/// whenever either changes incompatibly.
pub const LIVE_WORKER_PROTOCOL_VERSION: u32 = 6;
/// Startup handshake marker. Its first byte is deliberately not the legacy
/// unversioned readiness marker, so an old app rejects a new worker before
/// sending any block and a new app rejects a legacy worker before reading a
/// packet layout it cannot know.
pub const LIVE_WORKER_READY_MAGIC: [u8; 4] = *b"WPRT";
/// `magic:4` + `protocol_version:u32` + latency/tail timing (8 bytes).
pub const LIVE_WORKER_READY_BYTES: usize = 16;
/// Worker handshake header (magic + version) before the timing fields.
pub const LIVE_WORKER_READY_HEADER_BYTES: usize = 8;
/// Fixed per-block transport header sent before audio. Keeping it inside the
/// existing packet avoids a second syscall and makes the block's first frame
/// the single source of truth for both CLAP and VST3.
pub const PLUGIN_TRANSPORT_BYTES: usize = 80;

pub mod transport_flags {
    pub const PLAYING: u8 = 1;
    pub const RECORDING: u8 = 2;
    pub const LOOP_ACTIVE: u8 = 4;
}

/// Transport state at the first frame of one live plug-in block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PluginTransport {
    pub flags: u8,
    pub time_signature_numerator: u8,
    pub time_signature_denominator: u8,
    pub tempo: f64,
    pub song_pos_beats: f64,
    pub song_pos_seconds: f64,
    pub bar_start_beats: f64,
    pub loop_start_beats: f64,
    pub loop_end_beats: f64,
    pub loop_start_seconds: f64,
    pub loop_end_seconds: f64,
    pub project_frame: u64,
    pub bar_number: i32,
}

impl Default for PluginTransport {
    fn default() -> Self {
        Self {
            flags: 0,
            time_signature_numerator: 4,
            time_signature_denominator: 4,
            tempo: 120.0,
            song_pos_beats: 0.0,
            song_pos_seconds: 0.0,
            bar_start_beats: 0.0,
            loop_start_beats: 0.0,
            loop_end_beats: 0.0,
            loop_start_seconds: 0.0,
            loop_end_seconds: 0.0,
            project_frame: 0,
            bar_number: 0,
        }
    }
}

impl PluginTransport {
    /// Read one fixed-size transport header written by [`Self::encode`].
    ///
    /// The caller owns the bounded packet read; this helper only accepts the
    /// exact wire size and turns a truncated or malformed header into an
    /// error instead of interpreting audio bytes as transport state.
    pub fn read_from(input: &mut impl std::io::Read) -> Result<Self, String> {
        let mut bytes = [0_u8; PLUGIN_TRANSPORT_BYTES];
        input
            .read_exact(&mut bytes)
            .map_err(|e| format!("Read live plug-in transport: {e}"))?;
        Self::decode(&bytes).map_err(str::to_owned)
    }

    pub fn encode(self) -> [u8; PLUGIN_TRANSPORT_BYTES] {
        let mut bytes = [0; PLUGIN_TRANSPORT_BYTES];
        bytes[0] = self.flags;
        bytes[1] = self.time_signature_numerator;
        bytes[2] = self.time_signature_denominator;
        for (index, value) in [
            self.tempo,
            self.song_pos_beats,
            self.song_pos_seconds,
            self.bar_start_beats,
            self.loop_start_beats,
            self.loop_end_beats,
            self.loop_start_seconds,
            self.loop_end_seconds,
        ]
        .into_iter()
        .enumerate()
        {
            let at = 4 + index * 8;
            bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        bytes[68..76].copy_from_slice(&self.project_frame.to_le_bytes());
        bytes[76..80].copy_from_slice(&self.bar_number.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8; PLUGIN_TRANSPORT_BYTES]) -> Result<Self, &'static str> {
        let value = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight"));
        let transport = Self {
            flags: bytes[0] & 7,
            time_signature_numerator: bytes[1],
            time_signature_denominator: bytes[2],
            tempo: value(4),
            song_pos_beats: value(12),
            song_pos_seconds: value(20),
            bar_start_beats: value(28),
            loop_start_beats: value(36),
            loop_end_beats: value(44),
            loop_start_seconds: value(52),
            loop_end_seconds: value(60),
            project_frame: u64::from_le_bytes(bytes[68..76].try_into().expect("eight")),
            bar_number: i32::from_le_bytes(bytes[76..80].try_into().expect("four")),
        };
        if transport.time_signature_numerator == 0
            || transport.time_signature_denominator == 0
            || !transport.time_signature_denominator.is_power_of_two()
            || !(transport.tempo.is_finite() && transport.tempo > 0.0)
            || ![
                transport.song_pos_beats,
                transport.song_pos_seconds,
                transport.bar_start_beats,
                transport.loop_start_beats,
                transport.loop_end_beats,
                transport.loop_start_seconds,
                transport.loop_end_seconds,
            ]
            .into_iter()
            .all(f64::is_finite)
        {
            return Err("Invalid live plug-in transport header");
        }
        Ok(transport)
    }

    pub fn playing(self) -> bool {
        self.flags & transport_flags::PLAYING != 0
    }

    pub fn recording(self) -> bool {
        self.flags & transport_flags::RECORDING != 0
    }

    pub fn loop_active(self) -> bool {
        self.flags & transport_flags::LOOP_ACTIVE != 0
    }
}

/// Immutable project clock and meter prepared off the audio callback.
#[derive(Clone, Debug)]
pub struct PluginTransportTimeline {
    sample_rate: u32,
    timing: std::sync::Arc<(TempoTimeline, MeterTimeline)>,
}

impl PluginTransportTimeline {
    pub(crate) fn is_shared(&self) -> bool {
        // The tempo and meter tables are built together with their owner.
        crate::process::is_shared(std::sync::Arc::as_ptr(&self.timing))
    }

    pub fn new(sample_rate: u32, tempo_map: &TempoMap, time_signature: TimeSignature) -> Self {
        Self::with_meter_changes(sample_rate, tempo_map, time_signature, &[])
    }

    pub(crate) fn with_meter_changes(
        sample_rate: u32,
        tempo_map: &TempoMap,
        time_signature: TimeSignature,
        changes: &[(u32, TimeSignature)],
    ) -> Self {
        let sample_rate = sample_rate.max(1);
        let clock = TempoTimeline::new(tempo_map, sample_rate).unwrap_or_else(|_| {
            TempoTimeline::new(&TempoMap::default(), sample_rate).expect("valid default tempo")
        });
        Self {
            sample_rate,
            timing: std::sync::Arc::new((clock, MeterTimeline::new(time_signature, changes))),
        }
    }

    pub(crate) fn click_at(&self, frame: u64) -> (u64, u64, bool) {
        let (clock, meters) = &*self.timing;
        let (tick, _) = clock.position_at_frame(frame as f64 + 0.5);
        let tick = tick as i64;
        let beat_at_tick = |tick| {
            let (_, bar_start, meter) = meters.bar_at_tick(tick);
            let length = 4 * PPQ / i64::from(meter.denominator);
            let start = tick - (tick - bar_start) % length;
            (start, start.saturating_add(length), start == bar_start)
        };
        let (mut beat, mut next, mut accent) = beat_at_tick(tick);
        if clock.frame_at_tick(beat) > frame {
            (beat, next, accent) = beat_at_tick(beat.saturating_sub(1).max(0));
        } else if clock.frame_at_tick(next) <= frame && next > beat {
            (beat, next, accent) = beat_at_tick(next);
        }
        (clock.frame_at_tick(beat), clock.frame_at_tick(next), accent)
    }

    pub fn at(
        &self,
        frame: u64,
        playing: bool,
        recording: bool,
        loop_range: Option<(u64, u64)>,
    ) -> PluginTransport {
        let (clock, meters) = &*self.timing;
        let (tick, tempo) = clock.position_at_frame(frame as f64);
        let rounded_tick = tick.round() as i64;
        // A rounded bar-boundary frame belongs to the new bar even when
        // its continuous position falls fractionally before that boundary.
        let meter_tick = if clock.frame_at_tick(rounded_tick) == frame {
            rounded_tick
        } else {
            tick as i64
        };
        let (bar, bar_start, meter) = meters.bar_at_tick(meter_tick);
        let (loop_start, loop_end) = loop_range.unwrap_or((0, 0));
        let beats = |frame| clock.position_at_frame(frame as f64).0 / PPQ as f64;
        let mut flags = 0;
        if playing {
            flags |= transport_flags::PLAYING;
        }
        if recording {
            flags |= transport_flags::RECORDING;
        }
        if loop_range.is_some() {
            flags |= transport_flags::LOOP_ACTIVE;
        }
        PluginTransport {
            flags,
            time_signature_numerator: meter.numerator,
            time_signature_denominator: meter.denominator,
            tempo,
            song_pos_beats: (tick / PPQ as f64).max(bar_start as f64 / PPQ as f64),
            song_pos_seconds: frame as f64 / f64::from(self.sample_rate),
            bar_start_beats: bar_start as f64 / PPQ as f64,
            loop_start_beats: beats(loop_start),
            loop_end_beats: beats(loop_end),
            loop_start_seconds: loop_start as f64 / f64::from(self.sample_rate),
            loop_end_seconds: loop_end as f64 / f64::from(self.sample_rate),
            project_frame: frame,
            bar_number: i32::try_from(bar).unwrap_or(i32::MAX),
        }
    }
}
/// Upper bound for one opaque native plugin state blob. A worker that reports
/// more than this is treated as failed; the project is never inflated.
pub use daw_core::plugin_state::MAX_PLUGIN_STATE_BYTES;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveMidiEvent {
    pub offset: u8,
    pub note: u8,
    pub velocity: u8,
    pub channel: u8,
    /// 0=note off, 1=note on, 2=global panic, 3=sustain, 4=pitch bend,
    /// 5=channel panic, 6=control change (note = controller), 7=channel
    /// pressure, 8=polyphonic key pressure. The two data fields carry MIDI 7-bit values.
    pub kind: u8,
}
impl LiveMidiEvent {
    pub const fn to_wire(self) -> [u8; LIVE_MIDI_EVENT_BYTES] {
        [
            self.offset,
            self.note,
            self.velocity,
            self.channel << 4 | self.kind,
        ]
    }

    fn decode_event(event: &[u8; LIVE_MIDI_EVENT_BYTES]) -> Result<Self, &'static str> {
        let [offset, note, velocity, status] = [event[0], event[1], event[2], event[3]];
        let kind = status & 15;
        if usize::from(offset) >= LIVE_BLOCK || note > 127 || velocity > 127 || kind > 8 {
            return Err("Invalid live MIDI event");
        }
        Ok(Self {
            offset,
            note,
            velocity,
            channel: status >> 4,
            kind,
        })
    }

    pub fn decode_packet(
        packet: &[u8; LIVE_MIDI_PACKET_BYTES],
    ) -> Result<impl Iterator<Item = Result<Self, &'static str>> + '_, &'static str> {
        let count = usize::from(u16::from_le_bytes(
            packet[..LIVE_MIDI_COUNT_BYTES]
                .try_into()
                .expect("fixed MIDI count"),
        ));
        if count > LIVE_MIDI_CAPACITY {
            return Err("Invalid live MIDI event count");
        }
        Ok(packet[LIVE_MIDI_COUNT_BYTES..]
            .as_chunks::<LIVE_MIDI_EVENT_BYTES>()
            .0
            .iter()
            .take(count)
            .map(Self::decode_event))
    }

    /// Decode and validate a whole packet before any event is delivered.
    /// Returns the number of events written to `out`. A malformed trailing
    /// event rejects the packet without exposing its valid prefix.
    pub fn decode_packet_into(
        packet: &[u8; LIVE_MIDI_PACKET_BYTES],
        out: &mut [Self; LIVE_MIDI_CAPACITY],
    ) -> Result<usize, &'static str> {
        let count = usize::from(u16::from_le_bytes(
            packet[..LIVE_MIDI_COUNT_BYTES]
                .try_into()
                .expect("fixed MIDI count"),
        ));
        if count > LIVE_MIDI_CAPACITY {
            return Err("Invalid live MIDI event count");
        }
        for index in 0..count {
            let at = LIVE_MIDI_COUNT_BYTES + index * LIVE_MIDI_EVENT_BYTES;
            Self::decode_event(
                packet[at..at + LIVE_MIDI_EVENT_BYTES]
                    .try_into()
                    .expect("fixed MIDI record"),
            )?;
        }
        for (index, slot) in out.iter_mut().enumerate().take(count) {
            let at = LIVE_MIDI_COUNT_BYTES + index * LIVE_MIDI_EVENT_BYTES;
            *slot = Self::decode_event(
                packet[at..at + LIVE_MIDI_EVENT_BYTES]
                    .try_into()
                    .expect("fixed MIDI record"),
            )
            .expect("validated live MIDI event");
        }
        Ok(count)
    }

    pub fn message(self) -> LiveMidiMessage {
        match self.kind {
            0 => LiveMidiMessage::NoteOff(self.note),
            1 => LiveMidiMessage::NoteOn(self.note, self.velocity),
            2 => LiveMidiMessage::Panic,
            3 => LiveMidiMessage::Sustain(self.velocity),
            4 => LiveMidiMessage::PitchBend(u16::from(self.note) | u16::from(self.velocity) << 7),
            5 => LiveMidiMessage::ChannelPanic,
            6 => LiveMidiMessage::ControlChange(self.note, self.velocity),
            7 => LiveMidiMessage::ChannelPressure(self.velocity),
            8 => LiveMidiMessage::PolyPressure(self.note, self.velocity),
            // Only this module encodes `kind`; an unknown value is treated
            // as all-notes-off rather than a panic on the audio thread.
            _ => LiveMidiMessage::Panic,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LiveMidiMessage {
    NoteOn(u8, u8),
    NoteOff(u8),
    Sustain(u8),
    PitchBend(u16),
    ChannelPanic,
    Panic,
    /// Any control change: (controller, value).
    ControlChange(u8, u8),
    /// Channel aftertouch.
    ChannelPressure(u8),
    /// Key number and pressure on this member channel.
    PolyPressure(u8, u8),
}

pub const LIVE_DELAY: usize = LIVE_BLOCK * 4;
/// Measured padding for a live worker using the shared-memory transport.
pub const SHARED_LIVE_DELAY_BLOCKS: usize = 2;
const LIVE_QUEUE_BLOCKS: usize = 64;
/// The most a bridge is padded for long device callbacks, leaving half the
/// queue spare. Callbacks beyond about this long still miss.
pub(crate) const MAX_BRIDGE_PADDING: usize = LIVE_QUEUE_BLOCKS / 2 * LIVE_BLOCK;
/// A non-realtime bounce may wait for its fresh isolated worker instead of
/// taking the realtime dry fallback. The deadline is deliberately finite: a
/// hung third-party process fails the export rather than hanging Rusty.
const OFFLINE_BLOCK_DEADLINE: Duration = Duration::from_secs(5);

/// Timing reported for the plug-in audio in a worker reply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PluginTiming {
    pub latency: u32,
    pub tail: u32,
}

impl PluginTiming {
    pub const STATUS: u8 = 32;
    pub const SHM_FLAG: u32 = 16;

    pub fn encode(self) -> [u8; 8] {
        let mut bytes = [0; 8];
        bytes[..4].copy_from_slice(&self.latency.to_le_bytes());
        bytes[4..].copy_from_slice(&self.tail.to_le_bytes());
        bytes
    }

    pub fn decode(bytes: [u8; 8]) -> Self {
        Self {
            latency: u32::from_le_bytes(bytes[..4].try_into().unwrap()),
            tail: u32::from_le_bytes(bytes[4..].try_into().unwrap()),
        }
    }
}

/// Versioned worker startup handshake: magic, protocol version, then timing.
/// New workers write this before the parameter list (and the VST3 class ID)
/// so the app can reject an incompatible worker before any block is sent.
pub fn encode_worker_ready(timing: PluginTiming) -> [u8; LIVE_WORKER_READY_BYTES] {
    let mut ready = [0_u8; LIVE_WORKER_READY_BYTES];
    ready[..4].copy_from_slice(&LIVE_WORKER_READY_MAGIC);
    ready[4..8].copy_from_slice(&LIVE_WORKER_PROTOCOL_VERSION.to_le_bytes());
    ready[8..].copy_from_slice(&timing.encode());
    ready
}

/// Validate the handshake marker before reading any further worker bytes.
pub fn validate_worker_ready_magic(magic: &[u8; 4]) -> Result<(), String> {
    if *magic != LIVE_WORKER_READY_MAGIC {
        return Err(format!(
            "live worker protocol marker mismatch: got {magic:?}, expected {:?} \
             (legacy or incompatible worker)",
            LIVE_WORKER_READY_MAGIC
        ));
    }
    Ok(())
}

/// Validate the handshake protocol version before reading timing or payloads.
pub fn validate_worker_ready_version(version: &[u8; 4]) -> Result<(), String> {
    let version = u32::from_le_bytes(*version);
    if version != LIVE_WORKER_PROTOCOL_VERSION {
        return Err(format!(
            "live worker protocol version {version} does not match required version \
             {LIVE_WORKER_PROTOCOL_VERSION}"
        ));
    }
    Ok(())
}

/// Validate the magic and version of a worker startup header without
/// interpreting the timing or any later payload.
pub fn decode_worker_ready_header(
    header: &[u8; LIVE_WORKER_READY_HEADER_BYTES],
) -> Result<(), String> {
    let magic: [u8; 4] = header[..4].try_into().expect("four magic bytes");
    validate_worker_ready_magic(&magic)?;
    let version: [u8; 4] = header[4..8].try_into().expect("four version bytes");
    validate_worker_ready_version(&version)
}

/// Decode a complete versioned worker startup handshake.
pub fn decode_worker_ready(ready: &[u8; LIVE_WORKER_READY_BYTES]) -> Result<PluginTiming, String> {
    let header: [u8; LIVE_WORKER_READY_HEADER_BYTES] = ready[..LIVE_WORKER_READY_HEADER_BYTES]
        .try_into()
        .expect("header");
    decode_worker_ready_header(&header)?;
    Ok(PluginTiming::decode(
        ready[8..].try_into().expect("timing bytes"),
    ))
}

#[derive(Clone, Copy, Debug)]
pub struct LiveAudioBlock {
    pub sequence: u64,
    pub transport: PluginTransport,
    pub timing: Option<PluginTiming>,
    pub frames: [StereoFrame; LIVE_BLOCK],
    /// Separate second input: the key signal, never summed into `frames`.
    pub sidechain: [StereoFrame; LIVE_BLOCK],
    /// Tags the sidechain region as meaningful for this block. The region
    /// always exists in the wire layout; the flag is the primary/key tag.
    pub has_sidechain: bool,
    pub midi_count: u16,
    pub midi: [LiveMidiEvent; LIVE_MIDI_CAPACITY],
    /// Sample-stamped parameter changes for this block, in offset order.
    pub param_count: u8,
    pub params: [LiveParamEvent; LIVE_PARAM_CAPACITY],
    /// The newest value set by hand that this block or an earlier one carries
    /// (`LiveParamChange::serial`). It stays on this side of the worker.
    pub param_serial: u64,
}

impl LiveAudioBlock {
    pub fn new(sequence: u64) -> Self {
        Self {
            sequence,
            transport: PluginTransport::default(),
            timing: None,
            frames: [StereoFrame::ZERO; LIVE_BLOCK],
            sidechain: [StereoFrame::ZERO; LIVE_BLOCK],
            has_sidechain: false,
            midi_count: 0,
            midi: [LiveMidiEvent::default(); LIVE_MIDI_CAPACITY],
            param_count: 0,
            params: [LiveParamEvent::default(); LIVE_PARAM_CAPACITY],
            param_serial: 0,
        }
    }

    /// The parameter events this block carries.
    pub fn param_events(&self) -> &[LiveParamEvent] {
        &self.params[..usize::from(self.param_count).min(LIVE_PARAM_CAPACITY)]
    }
}

/// A parameter value the UI sets on a running insert (normalized 0..=1).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LiveParamChange {
    pub id: u32,
    pub value: f64,
    origin: ParamChangeOrigin,
    /// Counts the values set by hand on this insert, from 1. An observation of
    /// the plug-in's own window has 0.
    serial: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ParamChangeOrigin {
    #[default]
    Host,
    Editor,
    UnconfirmedEditorReport,
}

/// UI → audio thread parameter ring depth per insert.
const PARAM_QUEUE: usize = 256;
/// Parameter ramps (automation segments) one insert runs at once.
pub const MAX_PARAM_RAMPS: usize = 8;
/// A ramping parameter is sent every this many frames, and exactly at the
/// segment's end frame.
pub const PARAM_RAMP_STEP: u64 = 32;
/// Last values sent per insert, so a ramp starts where the parameter is.
const PARAM_MEMORY: usize = 32;

#[derive(Clone, Copy, Debug, Default)]
struct ParamRamp {
    active: bool,
    id: u32,
    from: f64,
    to: f64,
    start: u64,
    frames: u64,
    span: Option<AutomationSpan>,
}

impl ParamRamp {
    fn value_at(self, elapsed: u64) -> f64 {
        if let Some(span) = self.span {
            return f64::from(span.value_at(elapsed));
        }
        self.from + (self.to - self.from) * elapsed as f64 / self.frames as f64
    }
}

/// Control side of an isolated worker. It is used only by UI/worker threads —
/// never by the audio callback — so a mutex and condition variable are safe.
#[derive(Default)]
struct StateCapture {
    next_id: u64,
    active: Option<u64>,
    answer: Option<Result<Vec<u8>, String>>,
}

type StateExchange = Arc<(Mutex<StateCapture>, Condvar)>;

/// A state request claimed before a bridge retires. Only the waiting thread
/// blocks. Dropping the request also cancels it if that thread cannot start.
pub struct PluginStateRequest {
    slot: StateExchange,
    requested: Arc<AtomicBool>,
}

impl PluginStateRequest {
    /// Whether the answer is in, waiting for it up to `timeout`. A caller that
    /// may be cancelled waits in short steps with this, then takes the answer
    /// with `wait`.
    pub fn answered(&self, timeout: Duration) -> bool {
        let (slot, ready) = &*self.slot;
        let Ok(capture) = slot.lock() else {
            return true;
        };
        ready
            .wait_timeout_while(capture, timeout, |capture| capture.answer.is_none())
            .map_or(true, |(capture, _)| capture.answer.is_some())
    }

    pub fn wait(self, timeout: Duration) -> Result<Vec<u8>, String> {
        let (slot, ready) = &*self.slot;
        let capture = slot.lock().map_err(|_| "Plugin state channel poisoned")?;
        let (mut capture, _) = ready
            .wait_timeout_while(capture, timeout, |capture| capture.answer.is_none())
            .map_err(|_| "Plugin state channel poisoned")?;
        capture
            .answer
            .take()
            .unwrap_or_else(|| Err("Plugin worker did not return state before the deadline".into()))
    }
}

impl Drop for PluginStateRequest {
    fn drop(&mut self) {
        if let Ok(mut capture) = self.slot.0.lock() {
            capture.active = None;
            capture.answer = None;
            self.requested.store(false, Ordering::Release);
        }
    }
}
type ManualParamSnapshot = Box<[(u32, f64)]>;

/// Three immutable snapshots. A serialized writer owns one slot, the audio
/// callback owns one, and an atomic exchange transfers the available slot.
/// Only the writer allocates and frees the lists.
struct ManualParamSnapshots {
    values: [std::cell::UnsafeCell<ManualParamSnapshot>; 3],
    available: AtomicUsize,
}

// SAFETY: The writer and audio reader each own a different slot. They can
// access the available slot only after atomically swapping their own slot for
// it. Release/acquire ordering publishes a finished list and ends the previous
// owner's access before the next owner can read or mutate the slot.
unsafe impl Sync for ManualParamSnapshots {}

impl ManualParamSnapshots {
    const FRESH: usize = 4;

    fn new() -> Self {
        Self {
            values: std::array::from_fn(|_| std::cell::UnsafeCell::new(Box::default())),
            available: AtomicUsize::new(1),
        }
    }

    fn publish(&self, writer_slot: &mut usize, values: ManualParamSnapshot) {
        // SAFETY: writer_slot is exclusively owned by the mutex-guarded writer.
        unsafe { *self.values[*writer_slot].get() = values };
        *writer_slot = self
            .available
            .swap(*writer_slot | Self::FRESH, Ordering::AcqRel)
            & !Self::FRESH;
    }

    fn refresh(&self, reader_slot: &mut usize) {
        if self.available.load(Ordering::Acquire) & Self::FRESH != 0 {
            *reader_slot = self.available.swap(*reader_slot, Ordering::AcqRel) & !Self::FRESH;
        }
    }

    fn read(&self, reader_slot: usize, id: u32) -> Option<f64> {
        // SAFETY: the single audio reader retains this slot until its next
        // refresh. This shared borrow ends before that exclusive handoff.
        let values = unsafe { &*self.values[reader_slot].get() };
        let index = values.binary_search_by_key(&id, |(key, _)| *key).ok()?;
        Some(values[index].1)
    }
}

struct ManualParamsWriter {
    values: std::collections::BTreeMap<u32, f64>,
    slot: usize,
}

/// Parameters set here that the plug-in may not have yet. UI side only.
#[derive(Default)]
struct UnsentParams {
    /// The latest value found the ring full, because no audio ran or a burst
    /// was too long. `resend_params` sends it.
    dropped: std::collections::BTreeSet<u32>,
    /// Serial of the latest value put into the ring, until the worker has it.
    queued: std::collections::BTreeMap<u32, u64>,
    last_serial: u64,
}

#[derive(Clone)]
pub struct LivePluginControl {
    state_request: Arc<AtomicBool>,
    dirty_notice: Arc<AtomicBool>,
    touched_notice: Arc<Mutex<Option<(u64, u32)>>>,
    state_slot: StateExchange,
    latency_samples: Arc<AtomicU32>,
    tail_samples: Arc<AtomicU32>,
    /// Parameter list and current values, filled by the worker bridge.
    params: Arc<Mutex<PluginParamTable>>,
    manual_params: Arc<Mutex<ManualParamsWriter>>,
    manual_params_snapshots: Arc<ManualParamSnapshots>,
    automation_ids: Arc<[AtomicU64; LIVE_PARAM_CAPACITY]>,
    /// Producer end of the insert's lock-free UI → audio parameter ring.
    /// Only UI threads lock it; the audio callback owns the consumer.
    param_sender: Arc<Mutex<Producer<LiveParamChange>>>,
    unsent_params: Arc<Mutex<UnsentParams>>,
    /// Serial of the newest value the worker has processed.
    delivered_serial: Arc<AtomicU64>,
    editor_baseline_pending: Arc<AtomicU64>,
    automation_generation: Arc<AtomicU32>,
    session_automation_used: Arc<AtomicBool>,
    refresh_request: Arc<AtomicBool>,
    /// Editor command waiting for the bridge (the latest one wins).
    editor_command: Arc<Mutex<Option<EditorCommand>>>,
    /// [`EditorState`] as the bridge last heard it.
    editor_state: Arc<AtomicU8>,
    worker_id: usize,
    /// Why the last open failed ([`EditorFailure`] as u32; 0 = none).
    editor_failure: Arc<AtomicU32>,
}

impl std::fmt::Debug for LivePluginControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LivePluginControl")
            .field("latency_samples", &self.latency_samples())
            .field("tail_samples", &self.tail_samples())
            .finish()
    }
}

impl LivePluginControl {
    pub fn has_session_automation(&self) -> bool {
        self.session_automation_used.load(Ordering::Acquire)
    }

    pub fn manual_parameter_values(&self) -> Result<Vec<(u32, f64)>, String> {
        self.manual_params
            .lock()
            .map_err(|_| "Plug-in manual parameter table is unavailable".into())
            .map(|writer| {
                writer
                    .values
                    .iter()
                    .map(|(&id, &value)| (id, value))
                    .collect()
            })
    }

    /// Ask the worker for a native state snapshot and wait (bounded) for it.
    /// Intended for project save on the UI thread, never for the audio callback.
    pub fn capture_state(&self, timeout: Duration) -> Result<Vec<u8>, String> {
        self.request_state()?.wait(timeout)
    }

    pub fn request_state(&self) -> Result<PluginStateRequest, String> {
        let mut capture = self
            .state_slot
            .0
            .lock()
            .map_err(|_| "Plugin state channel poisoned")?;
        if capture.active.is_some() {
            return Err("A plug-in state capture is already in progress".into());
        }
        capture.next_id = capture.next_id.wrapping_add(1);
        capture.active = Some(capture.next_id);
        self.state_request.store(true, Ordering::Release);
        Ok(PluginStateRequest {
            slot: Arc::clone(&self.state_slot),
            requested: Arc::clone(&self.state_request),
        })
    }

    /// Only consulted by the bridge after the renderer has stopped.
    pub fn finishing_state(&self) -> bool {
        self.state_slot
            .0
            .lock()
            .is_ok_and(|capture| capture.active.is_some() && capture.answer.is_none())
    }

    /// Whether a state request waits for the bridge.
    pub fn state_request_pending(&self) -> bool {
        self.state_request.load(Ordering::Acquire)
    }

    /// Claim one request to keep pending across replies. The usual audio
    /// block sees no request and never takes the state mutex.
    pub fn take_state_request(&self) -> Option<u64> {
        if !self.state_request_pending() {
            return None;
        }
        let capture = self.state_slot.0.lock().ok()?;
        if self.state_request.swap(false, Ordering::AcqRel) {
            capture.active
        } else {
            None
        }
    }

    /// Resolve only the originating request. A late reply cannot satisfy a
    /// newer save after the original caller timed out.
    pub fn deliver_state(&self, id: u64, answer: Result<Vec<u8>, String>) {
        if let Ok(mut capture) = self.state_slot.0.lock()
            && capture.active == Some(id)
            && capture.answer.is_none()
        {
            capture.answer = Some(answer);
            self.state_slot.1.notify_all();
        }
    }

    /// Plugin-reported processing latency in samples, if the worker announced it.
    pub fn latency_samples(&self) -> u32 {
        self.latency_samples.load(Ordering::Relaxed)
    }

    pub fn tail_samples(&self) -> u32 {
        self.tail_samples.load(Ordering::Relaxed)
    }

    pub fn set_reported_latency(&self, latency: u32, tail: u32) {
        self.latency_samples.store(latency, Ordering::Relaxed);
        self.tail_samples.store(tail, Ordering::Relaxed);
    }

    /// Set a parameter from the UI (normalized 0..=1). The value travels the
    /// insert's lock-free ring to the audio thread, which stamps it into the
    /// next plug-in block. When the ring is full the value is remembered for
    /// `resend_params`. Returns false for a value that is not a number.
    pub fn set_param(&self, id: u32, value: f64) -> bool {
        let value = if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            return false;
        };
        let (Ok(mut ring), Ok(mut unsent)) = (self.param_sender.lock(), self.unsent_params.lock())
        else {
            return false;
        };
        let serial = unsent.last_serial + 1;
        let change = LiveParamChange {
            id,
            value,
            origin: ParamChangeOrigin::Host,
            serial,
        };
        if ring.push(change).is_ok() {
            unsent.last_serial = serial;
            unsent.dropped.remove(&id);
            unsent.queued.insert(id, serial);
        } else {
            unsent.dropped.insert(id);
        }
        drop((ring, unsent));
        self.update_params(|table| table.set_local(id, value));
        self.update_manual_params(|values| values.insert(id, value) != Some(value));
        true
    }

    /// Send the values that found the ring full (UI thread).
    pub fn resend_params(&self) {
        let ids = match self.unsent_params.lock() {
            Ok(mut unsent) if !unsent.dropped.is_empty() => std::mem::take(&mut unsent.dropped),
            _ => return,
        };
        for (id, value) in self.manual_parameter_values().unwrap_or_default() {
            if ids.contains(&id) {
                self.set_param(id, value);
            }
        }
    }

    /// Whether the worker has processed every value set so far. A state it
    /// saves from now on holds them.
    pub fn params_delivered(&self) -> bool {
        let delivered = self.delivered_serial.load(Ordering::Acquire);
        self.unsent_params
            .lock()
            .is_ok_and(|unsent| unsent.dropped.is_empty() && unsent.last_serial <= delivered)
    }

    /// Parameters set here whose value the worker may not have processed.
    pub fn untaken_params(&self) -> std::collections::BTreeSet<u32> {
        let delivered = self.delivered_serial.load(Ordering::Acquire);
        let Ok(mut unsent) = self.unsent_params.lock() else {
            return Default::default();
        };
        unsent.queued.retain(|_, serial| *serial > delivered);
        let queued = unsent.queued.keys();
        unsent.dropped.iter().chain(queued).copied().collect()
    }

    /// Run `read` on the current parameter table (UI thread).
    pub fn with_params<R>(&self, read: impl FnOnce(&PluginParamTable) -> R) -> Option<R> {
        self.params.lock().ok().map(|table| read(&table))
    }

    /// Publish the latest authoritative manual values. Ordinary reports can
    /// echo previously delivered automation and only update the UI table.
    fn update_manual_params(
        &self,
        update: impl FnOnce(&mut std::collections::BTreeMap<u32, f64>) -> bool,
    ) {
        if let Ok(mut writer) = self.manual_params.lock()
            && update(&mut writer.values)
        {
            // The audio callback reads this list.
            let values = crate::process::shared(|| {
                writer
                    .values
                    .iter()
                    .map(|(&id, &value)| (id, value))
                    .collect()
            });
            crate::process::publish();
            self.manual_params_snapshots
                .publish(&mut writer.slot, values);
        }
    }

    fn is_automated(&self, id: u32) -> bool {
        let encoded = u64::from(id) + 1;
        self.automation_ids
            .iter()
            .any(|slot| slot.load(Ordering::SeqCst) == encoded)
    }

    /// A replacement list refreshes known manual values and retires removed
    /// IDs. Keep existing manual values for lanes that own the plug-in value.
    pub fn load_params(&self, list: Vec<(PluginParamInfo, PluginParamValue)>) {
        self.update_manual_params(|values| {
            *values = list
                .iter()
                .filter_map(|(info, value)| {
                    if !info.automatable() || !value.value.is_finite() {
                        return None;
                    }
                    let manual = if self.is_automated(info.id) {
                        values.get(&info.id).copied()?
                    } else {
                        value.value.clamp(0.0, 1.0)
                    };
                    Some((info.id, manual))
                })
                .collect();
            true
        });
        self.update_params(|table| table.load(list));
    }

    /// Bridge side: replace or update the table.
    pub fn update_params(&self, update: impl FnOnce(&mut PluginParamTable)) {
        if let Ok(mut table) = self.params.lock() {
            update(&mut table);
        }
    }

    /// Ask the worker to report every value that moved on its own.
    pub fn request_param_refresh(&self) {
        self.refresh_request.store(true, Ordering::Release);
    }

    pub fn take_param_refresh(&self) -> bool {
        self.refresh_request.swap(false, Ordering::AcqRel)
    }

    pub fn mark_state_dirty(&self) {
        self.dirty_notice.store(true, Ordering::Release);
        self.update_params(|table| table.dirty = true);
    }

    pub fn take_dirty_notice(&self) -> bool {
        self.dirty_notice.swap(false, Ordering::AcqRel)
    }

    /// Sequence shared by worker notices and direct parameter gestures.
    pub fn next_touch_sequence() -> u64 {
        static TOUCH_SEQUENCE: AtomicU64 = AtomicU64::new(0);
        TOUCH_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    }

    /// Forward native-editor changes as observations. The worker already
    /// applied the gesture so observations must not send a new DSP event.
    fn observe_editor_param(&self, id: u32, value: f64, origin: ParamChangeOrigin) {
        if value.is_finite()
            && let Ok(mut ring) = self.param_sender.lock()
            && let Ok(mut unsent) = self.unsent_params.lock()
        {
            if origin == ParamChangeOrigin::Editor {
                // The plug-in has this newer value already.
                unsent.queued.remove(&id);
                unsent.dropped.remove(&id);
            }
            let _ = ring.push(LiveParamChange {
                id,
                value: value.clamp(0.0, 1.0),
                origin,
                serial: 0,
            });
        }
    }

    pub fn report_params(&self, report: &[PluginParamValue]) {
        self.update_params(|table| {
            table.apply_report(report);
        });
        // The low 33 bits hold param ID + 1, including u32::MAX. The high
        // 31 bits detect any intervening automation ownership change.
        let pending = self.editor_baseline_pending.load(Ordering::Acquire);
        let param = pending & ((1_u64 << 33) - 1);
        let generation = (pending >> 33) as u32;
        if let Some(value) = report.iter().find(|value| u64::from(value.id) + 1 == param)
            && self
                .editor_baseline_pending
                .compare_exchange(pending, 0, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
        {
            if self.is_automated(value.id) || generation != self.editor_baseline_generation() {
                return;
            }
            if value.value.is_finite() {
                let manual = value.value.clamp(0.0, 1.0);
                self.update_manual_params(|values| values.insert(value.id, manual) != Some(manual));
            }
            self.observe_editor_param(
                value.id,
                value.value,
                ParamChangeOrigin::UnconfirmedEditorReport,
            );
        }
    }

    pub fn mark_param_touched(&self, id: u32, report: &[PluginParamValue]) {
        if let Some(value) = report.iter().find(|value| value.id == id) {
            self.editor_baseline_pending.store(0, Ordering::Release);
            if value.value.is_finite() {
                let value = value.value.clamp(0.0, 1.0);
                self.update_manual_params(|values| values.insert(id, value) != Some(value));
                self.observe_editor_param(id, value, ParamChangeOrigin::Editor);
            }
        } else {
            // An unpaired touch during automation cannot establish whether a
            // later report is a manual edit or a delayed automation echo.
            let generation = self.editor_baseline_generation();
            let pending = if self.is_automated(id) {
                0
            } else {
                (u64::from(generation) << 33) | (u64::from(id) + 1)
            };
            self.editor_baseline_pending
                .store(pending, Ordering::Release);
            if let Some(Some(value)) =
                self.with_params(|table| table.get(id).map(|param| param.value))
            {
                self.observe_editor_param(id, value, ParamChangeOrigin::UnconfirmedEditorReport);
            }
        }
        if let Ok(mut notice) = self.touched_notice.lock() {
            *notice = Some((Self::next_touch_sequence(), id));
        }
    }

    fn editor_baseline_generation(&self) -> u32 {
        self.automation_generation.load(Ordering::SeqCst) & 0x7fff_ffff
    }

    pub fn take_touched_notice(&self) -> Option<(u64, u32)> {
        self.touched_notice.lock().ok()?.take()
    }

    /// Whether a value moved since the last call (then clear the mark).
    pub fn take_params_dirty(&self) -> bool {
        self.params
            .lock()
            .is_ok_and(|mut table| std::mem::take(&mut table.dirty))
    }

    /// Ask the worker to show the plug-in's editor in a window titled
    /// `title` (UI thread). Opening never touches the audio callback.
    pub fn open_editor(&self, title: impl Into<String>) {
        if let Ok(mut slot) = self.editor_command.lock() {
            *slot = Some(EditorCommand::Open {
                title: title.into(),
            });
            self.editor_state
                .store(EditorState::Opening as u8, Ordering::Release);
        }
    }

    /// Ask the worker to close the editor window (UI thread).
    pub fn close_editor(&self) {
        if let Ok(mut slot) = self.editor_command.lock() {
            *slot = Some(EditorCommand::Close);
        }
    }

    /// Bridge side: the command to send next, if any.
    pub fn take_editor_command(&self) -> Option<EditorCommand> {
        self.editor_command.lock().ok()?.take()
    }

    /// Whether a command is waiting for the bridge.
    pub fn editor_command_pending(&self) -> bool {
        self.editor_command.lock().is_ok_and(|slot| slot.is_some())
    }

    /// Identifies the worker behind this handle: a rebuilt graph starts new
    /// workers, each with its own id.
    pub fn worker_id(&self) -> usize {
        self.worker_id
    }

    pub fn editor_state(&self) -> EditorState {
        EditorState::from_u8(self.editor_state.load(Ordering::Acquire))
    }

    /// Bridge side: record what the worker reported.
    pub fn set_editor_state(&self, state: EditorState) {
        self.editor_state.store(state as u8, Ordering::Release);
    }

    /// Bridge side: the editor could not open.
    pub fn set_editor_failed(&self, failure: EditorFailure) {
        self.editor_failure.store(failure as u32, Ordering::Relaxed);
        self.set_editor_state(EditorState::Failed);
    }

    /// Why the last open failed, when it did.
    pub fn editor_failure(&self) -> Option<EditorFailure> {
        (self.editor_state() == EditorState::Failed)
            .then(|| EditorFailure::from_value(self.editor_failure.load(Ordering::Relaxed)))
    }
}

pub struct LivePluginEffect {
    bridge_delay: usize,
    /// Padding chosen for the worker transport, before any extra that long
    /// device callbacks need.
    base_bridge_delay: usize,
    /// Silent until this position while longer padding takes effect.
    resume_at: u64,
    to_worker: Producer<LiveAudioBlock>,
    from_worker: Consumer<LiveAudioBlock>,
    pending_input: [StereoFrame; LIVE_BLOCK],
    /// Key samples for the plug-in's second input port / aux bus. Fixed array
    /// so the audio callback stays allocation-free.
    pending_sidechain: [StereoFrame; LIVE_BLOCK],
    /// Key slot in `KeyInputs`; `usize::MAX` when this insert is unkeyed.
    sidechain_slot: usize,
    pending_midi: Box<[LiveMidiEvent]>,
    pending_midi_reset: Box<[bool]>,
    pending_midi_superseded: Box<[bool]>,
    pending_midi_droppable: Box<[bool]>,
    pending_midi_count: u16,
    /// Known non-default controller state since construction/reset so clean
    /// rest messages can be reclaimed when a packet reaches capacity.
    cc_dirty: [u128; 16],
    bend_dirty: [bool; 16],
    pressure_dirty: [bool; 16],
    sustain_dirty: [bool; 16],
    /// Graph-reset controller rests at offset zero are superseded by the
    /// Arrangement chase state emitted immediately afterwards.
    reset_rest_window: bool,
    /// RPN selection and configured bend range remembered across a Seek
    /// reset so Session graphs can restore their pitch-bend sensitivity.
    rpn_msb: [u8; 16],
    rpn_lsb: [u8; 16],
    bend_range_setup: [Option<u8>; 16],
    param_input: Consumer<LiveParamChange>,
    manual_params_slot: usize,
    pending_params: [LiveParamEvent; LIVE_PARAM_CAPACITY],
    pending_param_count: u8,
    /// Newest `LiveParamChange::serial` taken from the ring.
    param_serial: u64,
    /// Identity of the insert this bridge runs (`ClapLiveInsert::uid`), so
    /// automation commands find it in the node's rack. 0 when unset.
    key: u64,
    /// Stable running-worker identity the UI stamps before the graph is
    /// built (`live_adoption_key`). A live swap adopts the old graph's
    /// effect with the same non-zero key (`EffectRack::adopt_live_from`),
    /// so its worker process and bridge survive the edit. 0 never adopts.
    runtime_key: u64,
    ramps: [ParamRamp; MAX_PARAM_RAMPS],
    memory: [(u32, f64); PARAM_MEMORY],
    memory_len: usize,
    memory_next: usize,
    selected_output: Box<Option<LiveAudioBlock>>,
    next_output: Box<Option<LiveAudioBlock>>,
    prepared_output: bool,
    audible_latency: Option<u32>,
    dry: Box<[StereoFrame]>,
    position: u64,
    sequence_base: u64,
    stop: Arc<AtomicBool>,
    /// Total fallback/overflow counter retained for existing telemetry.
    missed_blocks: Arc<AtomicU64>,
    /// Worker replies missing at their sequenced output deadline, including
    /// offline-wait deadline expiry. Distinct from substituted worker blocks.
    schedule_misses: Arc<AtomicU64>,
    /// Processing blocks returned by the worker flagged as substituted.
    substituted_blocks: Arc<AtomicU64>,
    control: LivePluginControl,
    /// False in every playback graph. True only for a graph rendered on the
    /// export thread, where waiting cannot block an audio callback.
    offline_wait: bool,
    offline_failed: bool,
    transport: PluginTransport,
    next_transport: PluginTransport,
}
impl std::fmt::Debug for LivePluginEffect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LivePluginEffect")
            .field("position", &self.position)
            .field("missed_blocks", &self.missed_blocks.load(Ordering::Relaxed))
            .field("offline_wait", &self.offline_wait)
            .finish()
    }
}
impl Drop for LivePluginEffect {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl LivePluginEffect {
    pub(crate) fn app_work(&self) -> crate::graph::shared::AppWorkItem {
        let stop: std::sync::Weak<AtomicBool> = Arc::downgrade(&self.stop);
        stop
    }

    /// Distance to the first frame of the next worker block.
    pub(crate) fn frames_until_block_start(&self) -> usize {
        let position_in_block = (self.position % LIVE_BLOCK as u64) as usize;
        (LIVE_BLOCK - position_in_block) % LIVE_BLOCK
    }

    /// Set transport metadata for the block starting at the next boundary.
    pub fn set_transport(&mut self, transport: PluginTransport) {
        self.next_transport = transport;
    }

    /// Make this bridge wait for each matching worker block. This must only be
    /// used by non-realtime rendering; normal playback remains lock-free and
    /// bounded exactly as before.
    pub fn enable_offline_wait(&mut self) {
        self.offline_wait = true;
    }

    /// Called on the audio callback before the frame's render. Events are
    /// sample-aligned inside the next 128-frame plug-in block, without allocation.
    pub fn midi(&mut self, channel: u8, message: LiveMidiMessage) {
        if channel >= 16 {
            return;
        }
        match message {
            LiveMidiMessage::ControlChange(101, value) => {
                self.rpn_msb[usize::from(channel)] = value.min(127);
            }
            LiveMidiMessage::ControlChange(100, value) => {
                self.rpn_lsb[usize::from(channel)] = value.min(127);
            }
            LiveMidiMessage::ControlChange(6, value)
                if self.rpn_msb[usize::from(channel)] == 0
                    && self.rpn_lsb[usize::from(channel)] == 0 =>
            {
                self.bend_range_setup[usize::from(channel)] = Some(value.min(127));
            }
            LiveMidiMessage::ControlChange(121, _) | LiveMidiMessage::ChannelPanic => {
                self.rpn_msb[usize::from(channel)] = 127;
                self.rpn_lsb[usize::from(channel)] = 127;
            }
            LiveMidiMessage::Panic => {
                self.rpn_msb = [127; 16];
                self.rpn_lsb = [127; 16];
            }
            _ => {}
        }
        let (kind, note, velocity) = match message {
            LiveMidiMessage::NoteOn(note, velocity) if note < 128 => {
                (u8::from(velocity != 0), note, velocity.min(127))
            }
            LiveMidiMessage::NoteOff(note) if note < 128 => (0, note, 0),
            LiveMidiMessage::Panic => (2, 0, 0),
            LiveMidiMessage::Sustain(value) => (3, 64, value.min(127)),
            LiveMidiMessage::PitchBend(value) if value < 16_384 => {
                (4, (value & 127) as u8, (value >> 7) as u8)
            }
            LiveMidiMessage::ChannelPanic => (5, 0, 0),
            LiveMidiMessage::ControlChange(64, value) => (3, 64, value.min(127)),
            LiveMidiMessage::ControlChange(controller, value) if controller < 128 => {
                (6, controller, value.min(127))
            }
            LiveMidiMessage::PolyPressure(key, value) if key < 128 => (8, key, value.min(127)),
            LiveMidiMessage::ChannelPressure(value) => (7, 0, value.min(127)),
            _ => return,
        };
        let event = LiveMidiEvent {
            offset: (self.position % LIVE_BLOCK as u64) as u8,
            note,
            velocity,
            channel,
            kind,
        };
        // Repeated identical controller events at the same frame (for
        // example graph-reset rests followed by chase rests) add no state.
        // When a chase state changes a graph-reset rest at the same offset,
        // replace the stale rest; ordinary same-offset controller sequences
        // (RPN selection, returning bends) remain untouched.
        let is_reset_rest = self.reset_rest_window
            && matches!(event.kind, 3 | 4 | 6 | 7)
            && match event.kind {
                3 => event.velocity == 0,
                4 => event.note == 0 && event.velocity == 64,
                6 => {
                    (event.channel == 0 && event.note == 1 && event.velocity == 0)
                        || (event.channel > 0 && event.note == 74 && event.velocity == 64)
                }
                7 => event.velocity == 0,
                _ => false,
            };
        if self.reset_rest_window && !is_reset_rest {
            self.reset_rest_window = false;
        }
        if matches!(event.kind, 3 | 4 | 6 | 7 | 8) {
            let len = usize::from(self.pending_midi_count);
            let mut note_between = false;
            for index in (0..len).rev() {
                let prior = self.pending_midi[index];
                // State-invalidating messages end the comparison window:
                // a bend after panic/channel panic/reset is a new state even
                // when its value matches a pre-barrier event.
                if prior.kind == 2
                    || (prior.kind == 5 && prior.channel == event.channel)
                    || (prior.kind == 6 && prior.note == 121 && prior.channel == event.channel)
                {
                    break;
                }
                if prior.kind <= 1 {
                    note_between = true;
                    continue;
                }
                let same_controller = prior.channel == event.channel
                    && prior.kind == event.kind
                    && (event.kind == 4 || prior.note == event.note);
                if same_controller {
                    // A new note lifecycle on the same channel/key creates a
                    // fresh voice: its pressure must not be deduplicated
                    // against the previous voice's identical pressure.
                    if prior.offset == event.offset
                        && prior.note == event.note
                        && prior.velocity == event.velocity
                        && !(event.kind == 8 && note_between)
                    {
                        return;
                    }
                    if prior.offset == event.offset
                        && self.pending_midi_reset[index]
                        && !note_between
                    {
                        // A chase value replaces this graph-reset rest. Keep
                        // both until capacity needs the slot so ordinary
                        // seek packets retain their historical event counts.
                        self.pending_midi_superseded[index] = true;
                    }
                    break;
                }
            }
        }
        let droppable = matches!(event.kind, 3 | 4 | 6 | 7) && self.track_controller_state(&event);
        let mut index = usize::from(self.pending_midi_count);
        if index >= LIVE_MIDI_CAPACITY {
            // Reclaim only superseded graph-reset rests and verified clean
            // rest messages (in-place, bounded, no allocation).
            let len = usize::from(self.pending_midi_count);
            let mut write = 0;
            for read in 0..len {
                if self.pending_midi_superseded[read] || self.pending_midi_droppable[read] {
                    continue;
                }
                if write != read {
                    self.pending_midi[write] = self.pending_midi[read];
                    self.pending_midi_reset[write] = self.pending_midi_reset[read];
                    self.pending_midi_superseded[write] = self.pending_midi_superseded[read];
                    self.pending_midi_droppable[write] = self.pending_midi_droppable[read];
                }
                write += 1;
            }
            for slot in write..len {
                self.pending_midi_reset[slot] = false;
                self.pending_midi_superseded[slot] = false;
                self.pending_midi_droppable[slot] = false;
            }
            self.pending_midi_count = write as u16;
            index = write;
        }
        if index >= LIVE_MIDI_CAPACITY {
            // Drop later events and silence all channels after the retained prefix.
            self.pending_midi[LIVE_MIDI_CAPACITY - 1] = LiveMidiEvent { kind: 2, ..event };
            self.pending_midi_reset[LIVE_MIDI_CAPACITY - 1] = false;
            self.pending_midi_superseded[LIVE_MIDI_CAPACITY - 1] = false;
            self.pending_midi_droppable[LIVE_MIDI_CAPACITY - 1] = false;
            self.missed_blocks.fetch_add(1, Ordering::Relaxed);
            return;
        }
        self.pending_midi[index] = event;
        self.pending_midi_reset[index] = is_reset_rest;
        self.pending_midi_superseded[index] = false;
        self.pending_midi_droppable[index] = droppable;
        // `index < LIVE_MIDI_CAPACITY <= u16::MAX`, so the count neither
        // wraps nor overflows in debug builds when the packet is saturated.
        self.pending_midi_count = index as u16 + 1;
    }

    /// Track whether a controller event changes known non-default state.
    /// Returns true when the event is a rest message equal to already-known
    /// rest state, making it safe to reclaim under packet pressure. RPN and
    /// mode-message controllers are never classified as droppable.
    fn track_controller_state(&mut self, event: &LiveMidiEvent) -> bool {
        let channel = usize::from(event.channel & 15);
        match event.kind {
            3 => {
                let rest = event.velocity == 0;
                let prior = self.sustain_dirty[channel];
                self.sustain_dirty[channel] = !rest;
                rest && !prior
            }
            4 => {
                let rest = event.note == 0 && event.velocity == 64;
                let prior = self.bend_dirty[channel];
                self.bend_dirty[channel] = !rest;
                rest && !prior
            }
            7 => {
                let rest = event.velocity == 0;
                let prior = self.pressure_dirty[channel];
                self.pressure_dirty[channel] = !rest;
                rest && !prior
            }
            6 => {
                let cc = event.note;
                if matches!(cc, 0 | 6 | 32 | 38 | 96..=101 | 120..=127) {
                    return false;
                }
                let target = daw_core::ControllerTarget::Cc(cc);
                let mut rest_raw = target.to_raw(target.default_value());
                if event.channel > 0 && cc == 74 {
                    rest_raw = 64;
                }
                let rest = u16::from(event.velocity) == rest_raw;
                let bit = 1_u128 << cc;
                let prior = self.cc_dirty[channel] & bit != 0;
                if rest {
                    self.cc_dirty[channel] &= !bit;
                } else {
                    self.cc_dirty[channel] |= bit;
                }
                rest && !prior
            }
            _ => false,
        }
    }

    /// Set parameter `id` to a normalized value at the current frame. The
    /// change reaches the plug-in at this frame's offset inside its block.
    /// A second change of the same parameter at the same frame replaces the
    /// first. Allocation-free; drops (and counts) events past capacity.
    pub fn param(&mut self, id: u32, value: f64) {
        if !value.is_finite() {
            return;
        }
        let offset = (self.position % LIVE_BLOCK as u64) as u8;
        self.push_param(LiveParamEvent {
            offset,
            id,
            value: value.clamp(0.0, 1.0),
        });
    }

    pub fn set_key(&mut self, key: u64) {
        self.key = key;
    }

    pub fn key(&self) -> u64 {
        self.key
    }

    pub fn mark_session_automation(&self) {
        self.control
            .session_automation_used
            .store(true, Ordering::Release);
    }

    /// Bind this insert to a key route slot. Called on the control thread
    /// while compiling the graph; the audio thread only reads it.
    pub fn set_sidechain_slot(&mut self, slot: usize) {
        // `usize::MAX` is the unkeyed sentinel used by adoption placeholders.
        // Any other out-of-range value is treated as unkeyed by
        // `has_sidechain`, so the audio thread never indexes past `KeyInputs`.
        self.sidechain_slot = slot;
    }

    /// Whether a graph key route can feed this insert's second input.
    #[inline]
    pub fn has_sidechain(&self) -> bool {
        self.sidechain_slot < crate::effects::KEY_SLOTS
    }

    #[inline]
    pub fn sidechain_slot(&self) -> usize {
        self.sidechain_slot
    }

    /// One sample with a separate key input. The key never enters the
    /// primary input buffer; both travel in the same 128-frame IPC block.
    #[inline]
    pub fn process_with_key(&mut self, input: StereoFrame, key: StereoFrame) -> StereoFrame {
        if self.has_sidechain() {
            self.pending_sidechain[self.position as usize % LIVE_BLOCK] = key;
        }
        self.process(input)
    }

    /// Stamp the stable running-worker identity used for live-swap adoption.
    /// Control thread, before the effect enters a graph.
    pub fn set_runtime_key(&mut self, runtime_key: u64) {
        self.runtime_key = runtime_key;
    }

    pub fn runtime_key(&self) -> u64 {
        self.runtime_key
    }

    fn remember(&mut self, id: u32, value: f64) {
        if let Some(slot) = self.memory[..self.memory_len]
            .iter_mut()
            .find(|(known, _)| *known == id)
        {
            slot.1 = value;
            return;
        }
        if self.memory_len < PARAM_MEMORY {
            self.memory[self.memory_len] = (id, value);
            self.memory_len += 1;
        } else {
            self.memory[self.memory_next] = (id, value);
            self.memory_next = (self.memory_next + 1) % PARAM_MEMORY;
        }
    }

    fn remembered(&self, id: u32) -> Option<f64> {
        self.memory[..self.memory_len]
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, value)| *value)
    }

    /// Automation: move parameter `id` to `target` (normalized) linearly over
    /// `frames` frames starting at this frame, or at once when `frames` is 0.
    /// The plug-in gets a value every [`PARAM_RAMP_STEP`] frames and exactly
    /// `target` at the end frame's offset. Allocation-free.
    pub fn automate(&mut self, id: u32, target: f64, frames: u32) {
        if !target.is_finite() {
            return;
        }
        let target = target.clamp(0.0, 1.0);
        self.remember_automation_owner(id);
        let existing = self
            .ramps
            .iter()
            .position(|ramp| ramp.active && ramp.id == id);
        if frames == 0 {
            if let Some(at) = existing {
                self.ramps[at].active = false;
            }
            self.param(id, target);
            return;
        }
        // A segment that starts where the previous one ends: finish that one
        // first, so its end value lands on this exact frame.
        let from = match existing.map(|at| self.ramps[at]) {
            Some(old) => {
                let elapsed = self.position.saturating_sub(old.start);
                if elapsed >= old.frames {
                    self.param(id, old.to);
                    old.to
                } else {
                    old.value_at(elapsed)
                }
            }
            None => self.remembered(id).unwrap_or(target),
        };
        let slot = self.ramp_slot(existing);
        self.ramps[slot] = ParamRamp {
            active: true,
            id,
            from,
            to: target,
            start: self.position,
            frames: u64::from(frames),
            span: None,
        };
    }

    pub(crate) fn automate_curve(&mut self, id: u32, span: AutomationSpan) {
        self.automate(id, f64::from(span.value_at(0)), 0);
        let slot = self.ramp_slot(None);
        self.ramps[slot] = ParamRamp {
            active: true,
            id,
            to: f64::from(span.target()),
            start: self.position,
            frames: span.remaining(),
            span: Some(span),
            ..ParamRamp::default()
        };
    }

    fn remember_automation_owner(&self, id: u32) {
        if !self.control.is_automated(id)
            && let Some(slot) = self
                .control
                .automation_ids
                .iter()
                .find(|slot| slot.load(Ordering::Relaxed) == 0)
        {
            slot.store(u64::from(id) + 1, Ordering::SeqCst);
            // A value still awaited from an idle touch can now be an echo.
            self.control
                .automation_generation
                .fetch_add(1, Ordering::SeqCst);
        }
    }

    pub(crate) fn retain_automation(&mut self, mut retained: impl FnMut(u32) -> bool) {
        for ramp in &mut self.ramps {
            if ramp.active && !retained(ramp.id) {
                ramp.active = false;
            }
        }
        self.control
            .manual_params_snapshots
            .refresh(&mut self.manual_params_slot);
        for index in 0..self.control.automation_ids.len() {
            let owner = self.control.automation_ids[index].load(Ordering::Relaxed);
            if owner != 0 && !retained((owner - 1) as u32) {
                let id = (owner - 1) as u32;
                if let Some(value) = self
                    .control
                    .manual_params_snapshots
                    .read(self.manual_params_slot, id)
                {
                    self.param(id, value);
                }
                self.control
                    .automation_generation
                    .fetch_add(1, Ordering::SeqCst);
                self.control.automation_ids[index].store(0, Ordering::SeqCst);
            }
        }
    }

    fn ramp_slot(&self, existing: Option<usize>) -> usize {
        existing
            .or_else(|| self.ramps.iter().position(|ramp| !ramp.active))
            .unwrap_or_else(|| {
                // More ramps than slots: the one ending first gives way.
                self.missed_blocks.fetch_add(1, Ordering::Relaxed);
                (0..MAX_PARAM_RAMPS)
                    .min_by_key(|&at| self.ramps[at].start.saturating_add(self.ramps[at].frames))
                    .unwrap_or(0)
            })
    }

    /// Send the values of running ramps due at this frame.
    fn advance_ramps(&mut self) {
        for at in 0..MAX_PARAM_RAMPS {
            let ramp = self.ramps[at];
            if !ramp.active {
                continue;
            }
            let elapsed = self.position.saturating_sub(ramp.start);
            if elapsed == 0 {
                continue;
            }
            let done = elapsed >= ramp.frames;
            let update = ramp.span.map_or_else(
                || elapsed.is_multiple_of(PARAM_RAMP_STEP),
                |span| span.plugin_update_due(elapsed, PARAM_RAMP_STEP),
            );
            if done || update {
                let value = if done {
                    ramp.to
                } else {
                    ramp.value_at(elapsed)
                };
                self.param(ramp.id, value);
            }
            if done {
                self.ramps[at].active = false;
            }
        }
    }

    fn push_param(&mut self, event: LiveParamEvent) -> bool {
        self.remember(event.id, event.value);
        let count = usize::from(self.pending_param_count);
        if let Some(existing) = self.pending_params[..count]
            .iter_mut()
            .find(|pending| pending.id == event.id && pending.offset == event.offset)
        {
            existing.value = event.value;
            return true;
        }
        if count == LIVE_PARAM_CAPACITY {
            self.missed_blocks.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        self.pending_params[count] = event;
        self.pending_param_count += 1;
        true
    }

    /// Move UI parameter changes into the block being assembled. Called at
    /// the first frame of each block; leaves the rest queued when full.
    fn drain_ui_params(&mut self) {
        while usize::from(self.pending_param_count) < LIVE_PARAM_CAPACITY {
            let Ok(change) = self.param_input.pop() else {
                break;
            };
            if change.origin == ParamChangeOrigin::UnconfirmedEditorReport
                && self.control.is_automated(change.id)
            {
                continue;
            }
            if change.origin == ParamChangeOrigin::Host {
                self.param_serial = change.serial;
                self.push_param(LiveParamEvent {
                    offset: 0,
                    id: change.id,
                    value: change.value,
                });
            } else {
                self.remember(change.id, change.value);
            }
        }
    }

    pub fn note_on(&mut self, note: u8, velocity: u8) {
        self.midi(0, LiveMidiMessage::NoteOn(note, velocity));
    }

    pub fn note_off(&mut self, note: u8) {
        self.midi(0, LiveMidiMessage::NoteOff(note));
    }

    pub fn all_notes_off(&mut self) {
        self.midi(0, LiveMidiMessage::Panic);
    }

    /// Choose the same sequenced reply for PDC and audio, before any node
    /// in this span runs. Standalone bridge callers also prepare on demand.
    pub(crate) fn prepare_output(&mut self) {
        if self.prepared_output
            || self.position < self.bridge_delay as u64
            || self.position < self.resume_at
            || !self.position.is_multiple_of(LIVE_BLOCK as u64)
        {
            return;
        }
        self.prepared_output = true;
        let output_frame = self.position - self.bridge_delay as u64;
        let expected = self.sequence_base + output_frame / LIVE_BLOCK as u64;
        *self.selected_output = None;
        // Playback performs at most 64 lock-free reads. An export may
        // wait for its fresh worker, but only to a fixed deadline.
        let deadline = self
            .offline_wait
            .then(|| std::time::Instant::now() + OFFLINE_BLOCK_DEADLINE);
        loop {
            let next = self
                .next_output
                .take()
                .or_else(|| self.from_worker.pop().ok());
            if let Some(block) = next {
                if block.sequence < expected {
                    continue;
                }
                if block.sequence == expected {
                    if let Some(timing) = block.timing {
                        self.audible_latency = Some(timing.latency);
                    }
                    *self.selected_output = Some(block);
                } else {
                    *self.next_output = Some(block);
                }
                break;
            }
            if self.offline_failed
                || deadline.is_none_or(|limit| std::time::Instant::now() >= limit)
            {
                break;
            }
            // This branch is unreachable in a realtime graph.
            std::thread::sleep(Duration::from_micros(100));
        }
        if self.selected_output.is_none() {
            self.missed_blocks.fetch_add(1, Ordering::Relaxed);
            self.schedule_misses.fetch_add(1, Ordering::Relaxed);
            self.offline_failed |= self.offline_wait;
        }
    }

    /// Select bridge padding before the effect enters a graph.
    pub fn set_bridge_delay_blocks(&mut self, blocks: usize) {
        assert_eq!(self.position, 0);
        assert!((1..=4).contains(&blocks));
        self.base_bridge_delay = blocks * LIVE_BLOCK;
        self.bridge_delay = self.base_bridge_delay;
    }

    /// Pad far enough that a reply is never needed by the same device
    /// callback that sent its input. `largest` is the longest callback seen
    /// and `granularity` the common divisor of all of them and `LIVE_BLOCK`.
    /// Delay compensation follows the new value from the next span. An
    /// export waits for its worker, so it keeps the transport's padding.
    pub(crate) fn cover_callback(&mut self, largest: usize, granularity: usize) {
        if self.offline_wait {
            return;
        }
        let needed = (largest + LIVE_BLOCK - granularity).div_ceil(LIVE_BLOCK) * LIVE_BLOCK;
        let delay = self.base_bridge_delay.max(needed.min(MAX_BRIDGE_PADDING));
        // Longer padding would read replies that have already played, and
        // fill the hole with repeated dry input. Stay silent for the added
        // frames, then carry on from the next unplayed one.
        if delay > self.bridge_delay
            && (self.position >= self.bridge_delay as u64 || self.position < self.resume_at)
        {
            let added = (delay - self.bridge_delay) as u64;
            self.resume_at = self.resume_at.max(self.position) + added;
        } else if delay < self.bridge_delay {
            // Only the second callback of a stream shortens it, before any
            // reply has played. Start on a whole reply, not partway into one.
            let delay = delay as u64;
            self.resume_at = if self.position > delay {
                delay + (self.position - delay).next_multiple_of(LIVE_BLOCK as u64)
            } else {
                0
            };
        }
        self.bridge_delay = delay;
    }

    /// Combine the worker padding with the intrinsic latency of its selected reply.
    pub fn declared_latency_samples(&mut self) -> usize {
        self.bridge_delay + self.audible_latency() as usize
    }

    /// Build-time reservation for a deadline fallback with the same delay
    /// as the worker output. Neither reporting latency nor seeking allocates.
    pub(crate) fn prepare_dry_history(&mut self) {
        let delay = self.declared_latency_samples();
        let capacity = crate::graph::pdc::history_capacity(delay);
        if capacity > self.dry.len() {
            self.dry = vec![StereoFrame::ZERO; capacity].into();
        }
    }

    pub(crate) fn audible_latency(&mut self) -> u32 {
        *self
            .audible_latency
            .get_or_insert_with(|| self.control.latency_samples())
    }

    /// One sample, strictly constant-time apart from bounded ring reads.
    /// The unprocessed dry fallback uses the same negotiated bridge delay,
    /// never an unaligned immediate bypass. Late plugin blocks are discarded.
    pub fn process(&mut self, input: StereoFrame) -> StereoFrame {
        let input_index = self.position as usize % LIVE_BLOCK;
        if input_index == 0 {
            self.transport = self.next_transport;
            self.drain_ui_params();
        }
        if self.ramps.iter().any(|ramp| ramp.active) {
            self.advance_ramps();
        }
        self.pending_input[input_index] = input;
        if input_index + 1 == LIVE_BLOCK {
            let block = LiveAudioBlock {
                sequence: self.sequence_base + self.position / LIVE_BLOCK as u64,
                transport: self.transport,
                timing: None,
                frames: self.pending_input,
                sidechain: self.pending_sidechain,
                has_sidechain: self.has_sidechain(),
                midi_count: self.pending_midi_count,
                midi: self
                    .pending_midi
                    .as_ref()
                    .try_into()
                    .expect("fixed live MIDI capacity"),
                param_count: self.pending_param_count,
                params: self.pending_params,
                param_serial: self.param_serial,
            };
            self.pending_midi_count = 0;
            self.pending_param_count = 0;
            if let Err(rtrb::PushError::Full(block)) = self.to_worker.push(block) {
                // A lost parameter change would leave the plug-in at a stale
                // value: carry them to frame zero of the next block.
                for event in block.param_events() {
                    self.push_param(LiveParamEvent {
                        offset: 0,
                        ..*event
                    });
                }
                // Carry a panic at frame zero of the next admitted block if
                // this block may have contained a lost note or pedal release.
                if block.midi_count != 0 {
                    self.pending_midi[0] = LiveMidiEvent {
                        kind: 2,
                        ..LiveMidiEvent::default()
                    };
                    self.pending_midi_reset[0] = false;
                    self.pending_midi_superseded[0] = false;
                    self.pending_midi_droppable[0] = false;
                    self.pending_midi_count = 1;
                }
                self.missed_blocks.fetch_add(1, Ordering::Relaxed);
            }
        }
        let dry_index = self.position as usize % self.dry.len();
        let result = if self.position >= self.bridge_delay as u64 && self.position >= self.resume_at
        {
            let output_frame = self.position - self.bridge_delay as u64;
            let index = output_frame as usize % LIVE_BLOCK;
            if index == 0 {
                self.prepare_output();
                self.prepared_output = false;
            }
            if let Some(block) = self.selected_output.as_ref() {
                block.frames[index]
            } else {
                let delay = self.declared_latency_samples();
                if self.position >= delay as u64 && delay <= self.dry.len() {
                    self.dry[(self.position as usize - delay) % self.dry.len()]
                } else {
                    StereoFrame::ZERO
                }
            }
        } else {
            StereoFrame::ZERO
        };
        self.dry[dry_index] = input;
        self.position = self.position.saturating_add(1);
        result
    }

    /// Total fallback/overflow blocks, including substituted worker blocks,
    /// deadline misses and bounded-capacity drops.
    pub fn missed_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.missed_blocks)
    }

    /// Worker replies missing at their sequenced output deadline (or offline
    /// wait deadline expiry), excluding on-time substituted blocks.
    pub fn schedule_miss_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.schedule_misses)
    }

    /// Processing blocks the worker itself flagged as substituted.
    pub fn substituted_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.substituted_blocks)
    }

    /// UI/worker-side control handle for native state and reported latency.
    /// The audio callback never calls into this handle.
    pub fn control(&self) -> LivePluginControl {
        self.control.clone()
    }

    pub fn reset(&mut self) {
        self.reset_with_midi_setup(true);
    }

    pub fn reset_with_midi_setup(&mut self, restore_midi_setup: bool) {
        // Increment the monotonic block epoch before resetting position so
        // buffered responses from the previous transport segment cannot be
        // mistaken for freshly processed plug-in audio after Seek.
        self.sequence_base = self
            .sequence_base
            .saturating_add(self.position / LIVE_BLOCK as u64 + LIVE_QUEUE_BLOCKS as u64 + 2);
        self.pending_input.fill(StereoFrame::ZERO);
        self.pending_sidechain.fill(StereoFrame::ZERO);
        self.pending_midi_count = 0;
        // A seek chases automation afresh; old segments end here.
        for ramp in &mut self.ramps {
            ramp.active = false;
        }
        // Parameter changes still apply after a seek: at the new block start.
        for event in &mut self.pending_params[..usize::from(self.pending_param_count)] {
            event.offset = 0;
        }
        self.position = 0;
        self.resume_at = 0;
        self.prepared_output = false;
        self.all_notes_off();
        // Session graphs have no Arrangement setup chase after their initial
        // Seek, so the reset restores remembered RPN setup itself. Arrangement
        // graphs replay setup through the sequencer chase and skip this path
        // to keep one effective delivery of each setup message.
        if restore_midi_setup {
            for channel in 0..16u8 {
                if let Some(semitones) = self.bend_range_setup[usize::from(channel)] {
                    for (controller, value) in daw_core::pitch_bend_range_rpn(semitones) {
                        self.midi(channel, LiveMidiMessage::ControlChange(controller, value));
                    }
                }
            }
        }
        *self.selected_output = None;
        *self.next_output = None;
        self.offline_failed = false;
        // reset_controllers() runs immediately after the reset and its rests
        // may be superseded at offset zero by the following Arrangement chase.
        self.reset_rest_window = true;
        // Avoid playing old effect tails after transport seek. The worker's
        // queued blocks carry old sequence numbers and will be discarded.
    }
}

pub struct LivePluginWorker {
    input: Consumer<LiveAudioBlock>,
    output: Producer<LiveAudioBlock>,
    stop: Arc<AtomicBool>,
    missed_blocks: Arc<AtomicU64>,
    substituted_blocks: Arc<AtomicU64>,
    control: LivePluginControl,
}
impl LivePluginWorker {
    pub fn recv(&mut self) -> Option<LiveAudioBlock> {
        self.input.pop().ok()
    }
    /// Return a block that the plug-in has processed, with its parameters.
    pub fn send(&mut self, block: LiveAudioBlock) -> bool {
        self.control
            .delivered_serial
            .fetch_max(block.param_serial, Ordering::AcqRel);
        self.output.push(block).is_ok()
    }
    /// Deliver the worker's time-aligned fallback and count it as a
    /// substituted processing block even when the process replied on time.
    pub fn send_substituted(&mut self, block: LiveAudioBlock) -> bool {
        self.missed_blocks.fetch_add(1, Ordering::Relaxed);
        self.substituted_blocks.fetch_add(1, Ordering::Relaxed);
        // The plug-in may not have processed this block's parameters.
        self.output.push(block).is_ok()
    }
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
    pub fn missed_blocks(&self) -> u64 {
        self.missed_blocks.load(Ordering::Relaxed)
    }
    pub fn control(&self) -> LivePluginControl {
        self.control.clone()
    }
}

pub fn live_plugin_pair() -> (LivePluginEffect, LivePluginWorker) {
    let _shared = crate::process::shared_scope();
    let (input_tx, input_rx) = RingBuffer::new(LIVE_QUEUE_BLOCKS);
    let (output_tx, output_rx) = RingBuffer::new(LIVE_QUEUE_BLOCKS);
    let stop = Arc::new(AtomicBool::new(false));
    let missed_blocks = Arc::new(AtomicU64::new(0));
    let schedule_misses = Arc::new(AtomicU64::new(0));
    let substituted_blocks = Arc::new(AtomicU64::new(0));
    let (param_tx, param_rx) = RingBuffer::new(PARAM_QUEUE);
    static NEXT_WORKER_ID: AtomicUsize = AtomicUsize::new(1);
    let control = LivePluginControl {
        state_request: Arc::new(AtomicBool::new(false)),
        dirty_notice: Arc::new(AtomicBool::new(false)),
        touched_notice: Arc::new(Mutex::new(None)),
        state_slot: Arc::new((Mutex::new(StateCapture::default()), Condvar::new())),
        latency_samples: Arc::new(AtomicU32::new(0)),
        tail_samples: Arc::new(AtomicU32::new(0)),
        params: Arc::new(Mutex::new(PluginParamTable::default())),
        manual_params: Arc::new(Mutex::new(ManualParamsWriter {
            values: std::collections::BTreeMap::new(),
            slot: 0,
        })),
        manual_params_snapshots: Arc::new(ManualParamSnapshots::new()),
        automation_ids: Arc::new(std::array::from_fn(|_| AtomicU64::new(0))),
        param_sender: Arc::new(Mutex::new(param_tx)),
        unsent_params: Arc::default(),
        delivered_serial: Arc::default(),
        editor_baseline_pending: Arc::new(AtomicU64::new(0)),
        automation_generation: Arc::new(AtomicU32::new(0)),
        session_automation_used: Arc::default(),
        refresh_request: Arc::new(AtomicBool::new(false)),
        editor_command: Arc::new(Mutex::new(None)),
        editor_state: Arc::new(AtomicU8::new(EditorState::Closed as u8)),
        worker_id: NEXT_WORKER_ID.fetch_add(1, Ordering::Relaxed),
        editor_failure: Arc::new(AtomicU32::new(0)),
    };
    let rt = LivePluginEffect {
        to_worker: input_tx,
        from_worker: output_rx,
        pending_input: [StereoFrame::ZERO; LIVE_BLOCK],
        pending_sidechain: [StereoFrame::ZERO; LIVE_BLOCK],
        sidechain_slot: usize::MAX,
        pending_midi: vec![LiveMidiEvent::default(); LIVE_MIDI_CAPACITY].into_boxed_slice(),
        pending_midi_reset: vec![false; LIVE_MIDI_CAPACITY].into_boxed_slice(),
        pending_midi_superseded: vec![false; LIVE_MIDI_CAPACITY].into_boxed_slice(),
        pending_midi_droppable: vec![false; LIVE_MIDI_CAPACITY].into_boxed_slice(),
        pending_midi_count: 0,
        cc_dirty: [0; 16],
        bend_dirty: [false; 16],
        pressure_dirty: [false; 16],
        sustain_dirty: [false; 16],
        reset_rest_window: false,
        rpn_msb: [127; 16],
        rpn_lsb: [127; 16],
        bend_range_setup: [None; 16],
        param_input: param_rx,
        manual_params_slot: 2,
        pending_params: [LiveParamEvent::default(); LIVE_PARAM_CAPACITY],
        pending_param_count: 0,
        param_serial: 0,
        key: 0,
        runtime_key: 0,
        ramps: [ParamRamp::default(); MAX_PARAM_RAMPS],
        memory: [(0, 0.0); PARAM_MEMORY],
        memory_len: 0,
        memory_next: 0,
        selected_output: Box::new(None),
        next_output: Box::new(None),
        prepared_output: false,
        audible_latency: None,
        bridge_delay: LIVE_DELAY,
        base_bridge_delay: LIVE_DELAY,
        resume_at: 0,
        dry: vec![StereoFrame::ZERO; LIVE_DELAY].into(),
        position: 0,
        sequence_base: 0,
        stop: Arc::clone(&stop),
        missed_blocks: Arc::clone(&missed_blocks),
        schedule_misses,
        substituted_blocks: Arc::clone(&substituted_blocks),
        control: control.clone(),
        offline_wait: false,
        offline_failed: false,
        transport: PluginTransport::default(),
        next_transport: PluginTransport::default(),
    };
    let worker = LivePluginWorker {
        input: input_rx,
        output: output_tx,
        stop,
        missed_blocks,
        substituted_blocks,
        control,
    };
    (rt, worker)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_midi_packet_preserves_offset_channel_and_expression() {
        let (mut audio, mut worker) = live_plugin_pair();
        for _ in 0..11 {
            audio.process(StereoFrame::ZERO);
        }
        audio.midi(6, LiveMidiMessage::NoteOn(50, 100));
        audio.midi(6, LiveMidiMessage::Sustain(127));
        audio.midi(6, LiveMidiMessage::PitchBend(9000));
        audio.midi(6, LiveMidiMessage::PolyPressure(50, 93));
        for _ in 11..LIVE_BLOCK - 1 {
            audio.process(StereoFrame::ZERO);
        }
        audio.midi(6, LiveMidiMessage::NoteOff(50));
        audio.midi(6, LiveMidiMessage::Sustain(0));
        audio.process(StereoFrame::ZERO);
        let block = worker.recv().unwrap();
        let mut packet = [0; LIVE_MIDI_PACKET_BYTES];
        packet[..LIVE_MIDI_COUNT_BYTES].copy_from_slice(&block.midi_count.to_le_bytes());
        for (index, event) in block
            .midi
            .iter()
            .take(usize::from(block.midi_count))
            .enumerate()
        {
            let at = LIVE_MIDI_COUNT_BYTES + index * LIVE_MIDI_EVENT_BYTES;
            packet[at..at + LIVE_MIDI_EVENT_BYTES].copy_from_slice(&event.to_wire());
        }
        let events = LiveMidiEvent::decode_packet(&packet)
            .unwrap()
            .map(|event| {
                let event = event.unwrap();
                (event.offset, event.channel, event.message())
            })
            .collect::<Vec<_>>();
        assert_eq!(
            events,
            [
                (11, 6, LiveMidiMessage::NoteOn(50, 100)),
                (11, 6, LiveMidiMessage::Sustain(127)),
                (11, 6, LiveMidiMessage::PitchBend(9000)),
                (11, 6, LiveMidiMessage::PolyPressure(50, 93)),
                (127, 6, LiveMidiMessage::NoteOff(50)),
                (127, 6, LiveMidiMessage::Sustain(0)),
            ]
        );
        packet[..LIVE_MIDI_COUNT_BYTES]
            .copy_from_slice(&((LIVE_MIDI_CAPACITY + 1) as u16).to_le_bytes());
        assert!(LiveMidiEvent::decode_packet(&packet).is_err());
    }

    #[test]
    fn transport_header_round_trips_and_reaches_the_worker_block() {
        let transport = PluginTransport {
            flags: transport_flags::PLAYING | transport_flags::RECORDING,
            time_signature_numerator: 7,
            time_signature_denominator: 8,
            tempo: 97.5,
            song_pos_beats: 12.25,
            song_pos_seconds: 6.125,
            bar_start_beats: 10.5,
            loop_start_beats: 8.0,
            loop_end_beats: 24.0,
            loop_start_seconds: 4.0,
            loop_end_seconds: 12.0,
            project_frame: 29_400,
            bar_number: 3,
        };
        assert_eq!(PluginTransport::decode(&transport.encode()), Ok(transport));
        let (mut effect, mut worker) = live_plugin_pair();
        effect.set_transport(transport);
        for _ in 0..LIVE_BLOCK {
            effect.process(StereoFrame::ZERO);
        }
        assert_eq!(worker.recv().unwrap().transport, transport);
    }

    #[test]
    fn transport_timeline_tracks_tempo_and_loop_positions_without_allocating_in_query() {
        let timeline = PluginTransportTimeline::new(
            48_000,
            &TempoMap::default(),
            TimeSignature::new(4, 4).unwrap(),
        );
        let transport = timeline.at(24_000, true, false, Some((0, 96_000)));
        assert!(transport.playing());
        assert!(transport.loop_active());
        assert_eq!(transport.time_signature_denominator, 4);
        assert!((transport.song_pos_beats - 1.0).abs() < 0.0001);
        assert_eq!(transport.project_frame, 24_000);
    }

    #[test]
    fn queue_overflow_carries_panic_until_a_block_is_admitted() {
        let (mut audio, mut worker) = live_plugin_pair();
        for _ in 0..LIVE_QUEUE_BLOCKS * LIVE_BLOCK {
            audio.process(StereoFrame::ZERO);
        }
        audio.midi(4, LiveMidiMessage::Sustain(0));
        for _ in 0..LIVE_BLOCK * 2 {
            audio.process(StereoFrame::ZERO);
        }
        while worker.recv().is_some() {}
        for _ in 0..LIVE_BLOCK {
            audio.process(StereoFrame::ZERO);
        }
        let block = worker.recv().unwrap();
        assert_eq!(block.midi_count, 1);
        assert_eq!(block.midi[0].offset, 0);
        assert_eq!(block.midi[0].message(), LiveMidiMessage::Panic);
    }

    #[test]
    fn live_processor_uses_isolated_worker_and_exact_delayed_fallback() {
        let (mut callback, mut worker) = live_plugin_pair();
        for n in 0..1_024 {
            let value = StereoFrame {
                left: n as f32 / 1_024.0,
                right: 0.0,
            };
            let output = callback.process(value);
            if n < LIVE_DELAY {
                assert_eq!(output, StereoFrame::ZERO);
            } else {
                let original = (n - LIVE_DELAY) as f32 / 1_024.0;
                // The worker returns a frame multiplied by 2.
                assert!((output.left - original * 2.0).abs() < 0.000001, "frame {n}");
            }
            if n % LIVE_BLOCK == LIVE_BLOCK - 1 {
                let in_block = worker.recv().expect("callback sent block without blocking");
                let mut result = in_block;
                for sample in &mut result.frames {
                    sample.left *= 2.0;
                }
                assert!(worker.send(result));
            }
        }
        assert!(!worker.stopped());
        drop(callback);
        assert!(worker.stopped());
    }

    #[test]
    fn on_time_worker_substitution_is_counted_and_stays_aligned() {
        let (mut callback, mut worker) = live_plugin_pair();
        let missed = callback.missed_counter();
        let schedule = callback.schedule_miss_counter();
        let substituted = callback.substituted_counter();
        for n in 0..(LIVE_DELAY + LIVE_BLOCK) {
            let value = StereoFrame {
                left: n as f32 + 1.0,
                right: 0.0,
            };
            let output = callback.process(value);
            if n >= LIVE_DELAY {
                assert_eq!(output.left, (n - LIVE_DELAY) as f32 + 1.0);
            }
            if n % LIVE_BLOCK == LIVE_BLOCK - 1 {
                let block = worker.recv().unwrap();
                if n == LIVE_BLOCK - 1 {
                    assert!(worker.send_substituted(block));
                } else {
                    assert!(worker.send(block));
                }
            }
        }
        assert_eq!(missed.load(Ordering::Relaxed), 1);
        assert_eq!(substituted.load(Ordering::Relaxed), 1);
        assert_eq!(
            schedule.load(Ordering::Relaxed),
            0,
            "an on-time substituted block is not a sequencing deadline miss"
        );
    }

    #[test]
    fn missing_worker_reply_counts_as_a_scheduling_deadline_miss_not_substitution() {
        let (mut callback, _worker) = live_plugin_pair();
        let missed = callback.missed_counter();
        let schedule = callback.schedule_miss_counter();
        let substituted = callback.substituted_counter();
        for _ in 0..2_048 {
            let _ = callback.process(StereoFrame::ZERO);
        }
        assert!(schedule.load(Ordering::Relaxed) > 0);
        assert_eq!(substituted.load(Ordering::Relaxed), 0);
        assert!(missed.load(Ordering::Relaxed) >= schedule.load(Ordering::Relaxed));
    }

    #[test]
    fn late_or_crashed_plugin_falls_back_to_aligned_dry_audio() {
        let (mut callback, _idle_worker) = live_plugin_pair();
        for n in 0..2_048 {
            let out = callback.process(StereoFrame {
                left: n as f32 / 2_048.0,
                right: -(n as f32 / 2_048.0),
            });
            if n >= LIVE_DELAY {
                let expected = (n - LIVE_DELAY) as f32 / 2_048.0;
                assert!((out.left - expected).abs() < 0.000001);
                assert!((out.right + expected).abs() < 0.000001);
            }
        }
    }
}

#[cfg(test)]
mod live_reset_tests {
    use super::*;

    #[test]
    fn transport_seek_never_replays_stale_clap_audio_from_previous_epoch() {
        let (mut callback, mut worker) = live_plugin_pair();
        for _ in 0..LIVE_BLOCK {
            callback.process(StereoFrame {
                left: 0.3,
                right: 0.3,
            });
        }
        let mut stale = worker.recv().expect("pre-seek audio was queued");
        stale.frames.fill(StereoFrame {
            left: 99.0,
            right: 99.0,
        });
        assert!(worker.send(stale));
        callback.reset();
        for n in 0..(LIVE_DELAY + LIVE_BLOCK) {
            let out = callback.process(StereoFrame {
                left: 0.2,
                right: 0.2,
            });
            let expected = if n < LIVE_DELAY { 0.0 } else { 0.2 };
            assert!(
                (out.left - expected).abs() < 1e-6,
                "frame {n} stale plugin output"
            );
        }
    }
}

#[cfg(test)]
mod live_state_control_tests {
    use super::*;

    #[test]
    fn state_request_is_bounded_and_returns_worker_bytes() {
        let (_callback, worker) = live_plugin_pair();
        let control = worker.control();
        let responder = control.clone();
        let thread = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < deadline {
                if let Some(id) = responder.take_state_request() {
                    responder.deliver_state(id, Ok(b"preset-bytes".to_vec()));
                    return;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        assert_eq!(
            control.capture_state(Duration::from_secs(1)).unwrap(),
            b"preset-bytes"
        );
        thread.join().unwrap();
    }

    #[test]
    fn a_late_state_reply_cannot_complete_the_next_capture() {
        let (_, worker) = live_plugin_pair();
        let control = worker.control();
        let take_request = || {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                if let Some(id) = control.take_state_request() {
                    break id;
                }
                assert!(std::time::Instant::now() < deadline, "no capture request");
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        std::thread::scope(|scope| {
            let original = scope.spawn(|| control.capture_state(Duration::from_millis(150)));
            let first_id = take_request();
            assert!(original.join().unwrap().is_err());
            let retry = scope.spawn(|| control.capture_state(Duration::from_secs(2)));
            let second_id = take_request();
            assert_ne!(first_id, second_id);
            control.deliver_state(first_id, Ok(b"stale".to_vec()));
            assert!(control.state_slot.0.lock().unwrap().answer.is_none());
            control.deliver_state(second_id, Ok(b"current".to_vec()));
            control.deliver_state(second_id, Err("duplicate".into()));
            assert_eq!(retry.join().unwrap().unwrap(), b"current");
        });
    }

    #[test]
    fn missing_worker_state_response_times_out_instead_of_blocking_save() {
        let (_callback, worker) = live_plugin_pair();
        let started = std::time::Instant::now();
        assert!(
            worker
                .control()
                .capture_state(Duration::from_millis(30))
                .is_err()
        );
        assert!(started.elapsed() < Duration::from_secs(1));
    }
}

#[cfg(test)]
mod live_instrument_event_tests {
    use super::*;
    #[test]
    fn notes_keep_exact_sample_offsets_in_fixed_size_audio_blocks() {
        let (mut effect, mut worker) = live_plugin_pair();
        effect.note_on(60, 100);
        for _ in 0..64 {
            effect.process(StereoFrame::ZERO);
        }
        effect.note_off(60);
        for _ in 64..LIVE_BLOCK {
            effect.process(StereoFrame::ZERO);
        }
        let block = worker.recv().unwrap();
        assert_eq!(block.midi_count, 2);
        assert_eq!(
            block.midi[0],
            LiveMidiEvent {
                offset: 0,
                note: 60,
                velocity: 100,
                kind: 1,
                channel: 0,
            }
        );
        assert_eq!(
            block.midi[1],
            LiveMidiEvent {
                offset: 64,
                note: 60,
                velocity: 0,
                kind: 0,
                channel: 0,
            }
        );
    }
    #[test]
    fn duplicate_controller_dedup_preserves_a_returning_pitch_bend() {
        let (mut effect, mut worker) = live_plugin_pair();
        for value in [8192, 8192, 8193, 8192] {
            effect.midi(1, LiveMidiMessage::PitchBend(value));
        }
        for _ in 0..LIVE_BLOCK {
            effect.process(StereoFrame::ZERO);
        }
        let block = worker.recv().unwrap();
        let bends: Vec<_> = block.midi[..usize::from(block.midi_count)]
            .iter()
            .map(|event| (u16::from(event.velocity) << 7) | u16::from(event.note))
            .collect();
        assert_eq!(bends, vec![8192, 8193, 8192]);
    }

    #[test]
    fn retriggered_voice_poly_pressure_survives_dedup() {
        let (mut effect, mut worker) = live_plugin_pair();
        effect.midi(1, LiveMidiMessage::NoteOn(60, 100));
        effect.midi(1, LiveMidiMessage::PolyPressure(60, 80));
        effect.midi(1, LiveMidiMessage::NoteOff(60));
        effect.midi(1, LiveMidiMessage::NoteOn(60, 100));
        effect.midi(1, LiveMidiMessage::PolyPressure(60, 80));
        for _ in 0..LIVE_BLOCK {
            effect.process(StereoFrame::ZERO);
        }
        let block = worker.recv().unwrap();
        let events = &block.midi[..usize::from(block.midi_count)];
        assert_eq!(
            events
                .iter()
                .map(|event| (event.kind, event.note, event.velocity))
                .collect::<Vec<_>>(),
            vec![
                (1, 60, 100),
                (8, 60, 80),
                (0, 60, 0),
                (1, 60, 100),
                (8, 60, 80)
            ],
            "a note lifecycle must break identical poly-pressure deduplication"
        );
    }

    #[test]
    fn duplicate_controller_dedup_stops_at_reset_barriers() {
        for (scene, barrier) in [
            (0, None),
            (1, Some(LiveMidiMessage::ChannelPanic)),
            (2, Some(LiveMidiMessage::ControlChange(121, 0))),
            (3, Some(LiveMidiMessage::Panic)),
        ] {
            let (mut effect, mut worker) = live_plugin_pair();
            let channel = (scene as u8) + 1;
            effect.midi(channel, LiveMidiMessage::PitchBend(12_288));
            if let Some(barrier) = barrier {
                effect.midi(channel, barrier);
            }
            effect.midi(channel, LiveMidiMessage::PitchBend(12_288));
            for _ in 0..LIVE_BLOCK {
                effect.process(StereoFrame::ZERO);
            }
            let block = worker.recv().unwrap();
            let bends: Vec<_> = block.midi[..usize::from(block.midi_count)]
                .iter()
                .filter(|event| event.kind == 4)
                .map(|event| (u16::from(event.velocity) << 7) | u16::from(event.note))
                .collect();
            let expected = if barrier.is_none() {
                vec![12_288]
            } else {
                vec![12_288, 12_288]
            };
            assert_eq!(
                bends, expected,
                "dedup barrier semantics failed in scene {scene}"
            );
        }
    }

    #[test]
    fn full_mpe_setup_burst_and_note_survive_one_block() {
        let (mut effect, mut worker) = live_plugin_pair();
        let setup: [(u8, u8); 6] = [(101, 0), (100, 0), (6, 48), (38, 0), (101, 127), (100, 127)];
        let mut expected = Vec::new();
        for channel in 0..16u8 {
            for (controller, value) in setup {
                effect.midi(channel, LiveMidiMessage::ControlChange(controller, value));
                expected.push(LiveMidiEvent {
                    offset: 0,
                    note: controller,
                    velocity: value,
                    channel,
                    kind: 6,
                });
            }
        }
        for _ in 0..40 {
            effect.process(StereoFrame::ZERO);
        }
        // Two member channels play the same pitch after the full setup burst.
        effect.midi(1, LiveMidiMessage::NoteOn(60, 100));
        effect.midi(2, LiveMidiMessage::NoteOn(60, 110));
        expected.push(LiveMidiEvent {
            offset: 40,
            note: 60,
            velocity: 100,
            channel: 1,
            kind: 1,
        });
        expected.push(LiveMidiEvent {
            offset: 40,
            note: 60,
            velocity: 110,
            channel: 2,
            kind: 1,
        });
        for _ in 40..LIVE_BLOCK {
            effect.process(StereoFrame::ZERO);
        }
        let block = worker.recv().unwrap();
        assert_eq!(usize::from(block.midi_count), expected.len());
        assert_eq!(
            &block.midi[..usize::from(block.midi_count)],
            expected.as_slice(),
            "the full MPE setup burst and member-channel notes must survive one block"
        );
        assert!(
            block.midi[..usize::from(block.midi_count)]
                .iter()
                .all(|event| event.kind != 2)
        );
    }

    #[test]
    fn overflow_emits_panic_instead_of_dropping_release_events_silently() {
        let (mut effect, mut worker) = live_plugin_pair();
        let overflow = 16;
        for step in 0..LIVE_MIDI_CAPACITY + overflow {
            effect.note_on((step % 128) as u8, 90);
        }
        for _ in 0..LIVE_BLOCK {
            effect.process(StereoFrame::ZERO);
        }
        let block = worker.recv().unwrap();
        assert_eq!(block.midi_count as usize, LIVE_MIDI_CAPACITY);
        assert_eq!(block.midi[LIVE_MIDI_CAPACITY - 2].kind, 1);
        assert_eq!(block.midi[LIVE_MIDI_CAPACITY - 1].kind, 2);
        assert_eq!(
            effect.missed_counter().load(Ordering::Relaxed),
            overflow as u64
        );
    }

    #[test]
    fn midi_wire_packet_round_trips_a_full_capacity_packet() {
        assert_eq!(LIVE_MIDI_CAPACITY, 4096);
        assert_eq!(LIVE_MIDI_PACKET_BYTES, 2 + 4096 * 4);
        let (mut effect, mut worker) = live_plugin_pair();
        for index in 0..LIVE_MIDI_CAPACITY {
            let channel = (index % 16) as u8;
            let note = (index % 128) as u8;
            effect.midi(channel, LiveMidiMessage::NoteOn(note, 100));
        }
        for _ in 0..LIVE_BLOCK {
            effect.process(StereoFrame::ZERO);
        }
        let block = worker.recv().unwrap();
        assert_eq!(usize::from(block.midi_count), LIVE_MIDI_CAPACITY);
        let mut packet = [0_u8; LIVE_MIDI_PACKET_BYTES];
        packet[..LIVE_MIDI_COUNT_BYTES].copy_from_slice(&block.midi_count.to_le_bytes());
        for (index, event) in block.midi.iter().enumerate() {
            let at = LIVE_MIDI_COUNT_BYTES + index * LIVE_MIDI_EVENT_BYTES;
            packet[at..at + LIVE_MIDI_EVENT_BYTES].copy_from_slice(&event.to_wire());
        }
        let mut decoded = [LiveMidiEvent::default(); LIVE_MIDI_CAPACITY];
        let count = LiveMidiEvent::decode_packet_into(&packet, &mut decoded).unwrap();
        assert_eq!(count, LIVE_MIDI_CAPACITY);
        assert_eq!(&decoded[..count], &block.midi[..]);
        // A malformed trailing event rejects the packet atomically.
        let mut broken = packet;
        broken[LIVE_MIDI_COUNT_BYTES + (LIVE_MIDI_CAPACITY - 1) * LIVE_MIDI_EVENT_BYTES + 1] = 200;
        let mut untouched = [LiveMidiEvent::default(); LIVE_MIDI_CAPACITY];
        assert!(LiveMidiEvent::decode_packet_into(&broken, &mut untouched).is_err());
        assert!(
            untouched
                .iter()
                .all(|event| *event == LiveMidiEvent::default())
        );
    }
}

#[cfg(test)]
mod live_worker_protocol_tests {
    use super::*;

    #[test]
    fn versioned_worker_handshake_round_trips_and_rejects_other_versions() {
        let timing = PluginTiming {
            latency: 17,
            tail: 4096,
        };
        let ready = encode_worker_ready(timing);
        assert_eq!(decode_worker_ready(&ready), Ok(timing));
        assert_eq!(ready[..4], LIVE_WORKER_READY_MAGIC);
        assert_eq!(LIVE_WORKER_PROTOCOL_VERSION, 6);
        assert_ne!(LIVE_WORKER_READY_MAGIC[0], b'R');

        // A legacy readiness prefix begins with b'R' and is not 16 bytes.
        let mut legacy = [0_u8; LIVE_WORKER_READY_BYTES];
        legacy[0] = b'R';
        assert!(
            decode_worker_ready(&legacy)
                .unwrap_err()
                .contains("protocol marker mismatch")
        );

        let mut wrong = ready;
        wrong[4..8].copy_from_slice(&3_u32.to_le_bytes());
        let error = decode_worker_ready(&wrong).unwrap_err();
        assert!(error.contains("version 3"), "{error}");
        assert!(error.contains("version 6"), "{error}");
    }
}

#[cfg(test)]
mod offline_wait_tests {
    use super::*;

    #[test]
    fn non_realtime_bridge_waits_for_fresh_processed_blocks_without_fallback() {
        let (mut effect, mut worker) = live_plugin_pair();
        effect.enable_offline_wait();
        let missed = effect.missed_counter();
        let bridge = std::thread::spawn(move || {
            while !worker.stopped() {
                if let Some(mut block) = worker.recv() {
                    for frame in &mut block.frames {
                        frame.left *= 2.0;
                        frame.right *= -3.0;
                    }
                    assert!(worker.send(block));
                } else {
                    std::thread::yield_now();
                }
            }
        });

        let mut output = Vec::new();
        for frame in 0..(LIVE_DELAY + LIVE_BLOCK) {
            let value = frame as f32 / 1_024.0;
            output.push(effect.process(StereoFrame {
                left: value,
                right: value,
            }));
        }
        for (index, frame) in output[LIVE_DELAY..].iter().enumerate() {
            let input = index as f32 / 1_024.0;
            assert_eq!(frame.left, input * 2.0);
            assert_eq!(frame.right, input * -3.0);
        }
        assert_eq!(missed.load(Ordering::Relaxed), 0);
        drop(effect);
        bridge.join().unwrap();
    }
}

#[cfg(test)]
mod padding_growth_tests {
    use super::*;

    #[test]
    fn growing_padding_mid_stream_inserts_silence_without_repeating_or_skipping() {
        let (mut effect, mut worker) = live_plugin_pair();
        effect.set_bridge_delay_blocks(SHARED_LIVE_DELAY_BLOCKS);
        let missed = effect.missed_counter();
        let old = SHARED_LIVE_DELAY_BLOCKS * LIVE_BLOCK;
        // Mid-block, so the reply being played has to survive the gap.
        let grown_at = 1_000;
        let added = 512 - old;
        let mut output = Vec::new();
        for frame in 0..3_000 {
            if frame == grown_at {
                effect.cover_callback(512, LIVE_BLOCK);
            }
            let value = (frame + 1) as f32;
            output.push(
                effect
                    .process(StereoFrame {
                        left: value,
                        right: value,
                    })
                    .left,
            );
            while let Some(block) = worker.recv() {
                assert!(worker.send(block));
            }
        }
        let expected: Vec<f32> = std::iter::repeat_n(0.0, old)
            .chain((1..=grown_at - old).map(|value| value as f32))
            .chain(std::iter::repeat_n(0.0, added))
            .chain((grown_at - old + 1..).map(|value| value as f32))
            .take(output.len())
            .collect();
        assert_eq!(output, expected);
        assert_eq!(missed.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn dropping_a_long_first_callback_starts_on_a_whole_reply() {
        let (mut effect, mut worker) = live_plugin_pair();
        effect.set_bridge_delay_blocks(SHARED_LIVE_DELAY_BLOCKS);
        let missed = effect.missed_counter();
        let mut output = Vec::new();
        effect.cover_callback(500, 4);
        for frame in 0..2_000 {
            if frame == 500 {
                // 640 frames of padding drop to 384, partway into a reply.
                effect.cover_callback(264, 8);
            }
            let value = (frame + 1) as f32;
            output.push(
                effect
                    .process(StereoFrame {
                        left: value,
                        right: value,
                    })
                    .left,
            );
            while let Some(block) = worker.recv() {
                assert!(worker.send(block));
            }
        }
        let start = 384 + LIVE_BLOCK;
        assert!(output[..start].iter().all(|&value| value == 0.0));
        for (index, &value) in output[start..].iter().enumerate() {
            assert_eq!(value, (LIVE_BLOCK + index + 1) as f32);
        }
        assert_eq!(missed.load(Ordering::Relaxed), 0);
    }
}

#[cfg(test)]
mod live_param_tests {
    use super::*;

    #[test]
    fn ui_and_sample_stamped_params_reach_the_block_in_place() {
        let (mut effect, mut worker) = live_plugin_pair();
        let control = worker.control();
        assert!(control.set_param(4, 0.75));
        for frame in 0..LIVE_BLOCK {
            if frame == 37 {
                effect.param(9, 0.5);
                // Same frame, same parameter: the later value wins.
                effect.param(9, 0.25);
            }
            effect.process(StereoFrame::ZERO);
        }
        let block = worker.recv().unwrap();
        assert_eq!(
            block.param_events(),
            [
                LiveParamEvent {
                    offset: 0,
                    id: 4,
                    value: 0.75
                },
                LiveParamEvent {
                    offset: 37,
                    id: 9,
                    value: 0.25
                },
            ]
        );
        // Out-of-range and non-finite values never reach a plug-in.
        assert!(!control.set_param(1, f64::NAN));
        effect.param(2, 4.0);
        for _ in 0..LIVE_BLOCK {
            effect.process(StereoFrame::ZERO);
        }
        assert_eq!(worker.recv().unwrap().param_events()[0].value, 1.0);
    }

    #[test]
    fn a_value_is_delivered_only_once_the_worker_has_answered_its_block() {
        let (mut effect, mut worker) = live_plugin_pair();
        let control = worker.control();
        let mut block = || {
            for _ in 0..LIVE_BLOCK {
                effect.process(StereoFrame::ZERO);
            }
        };
        assert!(control.params_delivered());
        block();
        assert!(control.set_param(4, 0.75));
        block();
        // The audio thread took the value, but an older block is answered first.
        let older = worker.recv().unwrap();
        assert!(older.param_events().is_empty());
        assert!(worker.send(older));
        assert!(!control.params_delivered());
        assert!(control.untaken_params().contains(&4));
        let newer = worker.recv().unwrap();
        assert_eq!(newer.param_events()[0].value, 0.75);
        assert!(!control.params_delivered());
        assert!(worker.send(newer));
        assert!(control.params_delivered());
        assert!(control.untaken_params().is_empty());
    }

    #[test]
    fn a_value_carried_over_a_full_queue_is_not_delivered_early() {
        let (mut effect, mut worker) = live_plugin_pair();
        let control = worker.control();
        for _ in 0..LIVE_QUEUE_BLOCKS * LIVE_BLOCK {
            effect.process(StereoFrame::ZERO);
        }
        assert!(control.set_param(3, 0.4));
        for _ in 0..LIVE_BLOCK {
            effect.process(StereoFrame::ZERO);
        }
        while let Some(block) = worker.recv() {
            worker.send(block);
        }
        // The queue refused the block that held the value.
        assert!(!control.params_delivered());
        for _ in 0..LIVE_BLOCK {
            effect.process(StereoFrame::ZERO);
        }
        let block = worker.recv().unwrap();
        assert_eq!(block.param_events()[0].value, 0.4);
        worker.send(block);
        assert!(control.params_delivered());
    }

    #[test]
    fn parameter_changes_survive_a_full_queue_and_a_seek() {
        let (mut effect, mut worker) = live_plugin_pair();
        for _ in 0..LIVE_QUEUE_BLOCKS * LIVE_BLOCK {
            effect.process(StereoFrame::ZERO);
        }
        for _ in 0..90 {
            effect.process(StereoFrame::ZERO);
        }
        effect.param(3, 0.4);
        for _ in 90..LIVE_BLOCK {
            effect.process(StereoFrame::ZERO);
        }
        // That block was refused (queue full): its change is carried over.
        while worker.recv().is_some() {}
        effect.reset();
        for _ in 0..LIVE_BLOCK {
            effect.process(StereoFrame::ZERO);
        }
        let block = worker.recv().unwrap();
        assert_eq!(
            block.param_events(),
            [LiveParamEvent {
                offset: 0,
                id: 3,
                value: 0.4
            }]
        );
    }
}

#[cfg(test)]
mod live_param_automation_tests {
    use super::*;

    fn events_of(worker: &mut LivePluginWorker) -> Vec<(u64, u32, f64)> {
        let mut out = Vec::new();
        while let Some(block) = worker.recv() {
            for event in block.param_events() {
                out.push((
                    block.sequence * LIVE_BLOCK as u64 + u64::from(event.offset),
                    event.id,
                    event.value,
                ));
            }
        }
        out
    }

    #[test]
    fn a_step_reaches_the_plugin_on_its_exact_frame_and_ramps_are_paced() {
        let (mut effect, mut worker) = live_plugin_pair();
        effect.set_key(42);
        assert_eq!(effect.key(), 42);
        // Chase at frame 0, then a one-frame step at 299 -> 300, then a ramp.
        effect.automate(5, 0.0, 0);
        for frame in 0..1_024_u64 {
            match frame {
                299 => effect.automate(5, 1.0, 1),
                300 => effect.automate(5, 0.5, 200),
                _ => {}
            }
            effect.process(StereoFrame::ZERO);
        }
        let events = events_of(&mut worker);
        assert_eq!(events[0], (0, 5, 0.0));
        assert_eq!(events[1], (300, 5, 1.0), "the step lands on frame 300");
        let ramp: Vec<_> = events[2..].iter().collect();
        assert_eq!(ramp.first().unwrap().0, 332, "paced every 32 frames");
        assert_eq!(*ramp.last().unwrap(), &(500, 5, 0.5), "exact end value");
        assert!(ramp.windows(2).all(|w| w[1].2 <= w[0].2), "monotonic");
    }

    #[test]
    fn short_plugin_curve_delivers_the_midpoint_and_exact_endpoint() {
        use crate::{ArrangementAction, ArrangementSchedule, AutomationCurve, AutomationParam};
        use daw_core::AutomationSegment;
        let schedule = ArrangementSchedule::new(
            Vec::new(),
            vec![AutomationCurve {
                node: 1,
                param: AutomationParam::Plugin {
                    insert: 42,
                    param: 5,
                },
                points: vec![(0, 0.0), (16, 1.0)],
                segments: vec![AutomationSegment::Curve {
                    bend: 1.0.try_into().unwrap(),
                }],
            }],
        );
        let ArrangementAction::Curve { span, .. } = schedule.events()[0].1 else {
            panic!("expected a prepared curve")
        };
        let (mut bridge, mut worker) = live_plugin_pair();
        bridge.automate_curve(5, span);
        for _ in 0..LIVE_BLOCK {
            bridge.process(StereoFrame::ZERO);
        }
        assert_eq!(
            events_of(&mut worker),
            vec![(0, 5, 0.0), (8, 5, 0.75), (16, 5, 1.0)]
        );
    }

    fn reported_param(id: u32, value: f64) -> (PluginParamInfo, PluginParamValue) {
        (
            PluginParamInfo {
                id,
                name: format!("Parameter {id}"),
                module: String::new(),
                min: 0.0,
                max: 1.0,
                default: 0.5,
                flags: crate::plugin_params::flags::AUTOMATABLE,
                steps: 0,
            },
            PluginParamValue {
                id,
                value,
                text: String::new(),
            },
        )
    }

    #[test]
    fn replacement_list_refreshes_manual_values_before_the_first_callback() {
        let (mut bridge, mut worker) = live_plugin_pair();
        let control = worker.control();
        control.load_params(vec![reported_param(5, 0.75)]);
        control.load_params(vec![reported_param(5, 0.25), reported_param(8, 0.5)]);
        bridge.automate(5, 1.0, 0);
        bridge.automate(8, 1.0, 0);
        bridge.retain_automation(|_| false);
        for _ in 0..LIVE_BLOCK {
            bridge.process(StereoFrame::ZERO);
        }
        assert_eq!(events_of(&mut worker), vec![(0, 5, 0.25), (0, 8, 0.5)]);
    }

    #[test]
    fn active_replacement_and_late_reports_do_not_turn_automation_into_manual_values() {
        let (mut bridge, mut worker) = live_plugin_pair();
        let control = worker.control();
        control.load_params(vec![reported_param(5, 0.25), reported_param(8, 0.5)]);
        bridge.automate(5, 1.0, 0);
        bridge.automate(8, 1.0, 0);
        for _ in 0..LIVE_BLOCK {
            bridge.process(StereoFrame::ZERO);
        }
        assert_eq!(events_of(&mut worker), vec![(0, 5, 1.0), (0, 8, 1.0)]);

        control.load_params(vec![reported_param(5, 1.0)]);
        bridge.retain_automation(|_| false);
        control.report_params(&[reported_param(5, 1.0).1]);
        for _ in 0..LIVE_BLOCK {
            bridge.process(StereoFrame::ZERO);
        }
        assert_eq!(events_of(&mut worker), vec![(LIVE_BLOCK as u64, 5, 0.25)]);

        bridge.automate(5, 0.0, 0);
        bridge.retain_automation(|_| false);
        for _ in 0..LIVE_BLOCK {
            bridge.process(StereoFrame::ZERO);
        }
        assert_eq!(
            events_of(&mut worker),
            vec![(2 * LIVE_BLOCK as u64, 5, 0.25)]
        );
    }

    #[test]
    fn a_deferred_editor_report_preserves_only_an_idle_touch() {
        let (mut bridge, mut worker) = live_plugin_pair();
        let control = worker.control();
        control.load_params(vec![reported_param(5, 0.75)]);
        control.mark_param_touched(5, &[]);
        control.report_params(&[reported_param(5, 0.4).1]);
        bridge.automate(5, 1.0, 0);
        control.mark_param_touched(5, &[]);
        bridge.retain_automation(|_| false);
        control.report_params(&[reported_param(5, 1.0).1]);
        for _ in 0..LIVE_BLOCK {
            bridge.process(StereoFrame::ZERO);
        }
        assert_eq!(events_of(&mut worker), vec![(0, 5, 0.4)]);
        control.mark_param_touched(5, &[]);
        bridge.automate(5, 0.0, 0);
        bridge.retain_automation(|_| false);
        control.report_params(&[reported_param(5, 0.0).1]);
        for _ in 0..LIVE_BLOCK {
            bridge.process(StereoFrame::ZERO);
        }
        assert_eq!(events_of(&mut worker), vec![(LIVE_BLOCK as u64, 5, 0.4)]);

        bridge.automate(5, 1.0, 0);
        bridge.retain_automation(|_| false);
        for _ in 0..LIVE_BLOCK {
            bridge.process(StereoFrame::ZERO);
        }
        assert_eq!(
            events_of(&mut worker),
            vec![(2 * LIVE_BLOCK as u64, 5, 0.4)]
        );
    }

    #[test]
    fn sequencer_removal_stops_a_plugin_curve_and_restores_the_known_manual_value() {
        use crate::{
            ArrangementSchedule, ArrangementSequencer, AutomationCurve, AutomationParam,
            EngineCommand, GraphBuilder, NodeSpec, Source, create_engine,
        };
        use daw_core::AutomationSegment;
        let (mut bridge, mut worker) = live_plugin_pair();
        bridge.set_key(42);
        bridge.control().load_params(vec![(
            PluginParamInfo {
                id: 5,
                name: "Mix".into(),
                module: String::new(),
                min: 0.0,
                max: 1.0,
                default: 0.5,
                flags: crate::plugin_params::flags::AUTOMATABLE,
                steps: 0,
            },
            PluginParamValue {
                id: 5,
                value: 0.75,
                text: String::new(),
            },
        )]);
        let editor_report = [PluginParamValue {
            id: 5,
            value: 0.8,
            text: String::new(),
        }];
        bridge.control().report_params(&editor_report);
        bridge.control().mark_param_touched(5, &editor_report);
        for _ in 0..LIVE_BLOCK {
            bridge.process(StereoFrame::ZERO);
        }
        assert!(
            events_of(&mut worker).is_empty(),
            "native-editor observations are never echoed to the DSP"
        );
        let mut node = NodeSpec::audio(1, Source::Silence);
        node.effects.add_live(bridge);
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(node)
            .add_node(NodeSpec::master(2))
            .route(1, 2, 1.0);
        let mut graph = builder.build().unwrap();
        graph.set_sequencer(
            ArrangementSequencer::new(&ArrangementSchedule::new(
                Vec::new(),
                vec![AutomationCurve {
                    node: 1,
                    param: AutomationParam::Plugin {
                        insert: 42,
                        param: 5,
                    },
                    points: vec![(0, 0.0), (1_024, 1.0)],
                    segments: vec![AutomationSegment::Curve {
                        bend: 0.5.try_into().unwrap(),
                    }],
                }],
            ))
            .with_revision(1),
        );
        let (mut controller, mut engine) = create_engine(graph);
        controller.immediate(EngineCommand::Play).unwrap();
        let mut buffer = [0.0; LIVE_BLOCK * 2];
        engine.process_interleaved(&mut buffer, 2);
        assert!(
            events_of(&mut worker)
                .iter()
                .any(|&(frame, id, value)| frame == LIVE_BLOCK as u64 + 32
                    && id == 5
                    && value < 0.2)
        );
        worker.control().report_params(&[PluginParamValue {
            id: 5,
            value: 0.4,
            text: String::new(),
        }]);
        assert!(
            controller
                .replace_sequencer(
                    ArrangementSequencer::new(&ArrangementSchedule::default()).with_revision(2)
                )
                .is_ok()
        );
        engine.process_interleaved(&mut buffer, 2);
        assert_eq!(
            events_of(&mut worker),
            vec![(2 * LIVE_BLOCK as u64, 5, 0.8)]
        );
        engine.process_interleaved(&mut buffer, 2);
        assert!(events_of(&mut worker).is_empty());
    }

    #[test]
    fn a_seek_drops_running_ramps() {
        let (mut effect, mut worker) = live_plugin_pair();
        effect.automate(1, 0.0, 0);
        effect.automate(1, 1.0, 10_000);
        effect.process(StereoFrame::ZERO);
        effect.reset();
        for _ in 0..LIVE_BLOCK * 2 {
            effect.process(StereoFrame::ZERO);
        }
        let events = events_of(&mut worker);
        assert!(
            events.iter().all(|(_, _, value)| *value == 0.0),
            "{events:?}"
        );
    }
}
