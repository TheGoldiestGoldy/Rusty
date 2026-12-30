// SPDX-License-Identifier: GPL-3.0-or-later
//! Fixed-capacity control queue and sample-accurate real-time render loop.
//!
//! Absolute frame timestamps use the monotonic engine clock (not project time).
//! The audio callback is the sole owner of AudioGraph; no mutex, heap allocation,
//! filesystem access, or blocking calls are used in process_interleaved.

use crate::arrangement_schedule::{ArrangementAction, AutomationParam, AutomationSpan};
use crate::live_plugin::LiveMidiMessage;
mod capture;
#[cfg(test)]
mod graph_order_tests;
#[cfg(feature = "test-gates")]
mod rehearsal;

use std::sync::{
    Arc,
    atomic::{AtomicU32, AtomicU64, Ordering},
};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::graph::{AudioGraph, StereoFrame};
use crate::live_midi::{
    LIVE_MIDI_CAPACITY, LIVE_REJECTION_CAPACITY, LiveClock, LiveClockSnapshot,
    LiveDeliveryRejections, LiveMidiSender, TimedLiveMidi, live_clock_ns,
};
use crate::sequencer::ArrangementSequencer;
use crate::track_capture::TrackCapture;

#[path = "native_scope.rs"]
mod native_scope;
pub use native_scope::{NativeScopePublication, NativeScopeRing};

pub const COMMAND_RING_CAPACITY: usize = 1024;
pub const MAX_PENDING_COMMANDS: usize = 1024;
const MAX_GAIN_RAMPS: usize = 64;
const GRAPH_SWAP_CAPACITY: usize = 2;
/// Sequencer-only replacements in flight (automation and groove edits).
const SEQUENCER_SWAP_CAPACITY: usize = 4;
/// Crossfade length for live graph swaps (about 5 ms at 48 kHz).
pub const LIVE_SWAP_FADE_FRAMES: u32 = 256;

/// Count clicks on the engine clock, including any portion before song zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CountIn {
    pub frames_per_beat: f32,
    pub beats_per_bar: u8,
    pub bars: u8,
    pub metronome_node: u32,
    pub gain: f32,
    pub playback_click: bool,
}

impl CountIn {
    pub fn frames(self) -> u64 {
        (f64::from(self.frames_per_beat) * f64::from(self.beats_per_bar) * f64::from(self.bars))
            .round() as u64
    }
}

struct ActiveCountIn {
    spec: CountIn,
    end: u64,
    playback_start: u64,
    click_started: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EngineCommand {
    Play,
    /// Arm the take on the same timeline as the count-in and playback.
    BeginRecording {
        start_frame: u64,
        count_in: Option<CountIn>,
    },
    BeginSessionRecording {
        ticket: u32,
        start_frame: u64,
        count_in: Option<CountIn>,
    },
    /// Begin on an already running Session clock. Missing the requested
    /// sample rejects the take rather than starting in the wrong place.
    BeginLiveSessionRecording {
        ticket: u32,
        start_frame: u64,
        count_in: Option<CountIn>,
    },
    CancelSessionRecording {
        ticket: u32,
    },
    BeginSessionTrace {
        ticket: u32,
    },
    PlayAndBeginSessionTrace {
        ticket: u32,
    },
    EndSessionTrace {
        ticket: u32,
    },
    Stop,
    /// Stop playback and publish `stop_ack` plus the next unrendered project
    /// frame for a checked renderer handover boundary.
    StopWithAck {
        ticket: u32,
    },
    /// Allow live instrument audition without advancing transport or samples.
    SetMonitoring(bool),
    /// Monitoring-only master comparison: play the chain's aligned dry
    /// (Before) or wet (After) signal, attenuate by 0..-24 dB for level
    /// matching, or fold to mono. Never changes the project or exports.
    SetMasterMonitor {
        before: bool,
        gain_db: f32,
        mono: bool,
    },
    Seek {
        project_frame: u64,
    },
    SetGain {
        node: u32,
        gain: f32,
    },
    /// Linear ramp over exactly duration_frames engine samples.
    RampGain {
        node: u32,
        target_gain: f32,
        duration_frames: u32,
    },
    SetPan {
        node: u32,
        pan: f32,
    },
    SetSessionFaderAudible {
        node: u32,
        audible: bool,
    },
    SetSessionSendAudible {
        from: u32,
        to: u32,
        audible: bool,
    },
    SetRouteGain {
        from: u32,
        to: u32,
        gain: f32,
    },
    /// Chase immediately (zero frames) or ramp a route for exactly this many samples.
    AutomateRouteGain {
        from: u32,
        to: u32,
        gain: f32,
        frames: u32,
    },
    SetDrumPadOutputGain {
        from: u32,
        pad: u8,
        gain: f32,
    },
    GateRoute {
        from: u32,
        to: u32,
        audible: bool,
    },
    AutomateNativeEffect {
        node: u32,
        device: u64,
        param: u16,
        value: f32,
        frames: u32,
    },
    ReleaseNativeEffect {
        node: u32,
        device: u64,
        param: u16,
    },
    SetRackControl {
        node: u32,
        device: u64,
        param: u16,
        value: f32,
    },
    NoteOn {
        node: u32,
        note: u8,
        velocity: u8,
    },
    /// Arrangement clip override travels with its note through schedule/chase.
    MidiFxNoteOn {
        node: u32,
        note: u8,
        velocity: u8,
        scale: daw_core::ScaleDefinition,
    },
    /// Clip-scale processing for a note on a recorded member channel.
    MidiFxMemberNoteOn {
        node: u32,
        channel: u8,
        note: u8,
        velocity: u8,
        scale: daw_core::ScaleDefinition,
    },
    NoteOff {
        node: u32,
        note: u8,
    },
    LiveMidi {
        node: u32,
        channel: u8,
        message: LiveMidiMessage,
    },
    /// Ordinary hardware/computer live input. Only this path keeps native
    /// SYN-1's legacy MPE-disabled CC74-to-master-filter translation; saved
    /// clips, chases and Session playback use the channel-exact event.
    LiveInputMidi {
        node: u32,
        channel: u8,
        message: LiveMidiMessage,
        generation: u64,
    },
    /// Engine-visible ownership recovery fence: drop queued and pending live
    /// input from older generations before later panics/commands apply.
    LiveMidiBarrier {
        generation: u64,
    },
    ControlChange {
        node: u32,
        channel: u8,
        controller: u8,
        value: u8,
    },
    ProgramChange {
        node: u32,
        channel: u8,
        program: u8,
    },
    /// Silence this clip's instrument without resetting other Session voices.
    AllNotesOff {
        node: u32,
    },
    /// Align a preloaded audio loop with its clip's next quantized launch.
    SetLoopStart {
        node: u32,
        project_frame: u64,
    },
    /// Arrangement loop bracket. While enabled, the project clock jumps from
    /// `end` back to `start` on the exact frame it would reach `end`. A
    /// playhead already at or past `end` plays on without looping. Events
    /// stay on the unwrapped timeline (`EngineTelemetry::timeline_frame`).
    SetArrangementLoop {
        start: u64,
        end: u64,
        enabled: bool,
    },
    /// Length of the crossfade audio clips get at the loop wrap (default
    /// [`LOOP_SEAM_MS`]); 0 gives a hard wrap.
    SetLoopCrossfade {
        frames: u32,
    },
    /// Linear pan ramp over exactly duration_frames engine samples.
    RampPan {
        node: u32,
        target_pan: f32,
        duration_frames: u32,
    },
    /// Set a plug-in parameter (normalized) of the live insert `insert` on
    /// `node`, at this frame.
    SetPluginParam {
        node: u32,
        insert: u64,
        param: u32,
        value: f32,
    },
    ReleasePluginParam {
        node: u32,
        insert: u64,
        param: u32,
    },
    /// Ramp a plug-in parameter linearly to `target` over duration_frames.
    RampPluginParam {
        node: u32,
        insert: u64,
        param: u32,
        target: f32,
        duration_frames: u32,
    },
    /// Clear every latched clip LED (master and per node).
    ResetClipMeters,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScheduledCommand {
    /// Timeline of *hardware engine* frames. Independent of play/stop/seek.
    pub at_engine_frame: u64,
    pub command: EngineCommand,
}

/// Per-node post-fader peaks for UI meters, one packed slot per graph node:
/// `(node id << 32) | f32 peak bits`. Written once per callback block.
pub struct NodePeaks(Box<[AtomicU64]>);

impl NodePeaks {
    /// Graphs with more nodes than this meter only the first ones.
    pub const CAPACITY: usize = crate::graph::MAX_NODES;
    pub const EMPTY: u64 = u64::MAX;

    pub fn slots(&self) -> &[AtomicU64] {
        &self.0
    }

    /// Peak of one node in the latest published block, if it is metered.
    pub fn peak_of(&self, node_id: u32) -> Option<f32> {
        self.iter()
            .find(|(id, _)| *id == node_id)
            .map(|(_, peak)| peak)
    }

    /// Every metered node and its latest block peak.
    pub fn iter(&self) -> impl Iterator<Item = (u32, f32)> + '_ {
        self.0.iter().filter_map(|slot| {
            let value = slot.load(Ordering::Relaxed);
            (value != Self::EMPTY).then(|| ((value >> 32) as u32, f32::from_bits(value as u32)))
        })
    }
}

impl Default for NodePeaks {
    fn default() -> Self {
        Self(
            (0..Self::CAPACITY)
                .map(|_| AtomicU64::new(Self::EMPTY))
                .collect(),
        )
    }
}

/// Lock-free single-producer ring of recent master output samples (f32
/// bits) for the UI oscilloscope. The audio callback pushes; the UI reads
/// the newest samples. A reader may see a sample overwritten mid-read,
/// which is harmless for a display.
pub struct ScopeRing {
    samples: Box<[AtomicU32]>,
    /// Total samples pushed (wraps); published with Release after each write.
    written: AtomicU32,
}

impl ScopeRing {
    pub const CAPACITY: usize = 1024;
    /// The callback writes one scope sample per this many output frames.
    pub const DECIMATION: u32 = 4;

    /// Producer side (audio callback only). No allocation.
    pub fn push(&self, sample: f32) {
        let index = self.written.load(Ordering::Relaxed);
        self.samples[index as usize % Self::CAPACITY].store(sample.to_bits(), Ordering::Relaxed);
        self.written.store(index.wrapping_add(1), Ordering::Release);
    }

    /// Fill `out` (at most [`Self::CAPACITY`] long) with the newest samples,
    /// oldest first. Slots never written read as 0.
    pub fn read_latest(&self, out: &mut [f32]) {
        let len = out.len().min(Self::CAPACITY);
        let written = self.written.load(Ordering::Acquire);
        let start = written.wrapping_sub(len as u32);
        for (offset, slot) in out[..len].iter_mut().enumerate() {
            let index = start.wrapping_add(offset as u32) as usize % Self::CAPACITY;
            *slot = f32::from_bits(self.samples[index].load(Ordering::Relaxed));
        }
        out[len..].fill(0.0);
    }
}

impl Default for ScopeRing {
    fn default() -> Self {
        Self {
            samples: (0..Self::CAPACITY).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicU32::new(0),
        }
    }
}

#[derive(Default)]
pub struct EngineTelemetry {
    /// Snapshot, updated once per audio callback rather than every sample.
    pub rendered_frames: AtomicU64,
    pub project_frame: AtomicU64,
    pub callbacks: AtomicU64,
    /// Playback starvation episodes observed by the current media transport.
    pub stream_underruns: AtomicU64,
    /// Last Arrangement seek rendered; acquire after reading this before using position.
    pub arrangement_seek_revision: AtomicU64,
    /// Last StopWithAck ticket applied by the callback. Read with Acquire
    /// before reading `stop_ack_frame`.
    pub stop_ack: AtomicU32,
    /// Next unrendered project frame when the acknowledged stop took effect.
    pub stop_ack_frame: AtomicU64,
    /// A StopWithAck ticket that could not be admitted to the pending store.
    /// The waiting handover must fail explicitly instead of timing out.
    pub stop_ack_rejected: AtomicU32,
    pub queue_overflows: AtomicU64,
    pub pending_overflows: AtomicU64,
    pub gain_ramp_overflows: AtomicU64,
    /// Maximum absolute rendered sample amplitude observed since engine start.
    pub output_peak_bits: AtomicU32,
    /// Per callback-block peak, for responsive UI metering. Separate from max peak.
    pub current_peak_bits: AtomicU32,
    /// Per callback-block peak of the left output channel (channel 0).
    pub current_peak_left_bits: AtomicU32,
    /// Per callback-block peak of the right output channel (channel 1;
    /// equal to the left one on a mono device).
    pub current_peak_right_bits: AtomicU32,
    /// Maximum absolute rendered sample amplitude observed on the left channel
    /// since engine start.
    pub output_peak_left_bits: AtomicU32,
    /// Maximum absolute rendered sample amplitude observed on the right channel
    /// since engine start.
    pub output_peak_right_bits: AtomicU32,
    /// Recent master output (mono sum, decimated) for the UI scope.
    pub scope: ScopeRing,
    /// Raw pre-effects source scope for the selected native node. This is a
    /// separate mailbox from the master scope and never affects rendering.
    pub native_scope: NativeScopeRing,
    #[cfg(feature = "test-gates")]
    #[doc(hidden)]
    pub test_output_capture: std::sync::Mutex<Option<Arc<crate::media::test_gates::OutputState>>>,
    /// Device-backend prediction of callback-to-output delay. Not round-trip latency.
    pub predicted_playback_delay_us: AtomicU64,
    /// Engine frame of the planned take plus one. Zero until armed.
    pub recording_start: AtomicU64,
    pub count_in_remaining: AtomicU64,
    pub session_recording_rejected: AtomicU32,
    /// Exclusive frame bounds of the realized performance, encoded as
    /// frame plus one so zero means the engine has not acknowledged it.
    pub session_trace_start: AtomicU64,
    pub session_trace_end: AtomicU64,
    pub session_trace_ticket: AtomicU32,
    pub session_trace_graph_swaps: AtomicU64,
    pub session_trace_opening_rejected: std::sync::atomic::AtomicBool,
    pub session_trace_live_input: std::sync::atomic::AtomicBool,
    pub session_trace_invalid: std::sync::atomic::AtomicBool,
    session_trace_stop_request: AtomicU32,
    pub session_trace_stop_ack: AtomicU32,
    pub session_scene_applied: AtomicU32,
    pub session_scene_rejected: AtomicU32,
    external_clock_generation: AtomicU64,
    pub external_clock_applied: AtomicU32,
    pub external_clock_rejected: AtomicU32,
    /// Replacement graphs adopted by the callback since the stream opened.
    pub graph_swaps: AtomicU64,
    /// Unwrapped arrangement clock: like `project_frame`, but keeps counting
    /// through loop wraps. Arrangement events are scheduled on this timeline.
    pub timeline_frame: AtomicU64,
    /// Loop wraps since the stream opened.
    pub loop_wraps: AtomicU64,
    /// Per-node peaks of the latest callback block, for track meters.
    pub node_peaks: NodePeaks,
    /// Per-node RMS of the latest callback block, same packing, for the
    /// second bar of each strip meter.
    pub node_rms: NodePeaks,
    /// Per-node clip latches (1.0 = latched), same packing. Cleared by
    /// [`EngineCommand::ResetClipMeters`], not by reading.
    pub node_clips: NodePeaks,
    /// Master clip latch, cleared by [`EngineCommand::ResetClipMeters`].
    pub master_clip: std::sync::atomic::AtomicBool,
    /// Live master loudness (EBU R128) and true peak. A zero word means no
    /// measurement yet; the engine stores -inf for a gated-out reading.
    pub master_momentary_bits: AtomicU32,
    pub master_short_term_bits: AtomicU32,
    pub master_integrated_bits: AtomicU32,
    pub master_true_peak_bits: AtomicU32,
    /// Live loudness of the latency-aligned pre-master-chain tap, for fair
    /// level matching against the processed master. Never exported.
    pub master_dry_momentary_bits: AtomicU32,
    pub master_dry_short_term_bits: AtomicU32,
    pub master_dry_integrated_bits: AtomicU32,
    /// Live stereo correlation of the last callback (-1 anti-phase .. +1
    /// mono/in phase), for the Stereo Check / Clear Centre listening warning.
    /// Positive-zero bits mean unavailable; valid exact zero uses negative-zero
    /// bits so both the value and availability travel in a single atomic word.
    pub master_correlation_bits: AtomicU32,
    /// Per-node deepest compressor gain reduction (positive dB) of the latest
    /// callback block, same packing as `node_peaks`. 0 for nodes without one.
    pub node_gain_reduction: NodePeaks,
    /// Per-node loudest sidechain key level (linear peak after key gain and
    /// HPF) of the latest block, same packing. 0 for nodes without a key.
    pub node_key_level: NodePeaks,
    /// Project frame at which the latest live graph swap was adopted; the
    /// timeline was rebased there (see `Controller::replace_graph_live`).
    pub live_swap_frame: AtomicU64,
    /// Xruns, device loss and the panic flag (see `health.rs`).
    pub health: crate::health::StreamHealth,
    /// Highest reserved recovery-item ticket applied by the callback.
    pub recovery_applied: AtomicU64,
    /// The callback's live MIDI clock, published under a sequence lock
    /// (odd while writing); read it with [`EngineTelemetry::live_clock`].
    clock_seq: AtomicU64,
    clock_ref_ns: AtomicU64,
    clock_ref_frame: AtomicU64,
    clock_rate: AtomicU32,
    clock_latency: AtomicU64,
    clock_project_frame: AtomicU64,
    clock_playing: AtomicU32,
}

/// One live master reading. `None` means the gate has no reading yet.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MasterLoudness {
    pub momentary: Option<f32>,
    pub short_term: Option<f32>,
    pub integrated: Option<f32>,
    pub true_peak: f32,
}

impl EngineTelemetry {
    /// Select a graph node by its stable graph id, caller-owned revision and
    /// current graph generation.
    pub fn request_native_scope(&self, node_id: u32, revision: u64, graph_generation: u64) {
        self.native_scope
            .request(node_id, revision, graph_generation);
    }

    /// Current callback graph generation used to reject pre-swap audio.
    pub fn native_scope_graph_generation(&self) -> u64 {
        self.graph_swaps.load(Ordering::Acquire)
    }

    /// Read the latest bounded raw-source publication.
    pub fn read_native_scope(&self, out: &mut [f32]) -> Option<NativeScopePublication> {
        self.native_scope.read_latest(out)
    }
    /// Latest live master loudness and true peak. Values are absent until
    /// the meter has a gated reading (silence, or less than a full window).
    pub fn master_loudness(&self) -> MasterLoudness {
        let read = |word: &AtomicU32| {
            let bits = word.load(Ordering::Relaxed);
            (bits != 0)
                .then(|| f32::from_bits(bits))
                .filter(|value| value.is_finite())
        };
        MasterLoudness {
            momentary: read(&self.master_momentary_bits),
            short_term: read(&self.master_short_term_bits),
            integrated: read(&self.master_integrated_bits),
            true_peak: f32::from_bits(self.master_true_peak_bits.load(Ordering::Relaxed)),
        }
    }

    /// Live stereo correlation of the last callback, if audio has rendered.
    pub fn master_correlation(&self) -> Option<f32> {
        let bits = self.master_correlation_bits.load(Ordering::Relaxed);
        (bits != 0)
            .then(|| f32::from_bits(bits))
            .filter(|value| value.is_finite())
            .map(|value| value.clamp(-1.0, 1.0))
    }

    /// Live loudness of the aligned pre-master-chain tap (monitoring only).
    pub fn master_dry_loudness(&self) -> crate::loudness::LiveLoudnessSnapshot {
        let read = |word: &AtomicU32| {
            let bits = word.load(Ordering::Relaxed);
            (bits != 0)
                .then(|| f32::from_bits(bits))
                .filter(|value| value.is_finite())
        };
        crate::loudness::LiveLoudnessSnapshot {
            momentary: read(&self.master_dry_momentary_bits),
            short_term: read(&self.master_dry_short_term_bits),
            integrated: read(&self.master_dry_integrated_bits),
        }
    }
    /// The latest callback's live MIDI clock, or None before the first
    /// callback. Retries while the callback is writing it.
    pub fn live_clock(&self) -> Option<LiveClockSnapshot> {
        for _ in 0..64 {
            let start = self.clock_seq.load(Ordering::Acquire);
            if start == 0 {
                return None;
            }
            if start % 2 == 1 {
                std::hint::spin_loop();
                continue;
            }
            let mut clock = LiveClock::new(self.clock_rate.load(Ordering::Relaxed));
            clock.ref_ns = f64::from_bits(self.clock_ref_ns.load(Ordering::Relaxed));
            clock.ref_frame = self.clock_ref_frame.load(Ordering::Relaxed);
            let snapshot = LiveClockSnapshot {
                clock,
                latency: self.clock_latency.load(Ordering::Relaxed),
                project_frame: self.clock_project_frame.load(Ordering::Relaxed),
                playing: self.clock_playing.load(Ordering::Relaxed) != 0,
            };
            std::sync::atomic::fence(Ordering::Acquire);
            if self.clock_seq.load(Ordering::Relaxed) == start {
                return Some(snapshot);
            }
        }
        None
    }

    fn publish_live_clock(&self, snapshot: &LiveClockSnapshot) {
        self.clock_seq.fetch_add(1, Ordering::Relaxed);
        std::sync::atomic::fence(Ordering::Release);
        self.clock_ref_ns
            .store(snapshot.clock.ref_ns.to_bits(), Ordering::Relaxed);
        self.clock_ref_frame
            .store(snapshot.clock.ref_frame, Ordering::Relaxed);
        self.clock_rate
            .store(snapshot.clock.sample_rate, Ordering::Relaxed);
        self.clock_latency
            .store(snapshot.latency, Ordering::Relaxed);
        self.clock_project_frame
            .store(snapshot.project_frame, Ordering::Relaxed);
        self.clock_playing
            .store(u32::from(snapshot.playing), Ordering::Relaxed);
        self.clock_seq.fetch_add(1, Ordering::Release);
    }
}

pub struct Controller {
    /// Each command carries the graph epoch it was written for.
    queue: Producer<(u64, QueuedCommand)>,
    epoch: u64,
    sessions: Producer<(u64, crate::session::SessionLaunch)>,
    scene_clocks: Producer<QueuedSceneClock>,
    retired_scene_clocks: Consumer<QueuedSceneClock>,
    session_mix: Producer<SessionMixerUpdate>,
    retired_session_mix: Consumer<SessionMixerUpdate>,
    /// The output lives across a process boundary, even when callers use
    /// the controller directly rather than going through the driver.
    pub(super) require_shared_graphs: bool,
    /// Replacement graphs travel to the callback boxed, so the swap is a pointer move.
    graphs: Producer<Box<AudioGraph>>,
    /// Graphs the callback swapped out. Dropped here, never on the audio thread.
    retired: Consumer<Box<AudioGraph>>,
    sequencers: Producer<Box<ArrangementSequencer>>,
    retired_sequencers: Consumer<Box<ArrangementSequencer>>,
    captures: Producer<PendingTrackCapture>,
    retired_captures: Consumer<TrackCapture>,
    recovery: Producer<RecoveryItem>,
    recovery_ticket: u64,
    live_midi: LiveMidiSender,
    telemetry: Arc<EngineTelemetry>,
    /// `(id, state key)` of the last graph sent, so the next live swap
    /// knows which nodes keep their state (see `AudioGraph::set_previous`).
    last_nodes: Vec<(u32, u64)>,
    master_output_pair: usize,
    app_work: crate::graph::shared::AppWorkList,
}

#[derive(Clone, Copy)]
enum QueuedCommand {
    Engine(ScheduledCommand),
    Arrangement {
        project_frame: u64,
        command: EngineCommand,
    },
    SeekArrangement {
        project_frame: u64,
        revision: u64,
    },
}

/// Recovery transactions bypass ordinary command/pending saturation and are
/// applied immediately at the callback boundary before normal work.
pub const RECOVERY_CAPACITY: usize = 1024;

#[derive(Clone, Copy, Debug)]
struct RecoveryItem {
    ticket: u64,
    kind: u8,
    value: u64,
}

const RECOVERY_BARRIER: u8 = 0;
const RECOVERY_SILENCE: u8 = 1;

struct PendingTrackCapture {
    epoch: u64,
    capture: TrackCapture,
    begin: Option<(u32, u64, Option<CountIn>)>,
}

struct QueuedSceneClock {
    generation: u64,
    seek_revision: u64,
    update: Box<crate::session::SessionSceneClockUpdate>,
    graph_swaps: u64,
}

struct SessionMixerUpdate {
    epoch: u64,
    commands: Vec<EngineCommand>,
}

#[derive(Clone, Copy)]
struct PendingCommand {
    event: ScheduledCommand,
    arrangement: bool,
    /// Live delivery transaction that produced this command, retained so a
    /// dropped or evicted command can invalidate capture/take state.
    delivery_id: u64,
    /// One-based FIFO position, independent of routing IDs and frame order.
    live_position: u64,
    /// A release already discarded with its delivery, kept only until
    /// `fail_closed_live_nodes` has silenced its node. Never dispatched.
    lost_release: bool,
}

/// Node whose queued voice input `command` belongs to.
fn live_voice_node(command: EngineCommand) -> Option<u32> {
    match command {
        EngineCommand::LiveInputMidi { node, .. }
        | EngineCommand::NoteOn { node, .. }
        | EngineCommand::MidiFxNoteOn { node, .. }
        | EngineCommand::MidiFxMemberNoteOn { node, .. }
        | EngineCommand::NoteOff { node, .. }
        | EngineCommand::AllNotesOff { node }
        | EngineCommand::LiveMidi { node, .. } => Some(node),
        _ => None,
    }
}

/// Node that must be silenced when `command` is lost. Losing expression is
/// audible but cannot strand a voice; losing a release or reset can. Every
/// node returned here is also reported by [`live_voice_node`].
pub(crate) fn lost_release_node(command: EngineCommand) -> Option<u32> {
    match command {
        EngineCommand::LiveInputMidi {
            node,
            message:
                LiveMidiMessage::NoteOff(_)
                | LiveMidiMessage::NoteOn(_, 0)
                | LiveMidiMessage::Sustain(0..=63)
                | LiveMidiMessage::ControlChange(64, 0..=63)
                | LiveMidiMessage::ControlChange(120 | 121 | 123, _)
                | LiveMidiMessage::ChannelPanic
                | LiveMidiMessage::Panic,
            ..
        }
        | EngineCommand::NoteOn { node, .. }
        | EngineCommand::NoteOff { node, .. }
        | EngineCommand::AllNotesOff { node } => Some(node),
        _ => None,
    }
}

/// The messages at the front of the live ring that share one delivery ID.
struct LiveGroup {
    len: usize,
    delivery_id: u64,
    /// Newest stamp and oldest generation, applied to every member so the
    /// whole group plays, waits or is fenced together.
    time_ns: u64,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueError {
    Full,
}

impl Controller {
    /// Stop playback and seal the active take even when the ordinary
    /// command queue is full. There is only one owned capture per stream.
    pub fn stop_session_capture(&mut self, ticket: u32) {
        self.telemetry
            .session_trace_stop_request
            .store(ticket, Ordering::Release);
    }

    /// Queue a clock update with an optional scene launch at an exact sample.
    /// Invalidate a pending external update on source change or driver retirement.
    pub fn cancel_external_clock(&self) {
        self.telemetry
            .external_clock_generation
            .fetch_add(1, Ordering::AcqRel);
    }

    /// Queue the exact scene sample and the clock for that scene.
    pub fn schedule_session_scene(
        &mut self,
        update: crate::session::SessionSceneClockUpdate,
    ) -> Result<(), QueueError> {
        while self.retired_scene_clocks.pop().is_ok() {}
        let update = crate::process::shared(|| Box::new(update));
        crate::process::publish();
        self.scene_clocks
            .push(QueuedSceneClock {
                generation: self
                    .telemetry
                    .external_clock_generation
                    .load(Ordering::Acquire),
                seek_revision: self
                    .telemetry
                    .arrangement_seek_revision
                    .load(Ordering::Acquire),
                update,
                graph_swaps: self.telemetry.graph_swaps.load(Ordering::Acquire),
            })
            .map_err(|_| QueueError::Full)
    }

    /// Deliver all fader, mute and route changes together at one callback
    /// boundary. A busy renderer rejects the whole update so the editor can
    /// recalculate it from the latest mixer state.
    pub fn update_session_mixer(&mut self, commands: Vec<EngineCommand>) -> Result<(), QueueError> {
        // A node can have a gain, a pan, an audibility control, a direct
        // output and a gain plus an audibility control per return.
        const MAX_MIXER_COMMANDS: usize = crate::graph::MAX_NODES
            * (4 + 2 * daw_core::MAX_RETURNS + daw_core::drum_rack::DRUM_TOTAL_PADS);
        if commands.len() > MAX_MIXER_COMMANDS {
            return Err(QueueError::Full);
        }
        while self.retired_session_mix.pop().is_ok() {}
        let commands = if crate::process::is_shared(commands.as_ptr()) {
            commands
        } else {
            crate::process::shared(|| commands.clone())
        };
        crate::process::publish();
        self.session_mix
            .push(SessionMixerUpdate {
                epoch: self.epoch,
                commands,
            })
            .map_err(|_| QueueError::Full)
    }

    pub fn start_track_capture(&mut self, capture: TrackCapture) -> Result<(), QueueError> {
        self.enqueue_track_capture(PendingTrackCapture {
            epoch: self.epoch,
            capture,
            begin: None,
        })
    }

    /// Begin the take at the same time as attaching the capture to the graph.
    /// A full queue rejects both operations.
    pub fn begin_track_capture(
        &mut self,
        capture: TrackCapture,
        ticket: u32,
        start_frame: u64,
        count_in: Option<CountIn>,
    ) -> Result<(), QueueError> {
        self.enqueue_track_capture(PendingTrackCapture {
            epoch: self.epoch,
            capture,
            begin: Some((ticket, start_frame, count_in)),
        })
    }

    fn enqueue_track_capture(&mut self, pending: PendingTrackCapture) -> Result<(), QueueError> {
        while self.retired_captures.pop().is_ok() {}
        crate::process::publish();
        self.app_work.add(vec![pending.capture.app_work()]);
        self.captures.push(pending).map_err(|_| QueueError::Full)
    }

    /// One SPSC publication admits or rejects an entire multi-track launch.
    pub fn launch_session(
        &mut self,
        launch: crate::session::SessionLaunch,
    ) -> Result<(), QueueError> {
        crate::process::publish();
        self.sessions.push((self.epoch, launch)).map_err(|_| {
            self.telemetry
                .queue_overflows
                .fetch_add(1, Ordering::Relaxed);
            QueueError::Full
        })
    }

    /// Schedule at a precise *absolute* engine frame.
    pub fn schedule(&mut self, command: ScheduledCommand) -> Result<(), QueueError> {
        self.enqueue(QueuedCommand::Engine(command))
    }

    fn enqueue(&mut self, command: QueuedCommand) -> Result<(), QueueError> {
        self.queue.push((self.epoch, command)).map_err(|_| {
            self.telemetry
                .queue_overflows
                .fetch_add(1, Ordering::Relaxed);
            QueueError::Full
        })
    }

    /// Ordered barrier: discard old Arrangement events and reset voices without
    /// reopening the device. Subsequent events use the new project clock.
    pub fn seek_arrangement(
        &mut self,
        project_frame: u64,
        revision: u64,
    ) -> Result<(), QueueError> {
        self.enqueue(QueuedCommand::SeekArrangement {
            project_frame,
            revision,
        })
    }

    pub fn schedule_arrangement(
        &mut self,
        project_frame: u64,
        command: EngineCommand,
    ) -> Result<(), QueueError> {
        self.enqueue(QueuedCommand::Arrangement {
            project_frame,
            command,
        })
    }

    /// What the app runs for the graphs this engine got.
    pub(crate) fn app_work(&self) -> crate::graph::shared::AppWorkList {
        self.app_work.clone()
    }

    fn can_replace(&self, graph: &AudioGraph) -> bool {
        !self.graphs.is_full()
            && !graph.has_blocking_media()
            && (!self.require_shared_graphs || graph.is_shared())
    }

    /// Hand a freshly compiled graph to the running callback without reopening
    /// the device. The callback swaps it in at the next block boundary, stops the
    /// transport and clears pending events; send Seek/Play afterwards. Opening a
    /// new PulseAudio stream costs up to ~2 s before the server starts pulling
    /// audio, so playback restarts reuse the open stream through this path.
    pub fn replace_graph(&mut self, graph: AudioGraph) -> Result<(), Box<AudioGraph>> {
        if !self.can_replace(&graph) {
            return Err(Box::new(graph));
        }
        self.collect_retired();
        let master_output_pair = graph.master_output_pair();
        self.publish_graph(crate::process::shared(|| Box::new(graph)))?;
        self.master_output_pair = master_output_pair;
        self.epoch += 1;
        Ok(())
    }

    /// Swap in `graph` while playing, without stopping the transport. The
    /// callback crossfades from the old graph over `LIVE_SWAP_FADE_FRAMES`,
    /// keeps the play state, position and loop, drops queued arrangement
    /// events (the caller reschedules from the rebase point) and publishes
    /// `revision` as the arrangement seek revision once adopted, with the
    /// rebase frame in `EngineTelemetry::live_swap_frame`. Commands already
    /// queued stay valid (the epoch is unchanged), so node ids must keep
    /// their meaning across the swap.
    pub fn replace_graph_live(
        &mut self,
        mut graph: AudioGraph,
        revision: u64,
    ) -> Result<(), Box<AudioGraph>> {
        // A live fade combines stereo masters before the physical write.
        // Changing the destination needs the ordinary graph replacement.
        if !self.can_replace(&graph) || graph.master_output_pair() != self.master_output_pair {
            return Err(Box::new(graph));
        }
        self.collect_retired();
        graph.live_swap = Some(revision);
        let graph = crate::process::shared(|| {
            graph.set_previous(&self.last_nodes);
            Box::new(graph)
        });
        self.publish_graph(graph)
    }

    fn publish_graph(&mut self, graph: Box<AudioGraph>) -> Result<(), Box<AudioGraph>> {
        let keys = graph.node_keys();
        // Only this producer can occupy the slot checked by the caller.
        // Register recovery before the renderer can take ownership.
        self.app_work.add(graph.app_work());
        crate::process::publish();
        self.graphs
            .push(graph)
            .map_err(|rtrb::PushError::Full(mut graph)| {
                graph.live_swap = None;
                graph
            })?;
        self.last_nodes = keys;
        Ok(())
    }

    /// Replace the playing graph's arrangement sequencer after an edit that
    /// changes only the schedule (automation, groove), without rebuilding
    /// the graph. The callback releases the old sequencer's notes and chases
    /// the new one at the current position. A sequencer older (by
    /// [`ArrangementSequencer::revision`]) than the graph's is discarded, so
    /// a later live graph swap always wins.
    pub fn replace_sequencer(
        &mut self,
        sequencer: ArrangementSequencer,
    ) -> Result<(), Box<ArrangementSequencer>> {
        self.collect_retired();
        let sequencer = crate::process::shared(|| Box::new(sequencer));
        crate::process::publish();
        self.sequencers
            .push(sequencer)
            .map_err(|rtrb::PushError::Full(sequencer)| sequencer)
    }

    /// Drop graphs the callback has released. Cheap; call from the UI loop.
    pub fn collect_retired(&mut self) -> usize {
        let mut dropped = 0;
        while let Ok(sequencer) = self.retired_sequencers.pop() {
            drop(sequencer);
        }
        while self.retired_session_mix.pop().is_ok() {}
        while self.retired_scene_clocks.pop().is_ok() {}
        while let Ok(graph) = self.retired.pop() {
            drop(graph);
            dropped += 1;
        }
        dropped
    }

    /// True once every replacement graph sent so far has been taken by the callback.
    pub fn graph_swap_settled(&self) -> bool {
        self.graphs.slots() == GRAPH_SWAP_CAPACITY
    }

    /// For UI actions. Applies on or after the next hardware block boundary.
    pub fn immediate(&mut self, command: EngineCommand) -> Result<(), QueueError> {
        self.schedule(ScheduledCommand {
            at_engine_frame: 0,
            command,
        })
    }

    pub fn telemetry(&self) -> &Arc<EngineTelemetry> {
        &self.telemetry
    }

    fn enqueue_recovery(&mut self, kind: u8, value: u64) -> Result<u64, QueueError> {
        let ticket = self.recovery_ticket;
        self.recovery
            .push(RecoveryItem {
                ticket,
                kind,
                value,
            })
            .map_err(|_| QueueError::Full)?;
        self.recovery_ticket = ticket.saturating_add(1);
        Ok(ticket)
    }

    /// Queue an ordered live-input recovery barrier independent of normal
    /// command-ring and pending-store capacity.
    pub fn recovery_barrier(&mut self, generation: u64) -> Result<u64, QueueError> {
        self.enqueue_recovery(RECOVERY_BARRIER, generation)
    }

    /// Queue an emergency silence destination after its barrier.
    pub fn recovery_silence(&mut self, node: u32) -> Result<u64, QueueError> {
        self.enqueue_recovery(RECOVERY_SILENCE, u64::from(node))
    }

    /// Highest recovery ticket acknowledged as applied by the callback.
    pub fn recovery_applied(&self) -> u64 {
        self.telemetry.recovery_applied.load(Ordering::Acquire)
    }

    /// A sender for timestamped live MIDI that bypasses the command queue
    /// and plays each event at its stamp plus one buffer (see
    /// [`crate::live_midi`]). Hand it to the MIDI input thread.
    pub fn live_midi_sender(&self) -> LiveMidiSender {
        self.live_midi.clone()
    }

    pub fn engine_frame_snapshot(&self) -> u64 {
        self.telemetry.rendered_frames.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RampParam {
    Gain,
    Pan,
}

#[derive(Debug, Clone, Copy)]
struct GainRamp {
    node: u32,
    param: RampParam,
    next_gain: f32,
    step: f32,
    target: f32,
    remaining: u32,
    span: Option<AutomationSpan>,
}

impl GainRamp {
    fn next(&mut self) -> (f32, bool) {
        if let Some(span) = self.span.as_mut() {
            let done = span.remaining() == 0;
            return (span.next(), done);
        }
        if self.remaining <= 1 {
            return (self.target, true);
        }
        self.next_gain += self.step;
        self.remaining -= 1;
        (self.next_gain, false)
    }
}

/// Mix only complete physical pairs, leaving a dangling odd channel silent.
fn put_stereo_pair(frame: &mut [f32], first: usize, sample: StereoFrame) {
    if let Some([left, right]) = frame.get_mut(first..first + 2) {
        *left += sample.left;
        *right += sample.right;
    }
}

/// Interpolate without changing any sample common to the two graphs.
fn fade_sample(old: StereoFrame, new: StereoFrame, remaining: f32) -> StereoFrame {
    StereoFrame {
        left: old.left + (new.left - old.left) * (1.0 - remaining),
        right: old.right + (new.right - old.right) * (1.0 - remaining),
    }
}

/// Monitoring-only master comparison stage. The graph supplies an aligned
/// pre-effects master tap delayed by the master chain's intrinsic latency;
/// blending, attenuation and mono fold happen before the hardware write and
/// only for live output (never for export or offline renders). All changes
/// glide with a 12 ms one-pole, so toggles never click.
#[derive(Clone, Copy, Debug)]
struct MasterMonitor {
    before: f32,
    gain: f32,
    mono: f32,
    target_before: f32,
    target_gain: f32,
    target_mono: f32,
    alpha: f32,
    active: bool,
}

impl MasterMonitor {
    const TAU_S: f32 = 0.012;

    fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1) as f32;
        Self {
            before: 0.0,
            gain: 1.0,
            mono: 0.0,
            target_before: 0.0,
            target_gain: 1.0,
            target_mono: 0.0,
            alpha: 1.0 - (-1.0 / (Self::TAU_S * rate)).exp(),
            active: false,
        }
    }

    fn set_target(&mut self, before: bool, gain_db: f32, mono: bool) {
        let gain_db = if gain_db.is_finite() {
            gain_db.clamp(-24.0, 0.0)
        } else {
            0.0
        };
        self.target_before = if before { 1.0 } else { 0.0 };
        self.target_gain = 10.0_f32.powf(gain_db / 20.0);
        self.target_mono = if mono { 1.0 } else { 0.0 };
        self.active = self.target_before != 0.0
            || self.target_gain != 1.0
            || self.target_mono != 0.0
            || self.before != self.target_before
            || self.gain != self.target_gain
            || self.mono != self.target_mono;
    }

    /// There is no audible signal to crossfade while stopped and not
    /// monitoring. Settle before the first Play or Monitoring callback.
    fn settle(&mut self) {
        self.before = self.target_before;
        self.gain = self.target_gain;
        self.mono = self.target_mono;
        self.active = self.before != 0.0 || self.gain != 1.0 || self.mono != 0.0;
    }

    #[inline]
    fn step(&mut self, wet: StereoFrame, dry: StereoFrame) -> StereoFrame {
        if !self.active {
            return wet;
        }
        let alpha = self.alpha;
        self.before += (self.target_before - self.before) * alpha;
        self.gain += (self.target_gain - self.gain) * alpha;
        self.mono += (self.target_mono - self.mono) * alpha;
        const SNAP: f32 = 1.0e-4;
        if (self.target_before - self.before).abs() < SNAP {
            self.before = self.target_before;
        }
        if (self.target_gain - self.gain).abs() < SNAP {
            self.gain = self.target_gain;
        }
        if (self.target_mono - self.mono).abs() < SNAP {
            self.mono = self.target_mono;
        }
        let before = self.before.clamp(0.0, 1.0);
        let mono = self.mono.clamp(0.0, 1.0);
        let settled = self.before == self.target_before
            && self.gain == self.target_gain
            && self.mono == self.target_mono;
        if settled
            && self.target_before == 0.0
            && self.target_gain == 1.0
            && self.target_mono == 0.0
        {
            self.active = false;
        }
        self.apply_with_mix(wet, dry, before, mono)
    }

    #[inline]
    fn apply(&self, wet: StereoFrame, dry: StereoFrame) -> StereoFrame {
        self.apply_with_mix(
            wet,
            dry,
            self.before.clamp(0.0, 1.0),
            self.mono.clamp(0.0, 1.0),
        )
    }

    #[inline]
    fn apply_with_mix(
        &self,
        wet: StereoFrame,
        dry: StereoFrame,
        before: f32,
        mono: f32,
    ) -> StereoFrame {
        if before == 0.0 && mono == 0.0 && self.gain == 1.0 {
            return wet;
        }
        let mut out = StereoFrame {
            left: wet.left + (dry.left - wet.left) * before,
            right: wet.right + (dry.right - wet.right) * before,
        };
        if mono > 0.0 {
            let mid = (out.left + out.right) * 0.5;
            out.left += (mid - out.left) * mono;
            out.right += (mid - out.right) * mono;
        }
        out.left *= self.gain;
        out.right *= self.gain;
        out
    }
}

/// Longest wait for stretched clips at a seek target, in milliseconds.
const SEEK_HOLD_MS: u64 = 100;

/// An Arrangement seek that has been received but not performed.
#[derive(Clone, Copy)]
struct HeldSeek {
    project_frame: u64,
    revision: u64,
    /// Engine frame at which the seek happens even if a clip is not ready.
    deadline: u64,
    /// The deadline has already been moved behind a loop wrap.
    past_wrap: bool,
}

#[derive(Clone, Copy)]
enum RenderProcessingMode {
    Live,
    Offline { preserve_nonfinite: bool },
}

pub struct RenderEngine {
    graph: Box<AudioGraph>,
    /// Longest device callback seen on this stream, 0 away from a device.
    largest_callback: usize,
    /// Device callbacks noted, counting no further than the second.
    callbacks_noted: u8,
    /// Common divisor of `LIVE_BLOCK` and every device callback seen.
    callback_granularity: usize,
    commands: Consumer<(u64, QueuedCommand)>,
    epoch: u64,
    sessions: Consumer<(u64, crate::session::SessionLaunch)>,
    scene_clocks: Consumer<QueuedSceneClock>,
    retired_scene_clocks: Producer<QueuedSceneClock>,
    pending_scene_clock: Option<QueuedSceneClock>,
    session_mix: Consumer<SessionMixerUpdate>,
    retired_session_mix: Producer<SessionMixerUpdate>,
    graphs: Consumer<Box<AudioGraph>>,
    retired: Producer<Box<AudioGraph>>,
    sequencers: Consumer<Box<ArrangementSequencer>>,
    retired_sequencers: Producer<Box<ArrangementSequencer>>,
    captures: Consumer<PendingTrackCapture>,
    retired_captures: Producer<TrackCapture>,
    capture: Option<TrackCapture>,
    recovery: Consumer<RecoveryItem>,
    live_midi: Consumer<TimedLiveMidi>,
    live_midi_rejections: Producer<u64>,
    live_consumed: u64,
    live_settled: Arc<AtomicU64>,
    live_rejection_overflow: Arc<std::sync::atomic::AtomicBool>,
    live_midi_fence: u64,
    live_clock: LiveClock,
    telemetry: Arc<EngineTelemetry>,
    pending: [Option<PendingCommand>; MAX_PENDING_COMMANDS],
    pending_len: usize,
    gain_ramps: [Option<GainRamp>; MAX_GAIN_RAMPS],
    engine_frame: u64,
    project_frame: u64,
    playing: bool,
    monitoring: bool,
    arrangement_origin: (u64, u64),
    arrangement_seek_revision: u64,
    /// A seek waiting for the stretched clips at its target.
    held_seek: Option<HeldSeek>,
    /// `(start, end)` while the Arrangement loop is enabled.
    loop_range: Option<(u64, u64)>,
    timeline_frame: u64,
    /// The graph being faded out after a live swap, and frames left.
    fading: Option<Box<AudioGraph>>,
    fade_left: u32,
    /// Output of one rendered block.
    block: Box<[StereoFrame; crate::graph::MAX_BLOCK]>,
    meter_wet: Box<[StereoFrame; crate::graph::MAX_BLOCK]>,
    meter_dry: Box<[StereoFrame; crate::graph::MAX_BLOCK]>,
    /// Direct pairs for the per-frame path, including a fade that runs there.
    aux_frame: [StereoFrame; crate::graph::MAX_OUTPUT_PAIRS],
    aux_pairs: usize,
    /// Aligned direct outputs while the two graphs overlap in blocks.
    fade_aux: Box<[[StereoFrame; crate::graph::MAX_OUTPUT_PAIRS]; crate::graph::MAX_BLOCK]>,
    /// Worker threads for multi-core block rendering, if enabled.
    pool: Option<crate::parallel::RenderPool>,
    /// The graph's sequencer must chase before its next event (after a
    /// seek, a start from stop, a loop wrap or a graph adoption).
    chase_pending: bool,
    /// The loop just wrapped: release the sequencer's notes, then chase.
    wrap_pending: bool,
    /// A live swap was adopted: the next chase hands notes over from the
    /// fading graph's sequencer instead of striking inherited voices again.
    handover_pending: bool,
    /// Crossfade length for audio clips at the loop wrap.
    loop_seam_frames: u64,
    /// Frames until the next scope sample (see [`ScopeRing::DECIMATION`]).
    scope_phase: u32,
    /// Live master EBU R128 and true-peak measurements (preallocated and
    /// boxed so the engine value stays small on a test or UI thread stack).
    live_loudness: Box<crate::loudness::LiveLoudness>,
    live_loudness_dry: Box<crate::loudness::LiveLoudness>,
    live_true_peak: Box<crate::loudness::LiveTruePeak>,
    /// Separate post-monitor estimator for the output clip latch. Keeping it
    /// independent avoids feeding audition or count-in into Match analysis.
    output_true_peak: Box<crate::loudness::LiveTruePeak>,
    /// Monitoring-only Before/After, level and mono stage.
    master_monitor: MasterMonitor,
    count_in: Option<ActiveCountIn>,
    session_recording_ticket: u32,
    /// Set for a device: carries the last played level down after a stop or a
    /// seek. `None` renders the exact program.
    transport_tail: Option<Box<crate::transport_tail::TransportTail>>,
    #[cfg(feature = "test-gates")]
    rehearsed: rehearsal::Rehearsed,
}

/// Default loop-wrap crossfade for audio clips.
pub const LOOP_SEAM_MS: u64 = 5;

pub fn create_engine(graph: AudioGraph) -> (Controller, RenderEngine) {
    assert!(
        !graph.has_blocking_media(),
        "blocking media requires the offline renderer"
    );
    crate::process::shared(|| create_render_engine(graph))
}

pub(crate) fn create_render_engine(graph: AudioGraph) -> (Controller, RenderEngine) {
    #[cfg(feature = "test-gates")]
    let rehearsed = graph.is_shared().then(Default::default);
    let loop_seam_frames = u64::from(graph.sample_rate()) * LOOP_SEAM_MS / 1000;
    let sample_rate = graph.sample_rate();
    let (queue, commands) = RingBuffer::new(COMMAND_RING_CAPACITY);
    let (session_queue, sessions) = RingBuffer::new(16);
    let (scene_clock_queue, scene_clocks) = RingBuffer::new(1);
    let (retired_scene_clock_queue, retired_scene_clocks) = RingBuffer::new(2);
    let (session_mix_queue, session_mix) = RingBuffer::new(1);
    let (retired_session_mix_queue, retired_session_mix) = RingBuffer::new(2);
    let (graph_queue, graphs) = RingBuffer::new(GRAPH_SWAP_CAPACITY);
    // Room for every in-flight replacement plus the current graph, so the
    // callback can always retire without dropping.
    let (retired_queue, retired) = RingBuffer::new(GRAPH_SWAP_CAPACITY + 1);
    let (sequencer_queue, sequencers) = RingBuffer::new(SEQUENCER_SWAP_CAPACITY);
    // Each adoption retires exactly one box (the old or a stale incoming one).
    let (retired_sequencer_queue, retired_sequencers) =
        RingBuffer::new(SEQUENCER_SWAP_CAPACITY + 1);
    let (live_midi_queue, live_midi) = RingBuffer::new(LIVE_MIDI_CAPACITY);
    let (rejection_queue, rejection_consumer) = RingBuffer::new(LIVE_REJECTION_CAPACITY);
    let rejections = Arc::new(LiveDeliveryRejections::new(rejection_consumer));
    let rejection_overflow = rejections.overflow_flag();
    let (capture_queue, captures) = RingBuffer::new(1);
    let (retired_capture_queue, retired_captures) = RingBuffer::new(2);
    let (recovery_queue, recovery) = RingBuffer::new(RECOVERY_CAPACITY);
    // Start the live clock's epoch here, not on the audio thread.
    let _ = live_clock_ns();
    let live_clock = LiveClock::new(graph.sample_rate());
    let telemetry = Arc::new(EngineTelemetry::default());
    let last_nodes = graph.node_keys();
    let app_work = crate::graph::shared::AppWorkList::default();
    app_work.add(graph.app_work());
    let controller = Controller {
        require_shared_graphs: false,
        app_work,
        last_nodes,
        master_output_pair: graph.master_output_pair(),
        live_midi: LiveMidiSender::new(
            live_midi_queue,
            Arc::clone(&telemetry),
            Arc::clone(&rejections),
        ),
        queue,
        sessions: session_queue,
        scene_clocks: scene_clock_queue,
        retired_scene_clocks,
        session_mix: session_mix_queue,
        retired_session_mix,
        graphs: graph_queue,
        retired,
        sequencers: sequencer_queue,
        retired_sequencers,
        captures: capture_queue,
        retired_captures,
        recovery: recovery_queue,
        recovery_ticket: 1,
        epoch: 0,
        telemetry: Arc::clone(&telemetry),
    };
    let engine = RenderEngine {
        graph: Box::new(graph),
        largest_callback: 0,
        callbacks_noted: 0,
        callback_granularity: crate::live_plugin::LIVE_BLOCK,
        commands,
        sessions,
        scene_clocks,
        retired_scene_clocks: retired_scene_clock_queue,
        pending_scene_clock: None,
        session_mix,
        retired_session_mix: retired_session_mix_queue,
        graphs,
        retired: retired_queue,
        sequencers,
        retired_sequencers: retired_sequencer_queue,
        captures,
        retired_captures: retired_capture_queue,
        capture: None,
        recovery,
        live_midi,
        live_midi_rejections: rejection_queue,
        live_consumed: 0,
        live_settled: rejections.settled_counter(),
        live_rejection_overflow: rejection_overflow,
        live_midi_fence: 0,
        live_clock,
        epoch: 0,
        telemetry,
        pending: [None; MAX_PENDING_COMMANDS],
        pending_len: 0,
        gain_ramps: [None; MAX_GAIN_RAMPS],
        engine_frame: 0,
        project_frame: 0,
        playing: false,
        monitoring: false,
        arrangement_origin: (0, 0),
        arrangement_seek_revision: 0,
        held_seek: None,
        fading: None,
        fade_left: 0,
        block: Box::new([StereoFrame::ZERO; crate::graph::MAX_BLOCK]),
        meter_wet: Box::new([StereoFrame::ZERO; crate::graph::MAX_BLOCK]),
        meter_dry: Box::new([StereoFrame::ZERO; crate::graph::MAX_BLOCK]),
        aux_frame: [StereoFrame::ZERO; crate::graph::MAX_OUTPUT_PAIRS],
        aux_pairs: 0,
        fade_aux: Box::new(
            [[StereoFrame::ZERO; crate::graph::MAX_OUTPUT_PAIRS]; crate::graph::MAX_BLOCK],
        ),
        pool: None,
        chase_pending: true,
        wrap_pending: false,
        handover_pending: false,
        loop_seam_frames,
        loop_range: None,
        timeline_frame: 0,
        scope_phase: 0,
        live_loudness: Box::new(crate::loudness::LiveLoudness::new(sample_rate)),
        live_loudness_dry: Box::new(crate::loudness::LiveLoudness::new(sample_rate)),
        live_true_peak: Box::new(crate::loudness::LiveTruePeak::new()),
        output_true_peak: Box::new(crate::loudness::LiveTruePeak::new()),
        master_monitor: MasterMonitor::new(sample_rate),
        count_in: None,
        session_recording_ticket: 0,
        transport_tail: None,
        #[cfg(feature = "test-gates")]
        rehearsed,
    };
    (controller, engine)
}

impl RenderEngine {
    fn recording(&self) -> bool {
        let start = self.telemetry.recording_start.load(Ordering::Acquire);
        start != 0 && self.engine_frame >= start
    }

    pub fn graph(&self) -> &AudioGraph {
        &self.graph
    }

    pub fn engine_frame(&self) -> u64 {
        self.engine_frame
    }

    pub fn project_frame(&self) -> u64 {
        self.project_frame
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    /// Swap in a replacement graph if one is waiting. Never allocates or drops:
    /// the old box goes back to the control thread through `retired`.
    fn adopt_replacement_graph(&mut self) {
        // Only take a new graph when the old one is guaranteed a return slot.
        // While a live swap is still fading, the faded graph holds that slot.
        while self.retired.slots() > 0 && self.fading.is_none() {
            let Ok(mut next) = self.graphs.pop() else {
                break;
            };
            self.invalidate_session_trace();
            self.keep_newest_sequencer(&mut next);
            if next.live_swap.is_some()
                && let Some(range) = next.live_arrangement_loop.take()
            {
                self.loop_range = range;
            }
            next.set_loop_seam(self.loop_range, self.loop_seam_frames);
            if let Some(revision) = next.live_swap.take() {
                let mut old = std::mem::replace(&mut self.graph, next);
                // Unchanged nodes keep their voices, tails and cursors.
                self.graph.adopt_state_from(&mut old);
                let schedule = self.graph.take_sequencer();
                self.graph.retain_plugin_automation(schedule.as_deref());
                if let Some(schedule) = schedule {
                    self.graph.put_sequencer(schedule);
                }
                if let Some(count) = &self.count_in {
                    self.graph.set_gain(count.spec.metronome_node, 0.0);
                }
                self.graph
                    .set_loop_seam(self.loop_range, self.loop_seam_frames);
                self.prepare_loop_warp_hint();
                self.fading = Some(old);
                self.handover_pending = true;
                self.fade_left = LIVE_SWAP_FADE_FRAMES;
                self.drop_arrangement_pending();
                self.gain_ramps.fill(None);
                // Rebase the arrangement clock here so the caller can
                // reschedule from one known point, loops included.
                self.timeline_frame = self.project_frame;
                self.arrangement_origin = (self.engine_frame, self.project_frame);
                // A seek made after this graph may have gone first.
                self.arrangement_seek_revision = self.arrangement_seek_revision.max(revision);
                self.telemetry
                    .live_swap_frame
                    .store(self.project_frame, Ordering::Relaxed);
                self.chase_pending = true;
                self.telemetry.graph_swaps.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            // A hard replacement changes the meaning of node IDs. Do not
            // append audio from a different graph to an attached take.
            if let Some(capture) = &self.capture
                && !capture.stopped()
            {
                capture.interrupt();
            }
            // The queued Stop belongs to the old graph and is dropped below.
            self.mark_transport_cut();
            self.clear_count_in();
            self.telemetry.recording_start.store(0, Ordering::Release);
            let old = std::mem::replace(&mut self.graph, next);
            if let Err(rtrb::PushError::Full(old)) = self.retired.push(old) {
                // Unreachable given the slot check; leak rather than free here.
                std::mem::forget(old);
            }
            self.prepare_loop_warp_hint();
            self.pending[..self.pending_len].fill(None);
            self.pending_len = 0;
            self.gain_ramps.fill(None);
            self.epoch += 1;
            self.playing = false;
            self.monitoring = false;
            self.chase_pending = true;
            self.telemetry.graph_swaps.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Hints the current loop range to the playing graph's warped voices.
    fn prepare_loop_warp_hint(&mut self) {
        if let Some(range) = self.loop_range {
            self.graph.prepare_warp_jumps(range);
        }
    }

    /// A graph compiled before a sequencer-only update must not bring back
    /// the older schedule: trade sequencers so the newest stays. Moves boxes.
    fn keep_newest_sequencer(&mut self, next: &mut AudioGraph) {
        if let (Some(current), Some(incoming)) =
            (self.graph.sequencer_revision(), next.sequencer_revision())
            && current > incoming
            && let (Some(newer), Some(older)) = (self.graph.take_sequencer(), next.take_sequencer())
        {
            next.put_sequencer(newer);
            self.graph.put_sequencer(older);
        }
    }

    /// Adopt sequencer-only replacements. Never allocates or drops: every
    /// box leaves through `retired_sequencers`.
    fn adopt_replacement_sequencer(&mut self) {
        while self.retired_sequencers.slots() > 0 {
            let Ok(incoming) = self.sequencers.pop() else {
                break;
            };
            let newer = self
                .graph
                .sequencer_revision()
                .is_some_and(|current| incoming.revision() > current);
            let retire = if newer {
                self.swap_sequencer(incoming)
            } else {
                Some(incoming)
            };
            if let Some(old) = retire
                && let Err(rtrb::PushError::Full(old)) = self.retired_sequencers.push(old)
            {
                // Unreachable: the loop checked for a free slot.
                std::mem::forget(old);
            }
        }
    }

    fn swap_sequencer(
        &mut self,
        mut incoming: Box<ArrangementSequencer>,
    ) -> Option<Box<ArrangementSequencer>> {
        let mut old = self.graph.take_sequencer();
        self.graph.clear_native_effect_automation();
        self.graph.retain_plugin_automation(Some(&incoming));
        if self.playing {
            match old.as_mut() {
                // Same voices still playing: hand over note by note.
                Some(old) if !self.chase_pending && !self.wrap_pending => {
                    incoming.take_over(self.project_frame, old, |action| {
                        self.apply_arrangement_action(action)
                    });
                }
                Some(old) => {
                    old.release_all(|command| self.apply_command(command));
                    self.chase_pending = true;
                }
                None => self.chase_pending = true,
            }
        }
        self.graph.put_sequencer(incoming);
        old
    }

    /// Remove queued arrangement events in place (no allocation).
    fn drop_arrangement_pending(&mut self) {
        let mut keep = 0;
        for index in 0..self.pending_len {
            if self.pending[index].is_some_and(|pending| !pending.arrangement) {
                self.pending[keep] = self.pending[index];
                keep += 1;
            }
        }
        self.pending[keep..self.pending_len].fill(None);
        self.pending_len = keep;
    }

    /// Mix the fading graph's frame into `sample` and retire it at the end.
    fn crossfade(
        &mut self,
        sample: StereoFrame,
        render_old: impl FnOnce(&mut AudioGraph, &AudioGraph) -> StereoFrame,
    ) -> StereoFrame {
        let Some(old) = self.fading.as_mut() else {
            return sample;
        };
        // The new graph rendered this frame first; sources it took over
        // lend their frames to the old one.
        let previous = render_old(old, &self.graph);
        let previous = if self.playing || self.monitoring {
            old.align_hardware_master(previous)
        } else {
            previous
        };
        let t = self.fade_left as f32 / LIVE_SWAP_FADE_FRAMES as f32;
        if self.aux_pairs > 0 && (self.playing || self.monitoring) {
            let mut previous_aux = [StereoFrame::ZERO; crate::graph::MAX_OUTPUT_PAIRS];
            old.auxiliary_frame(&mut previous_aux[..self.aux_pairs]);
            for (current, old) in self.aux_frame[..self.aux_pairs]
                .iter_mut()
                .zip(previous_aux)
            {
                *current = fade_sample(old, *current, t);
            }
        }
        self.fade_left -= 1;
        self.finish_crossfade();
        fade_sample(previous, sample, t)
    }

    fn finish_crossfade(&mut self) {
        if self.fade_left == 0
            && let Some(mut old) = self.fading.take()
        {
            self.graph.finish_spatial_overlap(&mut old);
            if let Err(rtrb::PushError::Full(old)) = self.retired.push(old) {
                // Unreachable: adoption reserved this slot.
                std::mem::forget(old);
            }
        }
    }

    fn apply_live_midi_barrier(&mut self, generation: u64) {
        if generation <= self.live_midi_fence {
            return;
        }
        self.live_midi_fence = generation;
        // Pending live input from older generations can live at any frame.
        let fence = self.live_midi_fence;
        let mut keep = 0;
        for index in 0..self.pending_len {
            let stale = self.pending[index].is_some_and(|pending| {
                matches!(
                    pending.event.command,
                    EngineCommand::LiveInputMidi { generation, .. } if generation < fence
                )
            });
            if stale {
                if let Some(pending) = self.pending[index] {
                    self.report_live_rejection(pending.delivery_id);
                }
            } else {
                self.pending[keep] = self.pending[index];
                keep += 1;
            }
        }
        self.pending[keep..self.pending_len].fill(None);
        self.pending_len = keep;
    }

    fn drain_recovery(&mut self) {
        while let Ok(item) = self.recovery.pop() {
            match item.kind {
                RECOVERY_BARRIER => self.apply_live_midi_barrier(item.value),
                RECOVERY_SILENCE => {
                    let node = u32::try_from(item.value).unwrap_or(u32::MAX);
                    self.apply_command(EngineCommand::AllNotesOff { node });
                }
                _ => {}
            }
            self.telemetry
                .recovery_applied
                .store(item.ticket, Ordering::Release);
        }
    }

    /// Longest a seek waits for stretched clips before it happens anyway.
    fn seek_hold_frames(&self) -> u64 {
        u64::from(self.graph.sample_rate()) * SEEK_HOLD_MS / 1000
    }

    /// Performs the held seek if its clips are ready or it cannot wait longer.
    /// `frames` is the length of this callback.
    fn settle_held_seek(&mut self, frames: u64) {
        let Some(mut held) = self.held_seek else {
            return;
        };
        let may_wait = self.playing
            && !self.recording()
            && self.count_in.is_none()
            && self.fading.is_none()
            && self.engine_frame < held.deadline;
        // The old position keeps playing, so its loop may wrap during the wait.
        // A wrap at the end of the last callback has not been rendered yet, and
        // the clips still need their loop entry for it.
        let callback = frames.max(self.largest_callback as u64);
        let wait = held.deadline.saturating_sub(self.engine_frame) + callback;
        let to_wrap = if self.wrap_pending {
            Some(0)
        } else {
            self.loop_range
                .and_then(|(_, end)| end.checked_sub(self.project_frame))
                .filter(|&left| left > 0 && left <= wait)
        };
        if !may_wait
            || self
                .graph
                .prepare_warp_seek(held.project_frame, to_wrap.is_some())
        {
            self.finish_held_seek();
        } else if let Some(left) = to_wrap
            && !held.past_wrap
        {
            held.past_wrap = true;
            held.deadline = self.engine_frame + left + self.seek_hold_frames();
            self.held_seek = Some(held);
        }
    }

    fn finish_held_seek(&mut self) {
        let Some(held) = self.held_seek.take() else {
            return;
        };
        self.invalidate_session_trace();
        // Compact in place; never allocate or drop heap objects in the callback.
        let mut keep = 0;
        for index in 0..self.pending_len {
            if self.pending[index].is_some_and(|pending| !pending.arrangement) {
                self.pending[keep] = self.pending[index];
                keep += 1;
            }
        }
        self.pending[keep..self.pending_len].fill(None);
        self.pending_len = keep;
        self.mark_transport_cut();
        self.graph.reset();
        self.graph.warp_seek_to(held.project_frame);
        self.project_frame = held.project_frame;
        self.timeline_frame = held.project_frame;
        self.arrangement_origin = (self.engine_frame, held.project_frame);
        if held.revision < self.arrangement_seek_revision {
            // A live graph that came after this seek was taken before it. The
            // app waits for that graph's revision, which plays from here.
            self.telemetry
                .live_swap_frame
                .store(held.project_frame, Ordering::Relaxed);
        } else {
            self.arrangement_seek_revision = held.revision;
        }
        self.chase_pending = true;
    }

    /// Whether the graph that something was sent for is here. It may have come
    /// just after this callback looked, or wait for room. The old graph would
    /// use up a Play, and the new one would then stand still.
    fn has_graph(&self, epoch: u64) -> bool {
        epoch <= self.epoch
    }

    fn drain_inbox(&mut self, frames: u64) {
        // A new graph or clock must find the transport where the user put it.
        if !self.graphs.is_empty() || !self.scene_clocks.is_empty() {
            self.finish_held_seek();
        }
        self.adopt_replacement_graph();
        self.adopt_replacement_sequencer();
        self.drain_recovery();
        // SPSC queue is bounded. Every command is Copy, so popped payloads cannot free memory.
        while self
            .commands
            .peek()
            .is_ok_and(|next| self.has_graph(next.0))
            && let Ok((epoch, queued)) = self.commands.pop()
        {
            if epoch < self.epoch {
                // Written for a graph that has since been replaced.
                continue;
            }
            // Later commands act on the new position. A newer seek replaces it.
            if !matches!(queued, QueuedCommand::SeekArrangement { .. }) {
                self.finish_held_seek();
            }
            let (event, arrangement) = match queued {
                QueuedCommand::Engine(ScheduledCommand {
                    command: EngineCommand::LiveMidiBarrier { generation },
                    ..
                }) => {
                    self.apply_live_midi_barrier(generation);
                    continue;
                }
                QueuedCommand::Engine(event) => (event, false),
                QueuedCommand::Arrangement {
                    project_frame,
                    command,
                } => {
                    let (engine, project) = self.arrangement_origin;
                    (
                        ScheduledCommand {
                            at_engine_frame: engine
                                .saturating_add(project_frame.saturating_sub(project)),
                            command,
                        },
                        true,
                    )
                }
                QueuedCommand::SeekArrangement {
                    project_frame,
                    revision,
                } => {
                    // A newer seek does not get more time than the first.
                    let (deadline, past_wrap) = self.held_seek.map_or(
                        (self.engine_frame + self.seek_hold_frames(), false),
                        |held| (held.deadline, held.past_wrap),
                    );
                    self.held_seek = Some(HeldSeek {
                        project_frame,
                        revision,
                        deadline,
                        past_wrap,
                    });
                    continue;
                }
            };
            if !arrangement && event.at_engine_frame == 0 {
                match event.command {
                    // Apply at the ring position instead of the droppable
                    // pending store. Due commands queued before this stop are
                    // dispatched first; later commands are inserted after it.
                    EngineCommand::Stop => {
                        self.dispatch_due();
                        self.apply_command(EngineCommand::Stop);
                        continue;
                    }
                    EngineCommand::StopWithAck { ticket } => {
                        self.dispatch_due();
                        self.apply_command(EngineCommand::StopWithAck { ticket });
                        continue;
                    }
                    _ => {}
                }
            }
            if !self.insert_pending(event, arrangement, 0, 0) {
                self.fail_closed_dropped_command(event.command);
            }
        }
        self.settle_held_seek(frames);
    }

    fn dispatch_session_scene(&mut self) {
        if self.pending_scene_clock.is_none() {
            self.pending_scene_clock = self.scene_clocks.pop().ok();
        }
        let Some(pending) = &self.pending_scene_clock else {
            return;
        };
        let scene = pending.update.launch.is_some();
        let valid = self.playing
            && (!scene
                || (self.fading.is_none()
                    && pending.graph_swaps == self.telemetry.graph_swaps.load(Ordering::Relaxed)))
            && (!pending.update.external
                || (pending.generation
                    == self
                        .telemetry
                        .external_clock_generation
                        .load(Ordering::Acquire)
                    && pending.seek_revision == self.arrangement_seek_revision))
            && pending.update.sequencer.as_ref().is_none_or(|incoming| {
                self.graph
                    .sequencer_revision()
                    .is_none_or(|rev| incoming.revision() > rev)
            });
        if self.retired_scene_clocks.is_full()
            || (scene && valid && self.project_frame < pending.update.frame)
        {
            return;
        }
        let mut pending = self.pending_scene_clock.take().unwrap();
        let applied = valid && (!scene || self.project_frame == pending.update.frame);
        if applied {
            // Rebase a running loop on the same boundary as the clock so its
            // musical start and end do not drift with the old tempo. A range
            // already behind the playhead would wrap backwards; keep the old
            // bracket and let the next pulse recompute it.
            if let Some(range) = pending.update.loop_range
                && range.1 > self.project_frame
            {
                self.loop_range = Some(range);
                self.graph
                    .set_loop_seam(self.loop_range, self.loop_seam_frames);
                self.prepare_loop_warp_hint();
            }
            self.graph.apply_session_scene_clock(&mut pending.update);
            if let Some(incoming) = pending.update.sequencer.take() {
                pending.update.sequencer = self.swap_sequencer(incoming);
            }
        }
        if scene {
            let stamp = match (pending.update.external, applied) {
                (true, true) => &self.telemetry.external_clock_applied,
                (true, false) => &self.telemetry.external_clock_rejected,
                (false, true) => &self.telemetry.session_scene_applied,
                (false, false) => &self.telemetry.session_scene_rejected,
            };
            stamp.store(pending.update.ticket, Ordering::Release);
        }
        if let Err(rtrb::PushError::Full(pending)) = self.retired_scene_clocks.push(pending) {
            std::mem::forget(pending);
        }
    }

    fn apply_session_mixer_update(&mut self) {
        let ready = (self.session_mix.peek()).is_ok_and(|next| self.has_graph(next.epoch));
        #[cfg(test)]
        graph_order_tests::after_peek();
        if !ready || self.retired_session_mix.is_full() {
            return;
        }
        let Ok(update) = self.session_mix.pop() else {
            return;
        };
        if update.epoch == self.epoch {
            for &command in &update.commands {
                self.apply_command(command);
                self.graph.trace_session_mixer(self.project_frame, command);
            }
        }
        if let Err(rtrb::PushError::Full(update)) = self.retired_session_mix.push(update) {
            // The producer reserved capacity before adopting the update.
            std::mem::forget(update);
        }
    }

    /// Add a command to the time-ordered pending store (stable for equal
    /// frames). A full store counts an overflow and reports failed admission.
    /// A transport stop can evict an ordinary command, but never another stop.
    fn insert_pending(
        &mut self,
        event: ScheduledCommand,
        arrangement: bool,
        delivery_id: u64,
        live_position: u64,
    ) -> bool {
        if self.pending_len == MAX_PENDING_COMMANDS {
            let emergency = matches!(
                event.command,
                EngineCommand::Stop | EngineCommand::StopWithAck { .. }
            );
            if !emergency {
                self.telemetry
                    .pending_overflows
                    .fetch_add(1, Ordering::Relaxed);
                return false;
            }
            // Never evict another accepted stop: its acknowledgement may be
            // the only boundary a handover is waiting for. Drop the farthest
            // future ordinary command instead.
            let victim = (0..self.pending_len).rev().find(|&index| {
                self.pending[index].is_some_and(|entry| {
                    !matches!(
                        entry.event.command,
                        EngineCommand::Stop | EngineCommand::StopWithAck { .. }
                    )
                })
            });
            let Some(victim) = victim else {
                // Every slot already holds a stop; the transport is stopped
                // and this redundant request is the one to drop.
                self.telemetry
                    .pending_overflows
                    .fetch_add(1, Ordering::Relaxed);
                return false;
            };
            // A live delivery leaves as a whole. Its members are adjacent (see
            // `drain_live_midi`), and the victim is the last of them.
            let mut start = victim;
            while start > 0 && self.same_pending_delivery(start - 1, victim) {
                start -= 1;
            }
            self.telemetry
                .pending_overflows
                .fetch_add((victim + 1 - start) as u64, Ordering::Relaxed);
            self.evict_pending_delivery(start, victim + 1);
        }
        let mut index = self.pending_len;
        while index > 0
            && self.pending[index - 1]
                .is_some_and(|entry| entry.event.at_engine_frame > event.at_engine_frame)
        {
            self.pending[index] = self.pending[index - 1];
            index -= 1;
        }
        self.pending[index] = Some(PendingCommand {
            event,
            arrangement,
            delivery_id,
            live_position,
            lost_release: false,
        });
        self.pending_len += 1;
        true
    }

    /// Whether two pending entries belong to the same tagged live delivery.
    fn same_pending_delivery(&self, a: usize, b: usize) -> bool {
        match (self.pending[a], self.pending[b]) {
            (Some(a), Some(b)) => a.delivery_id != 0 && a.delivery_id == b.delivery_id,
            _ => false,
        }
    }

    /// Remove `pending[start..end]`, one complete delivery or one untagged
    /// command, and silence every node that loses a release with it.
    fn evict_pending_delivery(&mut self, start: usize, end: usize) {
        self.report_live_rejection(self.pending[start].map_or(0, |entry| entry.delivery_id));
        let mut keep = start;
        let mut failing = None;
        for index in start..end {
            if let Some(entry) = self.pending[index]
                && let Some(node) = lost_release_node(entry.event.command)
            {
                self.pending[keep] = Some(PendingCommand {
                    delivery_id: 0,
                    lost_release: true,
                    ..entry
                });
                keep += 1;
                failing.get_or_insert(node);
            }
        }
        for index in end..self.pending_len {
            self.pending[keep] = self.pending[index];
            keep += 1;
        }
        self.pending[keep..self.pending_len].fill(None);
        self.pending_len = keep;
        self.fail_closed_live_nodes(failing);
    }

    /// Preserve the live-input safety rule for rejected and evicted commands,
    /// and report an acknowledged stop that could not be admitted.
    fn fail_closed_dropped_command(&mut self, command: EngineCommand) {
        if let EngineCommand::StopWithAck { ticket } = command {
            self.telemetry
                .stop_ack_rejected
                .store(ticket, Ordering::Release);
        }
        self.fail_closed_live_nodes(lost_release_node(command));
    }

    /// Accepted live voice input was lost. Drop all queued voice commands for
    /// its destination (timestamped live input, ordinary note commands and
    /// scheduled live messages) so no earlier onset can run after the lost
    /// release, then silence the destination immediately.
    ///
    /// Dropping one message drops its whole delivery, which can lose a release
    /// on a further node; that node is then silenced too. Each further pass
    /// removes at least one flagged entry, so there are at most as many passes
    /// as pending entries (in practice, as nodes played by one route).
    fn fail_closed_live_nodes(&mut self, mut failing: Option<u32>) {
        while let Some(node) = failing {
            failing = self.discard_live_node(node);
            self.apply_command(EngineCommand::AllNotesOff { node });
        }
    }

    /// One in-place pass dropping every delivery that touches `node`. Returns
    /// another node whose release was dropped with one of them, if any.
    fn discard_live_node(&mut self, node: u32) -> Option<u32> {
        let mut failing = None;
        let mut keep = 0;
        let mut start = 0;
        while start < self.pending_len {
            let mut end = start + 1;
            while end < self.pending_len && self.same_pending_delivery(start, end) {
                end += 1;
            }
            let discard = self.pending[start..end]
                .iter()
                .flatten()
                .any(|entry| live_voice_node(entry.event.command) == Some(node));
            if discard {
                self.report_live_rejection(self.pending[start].map_or(0, |e| e.delivery_id));
            }
            for index in start..end {
                let Some(mut entry) = self.pending[index] else {
                    continue;
                };
                if discard {
                    match lost_release_node(entry.event.command) {
                        Some(other) if other != node => {
                            entry.delivery_id = 0;
                            entry.lost_release = true;
                        }
                        _ => continue,
                    }
                }
                if entry.lost_release && failing.is_none() {
                    failing = lost_release_node(entry.event.command);
                }
                self.pending[keep] = Some(entry);
                keep += 1;
            }
            start = end;
        }
        self.pending[keep..self.pending_len].fill(None);
        self.pending_len = keep;
        failing
    }

    /// The delivery at the front of the live ring, looking no further than
    /// `available` messages. Untagged messages stand alone.
    fn next_live_group(&mut self, available: usize) -> Option<LiveGroup> {
        // Dropping the chunk uncommitted leaves the messages in the ring.
        let chunk = self.live_midi.read_chunk(available).ok()?;
        let (head, tail) = chunk.as_slices();
        let mut events = head.iter().chain(tail);
        let first = events.next()?;
        let mut group = LiveGroup {
            len: 1,
            delivery_id: first.delivery_id,
            time_ns: first.time_ns,
            generation: first.generation,
        };
        if group.delivery_id != 0 {
            for event in events.take_while(|event| event.delivery_id == first.delivery_id) {
                group.len += 1;
                group.time_ns = group.time_ns.max(event.time_ns);
                group.generation = group.generation.min(event.generation);
            }
        }
        Some(group)
    }

    /// Move timestamped live MIDI into the pending store at the frame its
    /// stamp maps to, one buffer (`latency` frames) later; late events play
    /// at the start of this buffer.
    ///
    /// A delivery is admitted or rejected as a whole, decided before its first
    /// message. Admitted members share one frame and generation, so they stay
    /// adjacent in the store, are dispatched together and are fenced together.
    fn drain_live_midi(&mut self, latency: u64) {
        // Groups are published with one ring update, so this snapshot (at most
        // LIVE_MIDI_CAPACITY messages) never ends inside one.
        let mut available = self.live_midi.slots();
        while available > 0 {
            let Some(group) = self.next_live_group(available) else {
                break;
            };
            available -= group.len;
            let stale = group.generation < self.live_midi_fence;
            // Decided once: failing closed below frees slots, which must not
            // let the rest of this delivery in.
            let full = !stale && self.pending_len + group.len > MAX_PENDING_COMMANDS;
            if full {
                self.telemetry
                    .pending_overflows
                    .fetch_add(group.len as u64, Ordering::Relaxed);
            }
            let at_engine_frame = self
                .live_clock
                .frame_at(group.time_ns, latency)
                .max(self.engine_frame);
            for _ in 0..group.len {
                let Ok(event) = self.live_midi.pop() else {
                    break;
                };
                self.live_consumed = self.live_consumed.saturating_add(1);
                if stale {
                    continue;
                }
                let command = EngineCommand::LiveInputMidi {
                    node: event.node,
                    channel: event.channel,
                    message: event.message,
                    generation: group.generation,
                };
                if full {
                    // A lost release must not execute ahead of an earlier
                    // pending onset; drop that node's pending live work and
                    // fail closed.
                    self.fail_closed_dropped_command(command);
                } else {
                    let admitted = self.insert_pending(
                        ScheduledCommand {
                            at_engine_frame,
                            command,
                        },
                        false,
                        group.delivery_id,
                        self.live_consumed,
                    );
                    debug_assert!(admitted, "capacity was checked for the whole group");
                }
            }
            if stale || full {
                self.report_live_rejection(group.delivery_id);
            }
        }
    }

    fn report_live_rejection(&mut self, delivery_id: u64) {
        if delivery_id == 0 {
            return;
        }
        if self.live_midi_rejections.push(delivery_id).is_err() {
            self.live_rejection_overflow.store(true, Ordering::Release);
        }
    }

    /// A later frame may still be evicted even after earlier frames played.
    /// Publish only the contiguous resolved prefix, once per active buffer.
    fn publish_settled_live_input(&self) {
        if self.live_consumed == self.live_settled.load(Ordering::Relaxed) {
            return;
        }
        let mut through = self.live_consumed;
        for entry in self.pending[..self.pending_len].iter().flatten() {
            if entry.live_position != 0 {
                through = through.min(entry.live_position - 1);
            }
        }
        self.live_settled.store(through, Ordering::Release);
    }

    fn dispatch_due(&mut self) {
        while self.pending_len > 0 {
            let Some(front) = self.pending[0] else { break };
            if front.event.at_engine_frame > self.engine_frame {
                break;
            }
            // Shift remaining Copy event handles, never reallocates.
            for i in 1..self.pending_len {
                self.pending[i - 1] = self.pending[i];
            }
            self.pending_len -= 1;
            self.pending[self.pending_len] = None;
            if matches!(
                front.event.command,
                EngineCommand::LiveInputMidi { generation, .. }
                    if generation < self.live_midi_fence
            ) {
                continue;
            }
            self.apply_command(front.event.command);
        }
    }

    fn start_playing_with_midi_clock(&mut self) {
        if !self.playing {
            self.graph
                .rebase_midi_fx_clock(self.engine_frame, self.project_frame);
            if let Some(old) = &mut self.fading {
                old.rebase_midi_fx_clock(self.engine_frame, self.project_frame);
            }
            // Play from stop starts a new integrated-loudness take.
            self.live_loudness.reset_integration();
            self.live_loudness_dry.reset_integration();
        }
        self.playing = true;
    }

    fn midi_fx_frame(&self) -> u64 {
        if self.playing {
            self.project_frame
        } else {
            self.engine_frame
        }
    }

    /// The output is about to jump. Call before the transport state changes:
    /// a cut while nothing sounds must not restart a tail.
    fn mark_transport_cut(&mut self) {
        if (self.playing || self.monitoring)
            && let Some(tail) = &mut self.transport_tail
        {
            tail.cut();
        }
    }

    fn stop_transport(&mut self) {
        self.end_session_trace();
        self.clear_count_in();
        self.telemetry.recording_start.store(0, Ordering::Release);
        self.mark_transport_cut();
        self.playing = false;
        // One applied stop also ends live audition/monitoring, so parking
        // never depends on a separate droppable SetMonitoring command.
        self.monitoring = false;
        self.graph.clear_native_effect_automation();
        self.graph.retain_plugin_automation(None);
        self.graph.release_session_mixer();
        self.graph.reset();
        if let Some(old) = &mut self.fading {
            old.release_midi_fx_notes();
        }
    }

    /// Apply one engine command now (queued, scheduled or from the sequencer).
    fn apply_command(&mut self, command: EngineCommand) {
        match command {
            EngineCommand::Play => self.start_playing_with_midi_clock(),
            EngineCommand::BeginSessionTrace { ticket } => self.begin_session_trace(ticket),
            EngineCommand::PlayAndBeginSessionTrace { ticket } => {
                self.start_playing_with_midi_clock();
                self.begin_session_trace(ticket);
            }
            EngineCommand::EndSessionTrace { ticket } => {
                if self.telemetry.session_trace_ticket.load(Ordering::Relaxed) == ticket {
                    self.end_session_trace();
                }
            }
            EngineCommand::BeginSessionRecording {
                ticket,
                start_frame,
                count_in,
            } => {
                self.begin_session_recording(ticket, start_frame, count_in, false);
            }
            EngineCommand::BeginLiveSessionRecording {
                ticket,
                start_frame,
                count_in,
            } => {
                self.begin_session_recording(ticket, start_frame, count_in, true);
            }
            EngineCommand::BeginRecording {
                start_frame,
                count_in,
            } => {
                self.clear_count_in();
                let preroll = start_frame.saturating_sub(self.project_frame);
                let count_frames = count_in.map_or(0, CountIn::frames);
                let until_start = preroll.max(count_frames);
                let end = self.engine_frame.saturating_add(until_start);
                let playback_start = end.saturating_sub(preroll);
                if let Some(spec) = count_in.filter(|_| count_frames > 0) {
                    self.count_in = Some(ActiveCountIn {
                        spec,
                        end,
                        playback_start,
                        click_started: false,
                    });
                    self.telemetry
                        .count_in_remaining
                        .store(count_frames, Ordering::Release);
                }
                if playback_start == self.engine_frame {
                    self.start_playing_with_midi_clock();
                } else {
                    self.playing = false;
                }
                // The virtual part before frame zero still auditions live inputs.
                self.monitoring |= !self.playing;
                self.telemetry
                    .recording_start
                    .store(end.saturating_add(1), Ordering::Release);
            }
            EngineCommand::CancelSessionRecording { ticket } => {
                if ticket >= self.session_recording_ticket {
                    self.session_recording_ticket = ticket;
                    self.clear_count_in();
                    self.telemetry.recording_start.store(0, Ordering::Release);
                }
            }
            EngineCommand::SetMonitoring(enabled) => self.monitoring = enabled,
            EngineCommand::SetMasterMonitor {
                before,
                gain_db,
                mono,
            } => {
                self.master_monitor.set_target(before, gain_db, mono);
                if !self.playing && !self.monitoring {
                    self.master_monitor.settle();
                }
            }
            EngineCommand::ResetClipMeters => {
                self.telemetry.master_clip.store(false, Ordering::Relaxed);
                self.graph.reset_clip_meters();
            }
            EngineCommand::Stop => self.stop_transport(),
            EngineCommand::StopWithAck { ticket } => {
                self.stop_transport();
                self.telemetry
                    .stop_ack_frame
                    .store(self.project_frame, Ordering::Relaxed);
                self.telemetry.stop_ack.store(ticket, Ordering::Release);
            }
            EngineCommand::Seek { project_frame } => {
                self.invalidate_session_trace();
                self.mark_transport_cut();
                self.project_frame = project_frame;
                self.timeline_frame = project_frame;
                self.graph.reset();
                self.graph.warp_seek_to(project_frame);
                self.chase_pending = true;
            }
            EngineCommand::SetGain { node, gain } => {
                self.cancel_ramp(node, RampParam::Gain);
                self.graph.set_gain(node, gain);
            }
            EngineCommand::RampGain {
                node,
                target_gain,
                duration_frames,
            } => {
                self.begin_ramp(node, RampParam::Gain, target_gain, duration_frames);
            }
            EngineCommand::SetPan { node, pan } => {
                self.cancel_ramp(node, RampParam::Pan);
                self.graph.set_pan(node, pan);
            }
            EngineCommand::SetSessionFaderAudible { node, audible } => {
                self.graph.set_session_fader_audible(node, audible);
            }
            EngineCommand::SetSessionSendAudible { from, to, audible } => {
                self.graph.set_session_send_audible(from, to, audible);
            }
            EngineCommand::RampPan {
                node,
                target_pan,
                duration_frames,
            } => {
                self.begin_ramp(node, RampParam::Pan, target_pan, duration_frames);
            }
            EngineCommand::SetPluginParam {
                node,
                insert,
                param,
                value,
            } => self.graph.plugin_param(node, insert, param, value, 0),
            EngineCommand::ReleasePluginParam {
                node,
                insert,
                param,
            } => {
                self.graph.release_plugin_parameter(node, insert, param);
            }
            EngineCommand::RampPluginParam {
                node,
                insert,
                param,
                target,
                duration_frames,
            } => self
                .graph
                .plugin_param(node, insert, param, target, duration_frames),
            EngineCommand::SetArrangementLoop {
                start,
                end,
                enabled,
            } => {
                self.loop_range = (enabled && end > start).then_some((start, end));
                self.graph
                    .set_loop_seam(self.loop_range, self.loop_seam_frames);
                self.prepare_loop_warp_hint();
            }
            EngineCommand::SetLoopCrossfade { frames } => {
                self.loop_seam_frames = u64::from(frames);
                self.graph
                    .set_loop_seam(self.loop_range, self.loop_seam_frames);
            }
            EngineCommand::SetRouteGain { from, to, gain } => {
                self.graph.set_route_gain(from, to, gain);
            }
            EngineCommand::AutomateRouteGain {
                from,
                to,
                gain,
                frames,
            } => {
                self.graph.automate_route_gain(from, to, gain, frames);
            }
            EngineCommand::SetDrumPadOutputGain { from, pad, gain } => {
                self.graph.set_drum_pad_output_gain(from, pad, gain);
            }
            EngineCommand::GateRoute { from, to, audible } => {
                self.graph.gate_route(from, to, audible);
            }
            EngineCommand::AutomateNativeEffect {
                node,
                device,
                param,
                value,
                frames,
            } => {
                self.graph
                    .automate_native_effect(node, device, param, value, frames);
            }
            EngineCommand::ReleaseNativeEffect {
                node,
                device,
                param,
            } => {
                self.graph
                    .release_session_native_parameter(node, device, param);
            }
            EngineCommand::SetRackControl {
                node,
                device,
                param,
                value,
            } => {
                self.graph
                    .set_manual_rack_control(node, device, param, value);
            }
            EngineCommand::NoteOn {
                node,
                note,
                velocity,
            } => {
                let frame = self.midi_fx_frame();
                self.graph.note_on_at(frame, node, note, velocity);
            }
            EngineCommand::MidiFxNoteOn {
                node,
                note,
                velocity,
                scale,
            } => {
                let frame = self.midi_fx_frame();
                self.graph
                    .note_on_with_scale_at(frame, node, 0, note, velocity, scale);
            }
            EngineCommand::MidiFxMemberNoteOn {
                node,
                channel,
                note,
                velocity,
                scale,
            } => {
                let frame = self.midi_fx_frame();
                self.graph
                    .note_on_with_scale_at(frame, node, channel, note, velocity, scale);
            }
            EngineCommand::NoteOff { node, note } => {
                let frame = self.midi_fx_frame();
                self.graph.note_off_at(frame, node, note);
            }
            EngineCommand::LiveMidi {
                node,
                channel,
                message,
            } => {
                let frame = self.midi_fx_frame();
                self.graph.live_midi_at(frame, node, channel, message);
            }
            EngineCommand::LiveInputMidi {
                node,
                channel,
                message,
                generation,
            } => {
                if generation >= self.live_midi_fence {
                    let frame = self.midi_fx_frame();
                    self.graph.live_input_midi_at(frame, node, channel, message);
                }
            }
            EngineCommand::LiveMidiBarrier { generation } => {
                self.apply_live_midi_barrier(generation);
            }
            EngineCommand::ControlChange {
                node,
                channel,
                controller,
                value,
            } => self.graph.live_midi_at(
                self.project_frame,
                node,
                channel,
                LiveMidiMessage::ControlChange(controller, value),
            ),
            EngineCommand::ProgramChange {
                node,
                channel,
                program,
            } => {
                self.graph.program_change(node, channel, program);
            }
            EngineCommand::AllNotesOff { node } => {
                self.graph
                    .live_midi_at(self.project_frame, node, 0, LiveMidiMessage::Panic)
            }
            EngineCommand::SetLoopStart {
                node,
                project_frame,
            } => {
                self.graph.set_loop_start(node, project_frame);
            }
        }
    }

    fn apply_arrangement_action(&mut self, action: ArrangementAction) {
        match action {
            ArrangementAction::Command(command) => self.apply_command(command),
            ArrangementAction::Curve { node, param, span } => match param {
                AutomationParam::Gain | AutomationParam::Pan => {
                    let param = if param == AutomationParam::Gain {
                        RampParam::Gain
                    } else {
                        RampParam::Pan
                    };
                    self.cancel_ramp(node, param);
                    self.install_ramp(GainRamp {
                        node,
                        param,
                        span: Some(span),
                        target: span.target(),
                        next_gain: 0.0,
                        step: 0.0,
                        remaining: 0,
                    });
                }
                AutomationParam::Send { to } => self.graph.curve_route_gain(node, to, span),
                AutomationParam::NativeEffect { device, param } => {
                    self.graph.curve_native_parameter(node, device, param, span)
                }
                AutomationParam::Plugin { insert, param } => {
                    self.graph.curve_plugin_parameter(node, insert, param, span)
                }
            },
        }
    }

    fn begin_session_trace(&mut self, ticket: u32) {
        let start = self.project_frame.saturating_add(1);
        let invalid = !self.playing;
        let live_input = !invalid && self.graph.has_live_monitor_history();
        let opening_rejected =
            !invalid && !live_input && !self.graph.session_trace_opening_supported();
        if !opening_rejected && !live_input && !invalid {
            self.graph.set_session_trace(self.project_frame, true);
            for ramp in self
                .gain_ramps
                .iter()
                .flatten()
                .filter(|ramp| ramp.param == RampParam::Gain)
            {
                self.graph.trace_session_mixer(
                    self.project_frame,
                    EngineCommand::RampGain {
                        node: ramp.node,
                        target_gain: ramp.target,
                        duration_frames: ramp.remaining,
                    },
                );
            }
        }
        let telemetry = &self.telemetry;
        telemetry
            .session_trace_live_input
            .store(live_input, Ordering::Relaxed);
        telemetry
            .session_trace_opening_rejected
            .store(opening_rejected, Ordering::Relaxed);
        telemetry.session_trace_end.store(
            if invalid || opening_rejected || live_input {
                start
            } else {
                0
            },
            Ordering::Relaxed,
        );
        telemetry
            .session_trace_invalid
            .store(invalid, Ordering::Relaxed);
        telemetry
            .session_trace_start
            .store(start, Ordering::Relaxed);
        telemetry.session_trace_graph_swaps.store(
            telemetry.graph_swaps.load(Ordering::Relaxed),
            Ordering::Relaxed,
        );
        telemetry
            .session_trace_ticket
            .store(ticket, Ordering::Release);
    }

    fn end_session_trace(&mut self) {
        if self.telemetry.session_trace_start.load(Ordering::Acquire) != 0
            && self.telemetry.session_trace_end.load(Ordering::Relaxed) == 0
        {
            self.telemetry
                .session_trace_live_input
                .store(self.graph.has_live_monitor_history(), Ordering::Relaxed);
            self.graph.set_session_trace(self.project_frame, false);
            self.telemetry
                .session_trace_end
                .store(self.project_frame.saturating_add(1), Ordering::Release);
        }
    }

    fn invalidate_session_trace(&mut self) {
        if self.telemetry.session_trace_ticket.load(Ordering::Relaxed) != 0
            && self.telemetry.session_trace_end.load(Ordering::Relaxed) == 0
        {
            self.telemetry
                .session_trace_invalid
                .store(true, Ordering::Relaxed);
            self.end_session_trace();
        }
    }

    fn cancel_ramp(&mut self, node: u32, param: RampParam) {
        for slot in &mut self.gain_ramps {
            if slot.is_some_and(|ramp| ramp.node == node && ramp.param == param) {
                *slot = None;
            }
        }
    }

    fn set_param(&mut self, node: u32, param: RampParam, value: f32) {
        match param {
            RampParam::Gain => self.graph.set_gain(node, value),
            RampParam::Pan => self.graph.set_pan(node, value),
        }
    }

    fn begin_ramp(&mut self, node: u32, param: RampParam, target: f32, duration_frames: u32) {
        self.cancel_ramp(node, param);
        let current = match param {
            RampParam::Gain => self.graph.gain_of(node),
            RampParam::Pan => self.graph.pan_of(node),
        };
        let Some(current) = current else {
            return;
        };
        if !target.is_finite() {
            return;
        }
        let target = match param {
            RampParam::Gain => target.clamp(0.0, 4.0),
            RampParam::Pan => target.clamp(-1.0, 1.0),
        };
        if duration_frames == 0 {
            self.set_param(node, param, target);
            return;
        }
        let ramp = GainRamp {
            node,
            param,
            next_gain: current,
            step: (target - current) / duration_frames as f32,
            target,
            remaining: duration_frames,
            span: None,
        };
        self.install_ramp(ramp);
    }

    fn install_ramp(&mut self, ramp: GainRamp) {
        if let Some(slot) = self.gain_ramps.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(ramp);
        } else {
            self.telemetry
                .gain_ramp_overflows
                .fetch_add(1, Ordering::Relaxed);
            self.set_param(ramp.node, ramp.param, ramp.target);
        }
    }

    fn advance_gain_ramps(&mut self) {
        for index in 0..self.gain_ramps.len() {
            let Some(mut ramp) = self.gain_ramps[index] else {
                continue;
            };
            let (value, done) = ramp.next();
            self.set_param(ramp.node, ramp.param, value);
            self.gain_ramps[index] = (!done).then_some(ramp);
        }
    }

    /// Advance every running ramp over the next `len` frames exactly as
    /// [`Self::advance_gain_ramps`] would once per frame, writing each
    /// frame's value into the node's ramp curve for the block. A ramp that
    /// ends inside the block holds its target. Realtime-safe.
    fn fill_ramp_curves(&mut self, len: usize) {
        for index in 0..self.gain_ramps.len() {
            let Some(mut ramp) = self.gain_ramps[index] else {
                continue;
            };
            let mut done = false;
            let found =
                self.graph
                    .fill_ramp_curve(ramp.node, ramp.param == RampParam::Pan, len, || {
                        let (value, finished) = ramp.next();
                        done = finished;
                        value
                    });
            self.gain_ramps[index] = (found && !done).then_some(ramp);
        }
    }

    fn next_stereo_frame(&mut self, apply_monitor: bool) -> StereoFrame {
        self.dispatch_due();
        self.advance_gain_ramps();
        self.aux_pairs = self
            .graph
            .aux_output_pairs()
            .max(self.fading.as_ref().map_or(0, |old| old.aux_output_pairs()));
        self.aux_frame[..self.aux_pairs].fill(StereoFrame::ZERO);
        let sample = if self.playing || self.monitoring {
            let frame = self.project_frame;
            let playing = self.playing;
            let recording = playing && self.recording();
            self.graph
                .prepare_plugin_transport(frame, 1, playing, recording, self.loop_range);
            if let Some(old) = &mut self.fading {
                old.prepare_plugin_transport(frame, 1, playing, recording, self.loop_range);
            }
            let fading = self.fading.is_some();
            let wet = if playing {
                self.graph.render_frame(frame)
            } else {
                self.graph.render_midi_frame_at(frame, self.engine_frame)
            };
            let dry = self.graph.master_dry_frame();
            if playing
                && !fading
                && let Some(capture) = self.capture.as_mut()
            {
                capture.frame(&self.graph, frame, wet);
            }
            let monitored = if apply_monitor {
                self.master_monitor.step(wet, dry)
            } else {
                wet
            };
            let monitor = self.master_monitor;
            let blend = self.fade_left as f32 / LIVE_SWAP_FADE_FRAMES as f32;
            let mut previous = None;
            let result = self.graph.align_hardware_master(monitored);
            self.graph
                .auxiliary_frame(&mut self.aux_frame[..self.aux_pairs]);
            let midi_frame = self.engine_frame;
            let result = self.crossfade(result, |old, new| {
                let old_wet = if playing {
                    old.render_frame_lent(frame, true, new.source_frames())
                } else {
                    old.render_frame_lent_at(frame, midi_frame, false, new.source_frames())
                };
                let old_dry = old.master_dry_frame();
                previous = Some((old_wet, old_dry));
                if apply_monitor {
                    monitor.apply(old_wet, old_dry)
                } else {
                    old_wet
                }
            });
            self.meter_wet[0] = previous.map_or(wet, |(old, _)| fade_sample(old, wet, blend));
            self.meter_dry[0] = previous.map_or(dry, |(_, old)| fade_sample(old, dry, blend));
            if playing {
                self.advance_project_frames(1);
            }
            result
        } else {
            if self.fading.is_some() {
                self.fade_left = 1;
                let _ = self.crossfade(StereoFrame::ZERO, |_, _| StereoFrame::ZERO);
            }
            self.meter_wet[0] = StereoFrame::ZERO;
            self.meter_dry[0] = StereoFrame::ZERO;
            StereoFrame::ZERO
        };
        self.engine_frame = self.engine_frame.saturating_add(1);
        sample
    }

    fn advance_project_frames(&mut self, frames: u64) {
        self.project_frame = self.project_frame.saturating_add(frames);
        self.timeline_frame = self.timeline_frame.saturating_add(frames);
        if let Some((start, end)) = self.loop_range
            && self.project_frame == end
        {
            self.project_frame = start;
            self.wrap_pending = true;
            // Clear the old lap before any MIDI events at the wrapped frame.
            self.graph.release_midi_fx_notes();
            if let Some(old) = &mut self.fading {
                old.release_midi_fx_notes();
            }
            self.telemetry.loop_wraps.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Render blocks on `pool`'s workers as well as the audio thread. Call on
    /// the control thread before the engine moves into the audio callback.
    pub fn set_render_pool(&mut self, pool: Option<crate::parallel::RenderPool>) {
        self.pool = pool;
    }

    /// Play to a device: a stop or a seek fades the last level out over 5 ms
    /// instead of clicking. Off by default, so every other render is exact.
    /// Call on the control thread before the engine moves into the callback.
    pub fn soften_transport_cuts(&mut self) {
        self.transport_tail = Some(Box::new(crate::transport_tail::TransportTail::new(
            self.graph.sample_rate(),
        )));
    }

    pub(crate) fn telemetry(&self) -> &Arc<EngineTelemetry> {
        &self.telemetry
    }

    /// Worker threads rendering alongside the audio thread (0 = single-core).
    pub fn render_workers(&self) -> usize {
        self.pool.as_ref().map_or(0, |pool| pool.workers())
    }

    /// Render one block of the current graph into `self.block[..len]`. With
    /// `more`, workers stay awake for the next block.
    fn render_graph_block(&mut self, len: usize, with_audio: bool, more: bool) {
        let start = self.project_frame;
        self.graph.prepare_plugin_transport(
            start,
            len,
            with_audio && self.playing,
            with_audio && self.recording(),
            self.loop_range,
        );
        let midi_start = if with_audio { start } else { self.engine_frame };
        // Node taps need the serial span observer. Use the same fast serial
        // path while every live worker is waiting for priority.
        let pool = self
            .pool
            .as_mut()
            .filter(|pool| pool.has_workers() && !self.graph.has_node_tap());
        let Some(pool) = pool else {
            let out = &mut self.block[..len];
            if with_audio {
                self.graph.render_block(start, out);
            } else {
                self.graph.render_midi_block_at(start, midi_start, out);
            }
            return;
        };
        let (job, levels) = self
            .graph
            .block_job_at(start, midi_start, len, with_audio, 0);
        // SAFETY: both come from this graph, which nothing touches meanwhile.
        unsafe { Self::run_graph_job(levels, Some(pool), &job, more) };
        self.graph.master_block(&mut self.block[..len]);
    }

    /// Run every node of `job`, level by level. With `more`, workers stay awake
    /// for the job that follows.
    ///
    /// # Safety
    /// `job` and `levels` must come from the same graph, and nothing else may
    /// touch that graph until this returns. If the job reads loans, the graph
    /// that lends them must have finished its own job and stay untouched too.
    unsafe fn run_graph_job(
        levels: &[Vec<usize>],
        mut pool: Option<&mut crate::parallel::RenderPool>,
        job: &crate::graph::BlockJob,
        more: bool,
    ) {
        for (at, level) in levels.iter().enumerate() {
            if level.len() >= crate::parallel::MIN_PARALLEL_NODES
                && let Some(pool) = pool.as_deref_mut()
            {
                let later = if more {
                    usize::MAX
                } else {
                    levels[at + 1..].iter().map(Vec::len).max().unwrap_or(0)
                };
                // SAFETY: `job` is this graph's; level nodes are distinct and
                // only read earlier levels, all finished; the graph is not
                // touched otherwise until `run_level` returns.
                unsafe { pool.run_level(job, level, later) };
            } else {
                for &index in level {
                    // SAFETY: as above, on this thread alone.
                    unsafe { job.run_node(index) };
                }
            }
        }
    }

    fn render_fading_block(&mut self, len: usize, apply_monitor: bool, more: bool) {
        let start = self.project_frame;
        let old = self.fading.as_mut().expect("a fading graph");
        let mut pool = self.pool.as_mut().filter(|pool| pool.has_workers());
        let (next_job, next_levels) = self.graph.fade_block_job(start, len, None);
        // SAFETY: both come from the new graph, which nothing touches meanwhile.
        unsafe { Self::run_graph_job(next_levels, pool.as_deref_mut(), &next_job, true) };
        self.graph.master_block(&mut self.block[..len]);

        let (old_job, old_levels) = old.fade_block_job(start, len, Some(&self.graph));
        // SAFETY: both come from the old graph. The new one, which lends to
        // it, finished above and is only read until this returns.
        unsafe { Self::run_graph_job(old_levels, pool, &old_job, more) };
        let mut old_wet = [StereoFrame::ZERO; crate::graph::MAX_BLOCK];
        old.master_block(&mut old_wet[..len]);
        self.aux_pairs = self.graph.aux_output_pairs().max(old.aux_output_pairs());
        let mut previous_aux = [StereoFrame::ZERO; crate::graph::MAX_OUTPUT_PAIRS];
        let previous_aux = &mut previous_aux[..self.aux_pairs];
        // Keep monitor glides, physical output delays and pair sums in frame order.
        for (at, &wet) in old_wet[..len].iter().enumerate() {
            let current_dry = self.graph.master_dry_block(len)[at];
            let previous_dry = old.master_dry_block(len)[at];
            let remaining = (self.fade_left - at as u32) as f32 / LIVE_SWAP_FADE_FRAMES as f32;
            let mut next_out = self.block[at];
            let mut old_out = wet;
            self.meter_wet[at] = fade_sample(old_out, next_out, remaining);
            self.meter_dry[at] = fade_sample(previous_dry, current_dry, remaining);
            if apply_monitor {
                next_out = self.master_monitor.step(next_out, current_dry);
                old_out = self.master_monitor.apply(old_out, previous_dry);
            }
            let aux = &mut self.fade_aux[at][..self.aux_pairs];
            aux.fill(StereoFrame::ZERO);
            previous_aux.fill(StereoFrame::ZERO);
            let next_out = self.graph.align_fade_frame(at, next_out, aux);
            let old_out = old.align_fade_frame(at, old_out, previous_aux);
            self.block[at] = fade_sample(old_out, next_out, remaining);
            for (next, &previous) in aux.iter_mut().zip(previous_aux.iter()) {
                *next = fade_sample(previous, *next, remaining);
            }
        }
        self.fade_left -= len as u32;
        self.finish_crossfade();
    }

    /// Frames that can render as one block from here: up to `limit`, cut at
    /// the next queued command, loop end, or end of the fade. Keep worker
    /// transport and a stopped graph's MIDI-only fade on the frame path.
    fn block_len(&self, limit: usize) -> usize {
        let mut len = limit.min(crate::graph::MAX_BLOCK) as u64;
        if let Some(old) = &self.fading {
            if !self.playing || self.graph.has_live_latency() || old.has_live_latency() {
                return 1;
            }
            len = len.min(u64::from(self.fade_left));
        }
        if self.pending_len > 0
            && let Some(next) = self.pending[0]
        {
            len = len.min(next.event.at_engine_frame.saturating_sub(self.engine_frame));
        }
        if let Some(count) = &self.count_in {
            len = len.min(count.end.saturating_sub(self.engine_frame));
            let click_start = count.end.saturating_sub(count.spec.frames());
            if self.engine_frame < click_start {
                len = len.min(click_start - self.engine_frame);
            }
            if self.engine_frame < count.playback_start {
                len = len.min(count.playback_start - self.engine_frame);
            }
        }
        if self.playing
            && let Some((_, end)) = self.loop_range
            && self.project_frame < end
        {
            len = len.min(end - self.project_frame);
        }
        if self.playing
            && let Some(next) = self.graph.sequencer_next_frame()
        {
            len = len.min(next.saturating_sub(self.project_frame));
        }
        if self.playing {
            if let Some(scene) = self.pending_scene_clock.as_ref()
                && scene.update.launch.is_some()
            {
                len = len.min(scene.update.frame.saturating_sub(self.project_frame));
            }
            len = len.min(
                self.graph
                    .session_curve_boundary()
                    .saturating_sub(self.project_frame),
            );
        }
        self.graph.limit_latency_span(len.max(1) as usize)
    }

    /// Dispatch the graph's arrangement events due at the current project
    /// frame, chasing first when needed. Realtime-safe (no allocation).
    fn run_sequencer(&mut self) {
        if !self.playing {
            return;
        }
        let Some(mut sequencer) = self.graph.take_sequencer() else {
            self.chase_pending = false;
            self.wrap_pending = false;
            return;
        };
        if self.wrap_pending {
            sequencer.release_all(|command| self.apply_command(command));
            self.wrap_pending = false;
            self.chase_pending = true;
            self.handover_pending = false;
        }
        if self.chase_pending {
            self.chase_pending = false;
            let previous = if std::mem::take(&mut self.handover_pending) {
                self.fading.as_mut().and_then(|old| old.take_sequencer())
            } else {
                None
            };
            if let Some(mut previous) = previous {
                // Voices that moved into this graph keep sounding: strike
                // only what they do not already hold.
                sequencer.hand_over(self.project_frame, &mut previous, |command, shared| {
                    let held = match command.engine_command() {
                        Some(
                            EngineCommand::NoteOn { node, .. }
                            | EngineCommand::MidiFxNoteOn { node, .. }
                            | EngineCommand::MidiFxMemberNoteOn { node, .. }
                            | EngineCommand::LiveMidi {
                                node,
                                message: LiveMidiMessage::NoteOn(..),
                                ..
                            },
                        ) => shared && self.graph.source_inherited(node),
                        _ => false,
                    };
                    if !held {
                        self.apply_arrangement_action(command);
                    }
                });
                if let Some(old) = self.fading.as_mut() {
                    old.put_sequencer(previous);
                }
            } else {
                sequencer.chase(self.project_frame, |action| {
                    self.apply_arrangement_action(action)
                });
            }
        }
        sequencer.dispatch_until(self.project_frame, |action| {
            self.apply_arrangement_action(action)
        });
        self.graph.put_sequencer(sequencer);
    }

    /// Render up to `limit` frames into `self.block` and return how many.
    /// Commands due now are applied first; the block ends before the next.
    fn clear_count_in(&mut self) {
        if let Some(count) = self.count_in.take() {
            if count.click_started {
                self.graph.set_gain(
                    count.spec.metronome_node,
                    if count.spec.playback_click {
                        count.spec.gain
                    } else {
                        0.0
                    },
                );
            }
            self.telemetry
                .count_in_remaining
                .store(0, Ordering::Release);
        }
    }

    fn mix_count_in(&mut self, len: usize) {
        // The count-in is a monitoring aid outside the exported master mix.
        // Output peak telemetry sees it, but mix analysis must not feed it
        // into the wet/dry level-match measurement.
        if let Some(count) = &self.count_in {
            let remaining = count.end.saturating_sub(self.engine_frame);
            let frames = count.spec.frames();
            if remaining >= frames {
                self.telemetry
                    .count_in_remaining
                    .store(frames, Ordering::Release);
                return;
            }
            let position = frames.saturating_sub(remaining).saturating_sub(len as u64);
            for (offset, frame) in self.block[..len].iter_mut().enumerate() {
                let click = crate::graph::metronome_click(
                    position + offset as u64,
                    self.live_clock.sample_rate,
                    f64::from(count.spec.frames_per_beat),
                    count.spec.beats_per_bar,
                )
                .left
                    * count.spec.gain;
                frame.left += click;
                frame.right += click;
            }
            self.telemetry
                .count_in_remaining
                .store(remaining, Ordering::Release);
        }
    }

    /// Returns the rendered span and whether its direct pairs are in `fade_aux`.
    fn next_block(&mut self, limit: usize, apply_monitor: bool) -> (usize, bool) {
        self.dispatch_due();
        self.dispatch_session_scene();
        if let Some((playback_start, end)) = self
            .count_in
            .as_ref()
            .map(|count| (count.playback_start, count.end))
        {
            if self.engine_frame >= playback_start {
                self.start_playing_with_midi_clock();
            }
            if self.engine_frame >= end {
                self.clear_count_in();
            }
        }
        if let Some(count) = &mut self.count_in
            && !count.click_started
            && self.engine_frame >= count.end.saturating_sub(count.spec.frames())
        {
            count.click_started = true;
            let metronome = count.spec.metronome_node;
            self.cancel_ramp(metronome, RampParam::Gain);
            self.graph.set_gain(metronome, 0.0);
        }
        self.run_sequencer();
        if self.playing
            && let Some(actions) = self.graph.take_session_curve_actions(self.project_frame)
        {
            for &action in &actions {
                use crate::session::SessionEnvelopeAction;
                match action {
                    SessionEnvelopeAction::Fader { node, pan, value } => {
                        self.graph.set_session_fader(node, pan, value)
                    }
                    SessionEnvelopeAction::Send { from, to, value } => {
                        self.graph.set_session_send(from, to, value)
                    }
                    SessionEnvelopeAction::Arrangement(action) => {
                        if let ArrangementAction::Command(EngineCommand::SetPluginParam {
                            node,
                            insert,
                            ..
                        })
                        | ArrangementAction::Curve {
                            node,
                            param: AutomationParam::Plugin { insert, .. },
                            ..
                        } = action
                        {
                            self.graph.mark_session_plugin_automation(node, insert);
                        }
                        self.apply_arrangement_action(action);
                    }
                }
            }
            self.graph.put_session_curve_actions(actions);
        }
        let len = self.block_len(limit);
        if len == 1 {
            self.block[0] = self.next_stereo_frame(apply_monitor);
            self.mix_count_in(len);
            return (1, false);
        }
        self.fill_ramp_curves(len);
        // An export keeps its workers awake for the next block. In playback that
        // costs clearly more processor time and is hardly faster.
        let more = len < limit && !apply_monitor;
        let fading = self.fading.is_some();
        if fading {
            self.render_fading_block(len, apply_monitor, more);
            self.advance_project_frames(len as u64);
        } else if self.playing {
            self.render_graph_block(len, true, more);
            if let Some(capture) = self.capture.as_mut() {
                capture.block(&self.graph, self.project_frame, &self.block[..len]);
            }
            self.advance_project_frames(len as u64);
        } else if self.monitoring {
            self.render_graph_block(len, false, more);
        } else {
            self.block[..len].fill(StereoFrame::ZERO);
        }
        if !fading {
            self.meter_wet[..len].copy_from_slice(&self.block[..len]);
            let rendering = self.playing || self.monitoring;
            if rendering {
                self.meter_dry[..len].copy_from_slice(self.graph.master_dry_block(len));
                if apply_monitor {
                    for i in 0..len {
                        let dry = self.meter_dry[i];
                        let wet = self.block[i];
                        self.block[i] = self.master_monitor.step(wet, dry);
                    }
                }
                self.graph.align_hardware_block(&mut self.block[..len]);
            } else {
                self.meter_dry[..len].fill(StereoFrame::ZERO);
            }
        }
        self.graph.clear_ramp_curves();
        self.engine_frame = self.engine_frame.saturating_add(len as u64);
        self.mix_count_in(len);
        (len, fading)
    }

    fn begin_session_recording(
        &mut self,
        ticket: u32,
        start_frame: u64,
        count_in: Option<CountIn>,
        continuing: bool,
    ) -> bool {
        if ticket <= self.session_recording_ticket {
            // Telemetry: record that a begin arrived with a ticket the engine
            // already passed. The UI cancels only when this equals its own
            // latest ticket (a duplicate of the accepted begin); older
            // tickets are visible here but do not cancel anything.
            self.telemetry
                .session_recording_rejected
                .fetch_max(ticket, Ordering::Release);
            return false;
        }
        self.session_recording_ticket = ticket;
        let lead = count_in.map_or(0, CountIn::frames);
        if continuing && (!self.playing || start_frame < self.project_frame.saturating_add(lead)) {
            self.telemetry
                .session_recording_rejected
                .store(ticket, Ordering::Release);
            return false;
        }
        self.apply_command(EngineCommand::BeginRecording {
            start_frame,
            count_in,
        });
        true
    }

    /// Render interleaved f32. Supports mono, stereo, and multi-channel streams;
    /// mono folds down L/R; unassigned channels are silent.
    pub fn process_interleaved(&mut self, data: &mut [f32], channels: usize) {
        self.process_interleaved_at(data, channels, live_clock_ns());
    }

    /// Record the length of a device callback before rendering it, so that
    /// plug-in bridges get enough padding. Only the audio driver calls this:
    /// offline renders wait for their workers instead.
    pub fn note_device_callback(&mut self, frames: usize) {
        if frames == 0 {
            return;
        }
        // A stream's first callback can fill the whole server buffer. Forget
        // it when the next one is shorter, or every bridge stays padded for
        // a callback that never recurs.
        if self.callbacks_noted == 1 && frames < self.largest_callback {
            self.largest_callback = 0;
            self.callback_granularity = crate::live_plugin::LIVE_BLOCK;
        }
        self.callbacks_noted = (self.callbacks_noted + 1).min(2);
        self.largest_callback = self.largest_callback.max(frames);
        let (mut a, mut b) = (frames, self.callback_granularity);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        self.callback_granularity = a;
    }

    /// [`Self::process_interleaved`] for a callback that started at
    /// `now_ns` on the [`live_clock_ns`] clock, which places live MIDI.
    pub fn process_interleaved_at(&mut self, data: &mut [f32], channels: usize, now_ns: u64) {
        #[cfg(feature = "test-gates")]
        self.rehearse(data, channels, now_ns);
        self.process_interleaved_impl(
            data,
            channels,
            now_ns,
            true,
            None,
            RenderProcessingMode::Live,
        );
    }

    /// Offline-only [`Self::process_interleaved`]: the same block path, but
    /// levels above unity pass through instead of clamping to ±1.0, because
    /// an internal render (bounce, freeze, stems) is processed again by its
    /// channel's fader afterwards. Non-finite samples still drop to silence.
    /// Playback and mixdown export never use this path; they keep the clamp
    /// so export stays identical to what the listener hears.
    pub fn process_interleaved_unclamped(&mut self, data: &mut [f32], channels: usize) {
        self.process_interleaved_impl(
            data,
            channels,
            live_clock_ns(),
            false,
            None,
            RenderProcessingMode::Offline {
                preserve_nonfinite: false,
            },
        );
    }

    /// Render a clamped offline mix without the live audition or clip meter.
    pub(crate) fn process_offline_interleaved(&mut self, data: &mut [f32], channels: usize) {
        self.process_interleaved_impl(
            data,
            channels,
            live_clock_ns(),
            true,
            None,
            RenderProcessingMode::Offline {
                preserve_nonfinite: false,
            },
        );
    }

    /// Offline analysis path that preserves non-finite graph samples for the
    /// worker's validity flags. It is never used for playback or file output.
    pub(crate) fn process_offline_interleaved_raw(&mut self, data: &mut [f32], channels: usize) {
        self.process_interleaved_impl(
            data,
            channels,
            live_clock_ns(),
            false,
            None,
            RenderProcessingMode::Offline {
                preserve_nonfinite: true,
            },
        );
    }

    pub(crate) fn process_export_interleaved(
        &mut self,
        data: &mut [f32],
        latency: &mut [u64],
        clamp: bool,
    ) {
        self.process_interleaved_impl(
            data,
            2,
            live_clock_ns(),
            clamp,
            Some(latency),
            RenderProcessingMode::Offline {
                preserve_nonfinite: false,
            },
        );
    }

    /// Export analysis path that preserves non-finite graph samples for the
    /// worker's validity flags. It never writes a user export file.
    pub(crate) fn process_export_interleaved_raw(
        &mut self,
        data: &mut [f32],
        latency: &mut [u64],
        clamp: bool,
    ) {
        self.process_interleaved_impl(
            data,
            2,
            live_clock_ns(),
            clamp,
            Some(latency),
            RenderProcessingMode::Offline {
                preserve_nonfinite: true,
            },
        );
    }

    fn process_interleaved_impl(
        &mut self,
        data: &mut [f32],
        channels: usize,
        now_ns: u64,
        clamp: bool,
        mut latency: Option<&mut [u64]>,
        mode: RenderProcessingMode,
    ) {
        let (apply_monitor, preserve_nonfinite) = match mode {
            RenderProcessingMode::Live => (true, false),
            RenderProcessingMode::Offline { preserve_nonfinite } => (false, preserve_nonfinite),
        };
        if channels == 0 {
            data.fill(0.0);
            return;
        }
        self.drain_inbox((data.len() / channels) as u64);
        // After the inbox, so a graph swapped in just now is covered too.
        if self.largest_callback != 0 {
            self.graph
                .cover_callback(self.largest_callback, self.callback_granularity);
        }
        if self
            .telemetry
            .session_trace_stop_request
            .load(Ordering::Acquire)
            != 0
        {
            let ticket = self
                .telemetry
                .session_trace_stop_request
                .swap(0, Ordering::Relaxed);
            // Apply the already queued seek, Begin or End before sealing the take.
            self.finish_held_seek();
            self.dispatch_due();
            self.apply_command(EngineCommand::Stop);
            self.apply_command(EngineCommand::SetMonitoring(false));
            self.telemetry
                .session_trace_stop_ack
                .store(ticket, Ordering::Release);
        }
        self.apply_session_mixer_update();
        self.update_track_capture();
        for _ in 0..16 {
            let ready = (self.sessions.peek()).is_ok_and(|next| self.has_graph(next.0));
            #[cfg(test)]
            graph_order_tests::after_peek();
            if !ready {
                break;
            }
            let Ok((_, launch)) = self.sessions.pop() else {
                break;
            };
            self.finish_held_seek();
            self.graph.queue_session(&launch, self.project_frame);
        }
        let frames = data.len() / channels;
        self.live_clock.update(now_ns, self.engine_frame, frames);
        self.telemetry.publish_live_clock(&LiveClockSnapshot {
            clock: self.live_clock,
            latency: frames as u64,
            project_frame: self.project_frame,
            playing: self.playing,
        });
        self.drain_live_midi(frames as u64);
        let mut peak_left = 0.0_f32;
        let mut peak_right = 0.0_f32;
        // Unclamped offline renders retain headroom but discard non-finite samples.
        let shaped = |sample: f32| {
            if clamp {
                sanitize(sample)
            } else if sample.is_finite() || preserve_nonfinite {
                sample
            } else {
                0.0
            }
        };
        let mut chunks = data.chunks_exact_mut(channels);
        let total = chunks.len();
        let mut done = 0;
        let mut corr_lr = 0.0_f64;
        let mut corr_l2 = 0.0_f64;
        let mut corr_r2 = 0.0_f64;
        let mut monitored = [StereoFrame::ZERO; crate::graph::MAX_BLOCK];
        while done < total {
            let (len, fading) = self.next_block(total - done, apply_monitor);
            if let Some(latency) = &mut latency {
                self.graph
                    .copy_master_latency(&mut latency[done..done + len]);
            }
            done += len;
            let master = self.graph.master_output_pair() * 2;
            let rendering = self.playing || self.monitoring;
            // The mix meters use pre-clamp signals, like the offline analyzer.
            let wet = &self.meter_wet[..len];
            self.live_loudness.push_block(wet);
            self.live_loudness_dry.push_block(&self.meter_dry[..len]);
            self.live_true_peak.push_block(wet);
            for (offset, (sample, frame)) in self.block[..len].iter().zip(&mut chunks).enumerate() {
                let wet = wet[offset];
                let corr_left = if wet.left.is_finite() { wet.left } else { 0.0 };
                let corr_right = if wet.right.is_finite() {
                    wet.right
                } else {
                    0.0
                };
                corr_lr += f64::from(corr_left) * f64::from(corr_right);
                corr_l2 += f64::from(corr_left) * f64::from(corr_left);
                corr_r2 += f64::from(corr_right) * f64::from(corr_right);
                let (left, right) = if channels == 1 && master == 0 {
                    frame[0] = shaped((sample.left + sample.right) * 0.5);
                    (frame[0], frame[0])
                } else if master == 0
                    && self.graph.aux_output_nodes().is_empty()
                    && (self.aux_pairs == 0 || (len != 1 && !fading))
                    && channels >= 2
                {
                    frame[0] = shaped(sample.left);
                    frame[1] = shaped(sample.right);
                    frame[2..].fill(0.0);
                    (frame[0], frame[1])
                } else {
                    frame.fill(0.0);
                    if let Some([left, right]) = frame.get_mut(master..master + 2) {
                        *left = sample.left;
                        *right = sample.right;
                    }
                    if len == 1 {
                        for (pair, &aux) in self.aux_frame[..self.aux_pairs].iter().enumerate() {
                            put_stereo_pair(frame, pair * 2, aux);
                        }
                    } else if fading {
                        for (pair, &aux) in
                            self.fade_aux[offset][..self.aux_pairs].iter().enumerate()
                        {
                            put_stereo_pair(frame, pair * 2, aux);
                        }
                    } else if rendering {
                        for &(pair, node) in self.graph.aux_output_nodes() {
                            put_stereo_pair(
                                frame,
                                pair * 2,
                                self.graph.capture_block(node, len)[offset],
                            );
                        }
                    }
                    for channel in frame.iter_mut() {
                        *channel = shaped(*channel);
                    }
                    if let Some([left, right]) = frame.get(master..master + 2) {
                        (*left, *right)
                    } else {
                        (0.0, 0.0)
                    }
                };
                if apply_monitor {
                    monitored[offset] = StereoFrame { left, right };
                }
                peak_left = peak_left.max(left.abs());
                peak_right = peak_right.max(right.abs());
                // After the meters, which report the program itself.
                if let Some(tail) = &mut self.transport_tail {
                    tail.apply(frame);
                }
                if self.scope_phase == 0 {
                    self.telemetry.scope.push((left + right) * 0.5);
                    self.scope_phase = ScopeRing::DECIMATION;
                }
                self.scope_phase -= 1;
            }
            // The live clip latch sees shaped device samples, before the
            // transport tail. It stays separate from the wet-mix meter.
            if apply_monitor {
                self.output_true_peak.push_block(&monitored[..len]);
            }
        }
        chunks.into_remainder().fill(0.0);
        if let Some(pool) = &self.pool {
            pool.rest();
        }
        self.publish_settled_live_input();
        let correlation = if corr_l2 > 0.0 && corr_r2 > 0.0 {
            let value = (corr_lr / (corr_l2 * corr_r2).sqrt()).clamp(-1.0, 1.0) as f32;
            if value == 0.0 { -0.0 } else { value }
        } else {
            0.0
        };
        self.telemetry
            .master_correlation_bits
            .store(correlation.to_bits(), Ordering::Relaxed);
        let peak = peak_left.max(peak_right);
        self.telemetry
            .output_peak_bits
            .fetch_max(peak.to_bits(), Ordering::Relaxed);
        self.telemetry
            .current_peak_bits
            .store(peak.to_bits(), Ordering::Relaxed);
        self.telemetry
            .current_peak_left_bits
            .store(peak_left.to_bits(), Ordering::Relaxed);
        self.telemetry
            .current_peak_right_bits
            .store(peak_right.to_bits(), Ordering::Relaxed);
        self.telemetry
            .output_peak_left_bits
            .fetch_max(peak_left.to_bits(), Ordering::Relaxed);
        self.telemetry
            .output_peak_right_bits
            .fetch_max(peak_right.to_bits(), Ordering::Relaxed);
        let loudness = self.live_loudness.snapshot();
        let lufs_bits =
            |value: Option<f32>| value.map_or_else(|| f32::NEG_INFINITY.to_bits(), f32::to_bits);
        self.telemetry
            .master_momentary_bits
            .store(lufs_bits(loudness.momentary), Ordering::Relaxed);
        self.telemetry
            .master_short_term_bits
            .store(lufs_bits(loudness.short_term), Ordering::Relaxed);
        self.telemetry
            .master_integrated_bits
            .store(lufs_bits(loudness.integrated), Ordering::Relaxed);
        let dry_loudness = self.live_loudness_dry.snapshot();
        self.telemetry
            .master_dry_momentary_bits
            .store(lufs_bits(dry_loudness.momentary), Ordering::Relaxed);
        self.telemetry
            .master_dry_short_term_bits
            .store(lufs_bits(dry_loudness.short_term), Ordering::Relaxed);
        self.telemetry
            .master_dry_integrated_bits
            .store(lufs_bits(dry_loudness.integrated), Ordering::Relaxed);
        let true_peak = self.live_true_peak.take_block_peak();
        self.telemetry
            .master_true_peak_bits
            .store(true_peak.to_bits(), Ordering::Relaxed);
        let output_true_peak = if apply_monitor {
            self.output_true_peak.take_block_peak()
        } else {
            0.0
        };
        if peak >= 1.0 || true_peak >= 1.0 || output_true_peak >= 1.0 {
            self.telemetry.master_clip.store(true, Ordering::Relaxed);
        }
        self.graph.publish_node_peaks(
            &self.telemetry.node_peaks,
            &self.telemetry.node_rms,
            &self.telemetry.node_gain_reduction,
            &self.telemetry.node_key_level,
        );
        self.graph.publish_node_clips(&self.telemetry.node_clips);
        self.telemetry
            .stream_underruns
            .store(self.graph.media_underruns(), Ordering::Relaxed);
        self.telemetry
            .rendered_frames
            .store(self.engine_frame, Ordering::Relaxed);
        self.telemetry
            .project_frame
            .store(self.project_frame, Ordering::Relaxed);
        self.telemetry
            .timeline_frame
            .store(self.timeline_frame, Ordering::Relaxed);
        self.telemetry
            .arrangement_seek_revision
            .store(self.arrangement_seek_revision, Ordering::Release);
        if self.telemetry.session_trace_ticket.load(Ordering::Relaxed) != 0
            && self.telemetry.session_trace_end.load(Ordering::Relaxed) == 0
            && self.graph.has_live_monitor_history()
        {
            self.end_session_trace();
        }
        // Release: a reader that sees this count also sees the frame
        // positions stored above for the same callback.
        self.telemetry.callbacks.fetch_add(1, Ordering::Release);
    }
}

#[inline]
pub(crate) fn sanitize(x: f32) -> f32 {
    if x.is_finite() {
        x.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{GraphBuilder, NodeSpec, Source};

    fn fixture() -> (Controller, RenderEngine) {
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::audio(
                1,
                Source::Samples {
                    frames: vec![
                        StereoFrame {
                            left: 0.5,
                            right: 0.25
                        };
                        16
                    ]
                    .into(),
                    start_frame: 0,
                },
            ))
            .add_node(NodeSpec::master(10))
            .route(1, 10, 1.0);
        create_engine(builder.build().unwrap())
    }

    #[test]
    fn native_scope_publishes_requested_node_raw_source_with_revision() {
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::Play).unwrap();
        ui.telemetry().request_native_scope(1, 7, 0);
        let mut output = [0.0_f32; 16];
        engine.process_interleaved(&mut output, 2);
        let mut scope = [0.0_f32; 16];
        let publication = ui
            .telemetry()
            .read_native_scope(&mut scope)
            .expect("native scope");
        assert_eq!(publication.node_id, 1);
        assert_eq!(publication.revision, 7);
        assert_eq!(publication.graph_generation, 0);
        assert_eq!(publication.len, 8);
        assert!(
            scope[..8]
                .iter()
                .all(|sample| (*sample - 0.375).abs() < 1e-6)
        );
    }

    #[test]
    fn arrangement_loop_wraps_on_the_exact_frame_and_events_follow_the_unwrapped_clock() {
        // Each source frame carries its own index, so output shows the project frame.
        let frames: Vec<StereoFrame> = (0..32)
            .map(|i| StereoFrame {
                left: i as f32 / 64.0,
                right: 0.0,
            })
            .collect();
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::audio(
                1,
                Source::Samples {
                    frames: frames.into(),
                    start_frame: 0,
                },
            ))
            .add_node(NodeSpec::master(10))
            .route(1, 10, 1.0);
        let (mut ui, mut engine) = create_engine(builder.build().unwrap());
        ui.immediate(EngineCommand::SetArrangementLoop {
            start: 4,
            end: 8,
            enabled: true,
        })
        .unwrap();
        ui.seek_arrangement(0, 1).unwrap();
        ui.immediate(EngineCommand::Play).unwrap();
        // Unwrapped frame 13 is project frame 5 in the third pass (lap 2).
        ui.schedule_arrangement(13, EngineCommand::SetGain { node: 1, gain: 0.0 })
            .unwrap();
        let mut out = [0.0; 32];
        engine.process_interleaved(&mut out, 2);
        let played: Vec<u32> = out
            .chunks(2)
            .map(|frame| (frame[0] * 64.0).round() as u32)
            .collect();
        assert_eq!(&played[..13], &[0, 1, 2, 3, 4, 5, 6, 7, 4, 5, 6, 7, 4]);
        assert!(
            played[13..].iter().all(|&v| v == 0),
            "gain change at unwrapped 13"
        );
        assert_eq!(engine.project_frame(), 4);
        assert_eq!(ui.telemetry().timeline_frame.load(Ordering::Relaxed), 16);
        assert_eq!(ui.telemetry().loop_wraps.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn arrangement_loop_is_ignored_past_its_end_and_when_disabled() {
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::SetArrangementLoop {
            start: 0,
            end: 4,
            enabled: true,
        })
        .unwrap();
        ui.seek_arrangement(6, 1).unwrap();
        ui.immediate(EngineCommand::Play).unwrap();
        let mut out = [0.0; 16];
        engine.process_interleaved(&mut out, 2);
        assert_eq!(engine.project_frame(), 14);
        ui.immediate(EngineCommand::SetArrangementLoop {
            start: 0,
            end: 20,
            enabled: false,
        })
        .unwrap();
        for _ in 0..3 {
            engine.process_interleaved(&mut out, 2);
        }
        assert_eq!(engine.project_frame(), 38);
        assert_eq!(ui.telemetry().loop_wraps.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn external_clock_rebases_a_running_loop_at_its_boundary() {
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::SetArrangementLoop {
            start: 4,
            end: 16,
            enabled: true,
        })
        .unwrap();
        ui.seek_arrangement(0, 1).unwrap();
        ui.immediate(EngineCommand::Play).unwrap();
        let mut out = [0.0; 16];
        engine.process_interleaved(&mut out, 2);
        assert_eq!(engine.project_frame(), 8);
        // The followed map is twice as slow from here, so the same musical
        // loop ends at frame 12 instead of 16.
        let update = crate::session::SessionSceneClockUpdate::new(
            1,
            8,
            0,
            crate::session::SessionLaunch::new(0),
            &daw_core::TempoMap::default(),
            48_000,
            daw_core::TimeSignature::default(),
            &[],
        )
        .unwrap()
        .external(None)
        .with_loop_range(Some((4, 12)));
        ui.schedule_session_scene(update).unwrap();
        let mut out = [0.0; 32];
        engine.process_interleaved(&mut out, 2);
        assert_eq!(engine.loop_range, Some((4, 12)));
        assert_eq!(
            ui.telemetry()
                .external_clock_applied
                .load(Ordering::Acquire),
            1
        );
        // Sixteen frames from 8: 8→12 wraps, then 4→12 wraps again, ending 8.
        assert_eq!(ui.telemetry().loop_wraps.load(Ordering::Relaxed), 2);
        assert_eq!(engine.project_frame(), 8);
    }

    #[test]
    fn pan_ramps_linearly_and_set_pan_cancels_the_ramp() {
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::RampPan {
            node: 1,
            target_pan: 1.0,
            duration_frames: 4,
        })
        .unwrap();
        let mut out = [0.0; 4];
        engine.process_interleaved(&mut out, 2);
        assert!((engine.graph().pan_of(1).unwrap() - 0.5).abs() < 1e-6);
        engine.process_interleaved(&mut out, 2);
        assert_eq!(engine.graph().pan_of(1), Some(1.0));
        ui.immediate(EngineCommand::RampPan {
            node: 1,
            target_pan: -1.0,
            duration_frames: 100,
        })
        .unwrap();
        engine.process_interleaved(&mut out, 2);
        ui.immediate(EngineCommand::SetPan { node: 1, pan: 0.25 })
            .unwrap();
        for _ in 0..10 {
            engine.process_interleaved(&mut out, 2);
        }
        assert_eq!(engine.graph().pan_of(1), Some(0.25));
        // An independent gain ramp on the same node is untouched by pan commands.
        assert_eq!(engine.graph().gain_of(1), Some(1.0));
    }

    #[test]
    fn repeated_arrangement_seek_rebases_events_and_cancels_stale_notes() {
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::midi(1))
            .add_node(NodeSpec::master(10))
            .route(1, 10, 1.0);
        let (mut ui, mut engine) = create_engine(builder.build().unwrap());
        ui.immediate(EngineCommand::Play).unwrap();
        let on = EngineCommand::NoteOn {
            node: 1,
            note: 60,
            velocity: 100,
        };
        let off = EngineCommand::NoteOff { node: 1, note: 60 };
        let mut out = [0.0; 256];
        for (revision, target) in [10_000, 200, 80_000, 0, 8_000].into_iter().enumerate() {
            // Future events already in pending storage AND still in the inbox
            // must disappear at the barrier, without cancelling mixer commands.
            ui.schedule_arrangement(engine.project_frame() + 256, on)
                .unwrap();
            engine.process_interleaved(&mut out, 2);
            ui.schedule_arrangement(engine.project_frame() + 200, on)
                .unwrap();
            ui.immediate(EngineCommand::SetPan { node: 1, pan: 0.0 })
                .unwrap();
            ui.seek_arrangement(target, revision as u64 + 1).unwrap();
            ui.schedule_arrangement(target, on).unwrap();
            ui.schedule_arrangement(target + 64, off).unwrap();
            engine.process_interleaved(&mut out, 2);
            assert!(engine.playing());
            assert_eq!(engine.project_frame(), target + 128);
            assert!(out[..128].iter().any(|sample| sample.abs() > 0.01));
            assert_eq!(
                ui.telemetry()
                    .arrangement_seek_revision
                    .load(Ordering::Acquire),
                revision as u64 + 1
            );
            // Let note release finish and pass both stale note-on deadlines.
            for _ in 0..100 {
                engine.process_interleaved(&mut out, 2);
            }
            assert!(
                out.iter().all(|sample| sample.abs() < 0.00001),
                "stale/stuck MIDI after seek"
            );
        }
    }

    #[test]
    fn arrangement_seek_reads_exact_audio_destination_without_stopping() {
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::Play).unwrap();
        let mut out = [0.0; 8];
        for (target, expected) in [(4, 0.5), (40, 0.0), (0, 0.5)] {
            ui.seek_arrangement(target, target + 1).unwrap();
            engine.process_interleaved(&mut out, 2);
            assert_eq!(out[0], expected);
            assert_eq!(engine.project_frame(), target + 4);
            assert!(engine.playing());
        }
    }

    /// A tone through an identity plug-in worker beside the same tone played
    /// directly, rendered in callbacks of `frames`. The worker only runs
    /// between callbacks, as it does against a real device. Returns the
    /// output and the missed blocks.
    /// With `swap_at`, the same project is rebuilt and swapped in live before
    /// that callback, as after an edit.
    fn render_bridged(
        frames: usize,
        callbacks: usize,
        device: bool,
        swap_at: Option<usize>,
        chain: usize,
    ) -> (Vec<f32>, u64) {
        use crate::live_plugin::live_plugin_pair;
        let build = || {
            let tone = || Source::Tone {
                frequency_hz: 441.0,
                phase: 0.0,
            };
            let mut bridged = NodeSpec::audio(1, tone());
            let mut workers = Vec::new();
            let mut missed = Vec::new();
            for key in 0..chain {
                let (mut effect, worker) = live_plugin_pair();
                effect.set_bridge_delay_blocks(crate::live_plugin::SHARED_LIVE_DELAY_BLOCKS);
                effect.set_runtime_key(7 + key as u64);
                bridged.latency_samples += effect.declared_latency_samples();
                missed.push(effect.missed_counter());
                bridged.effects.add_live(effect);
                workers.push(worker);
            }
            let mut builder = GraphBuilder::new(48_000);
            builder
                .add_node(bridged)
                .add_node(NodeSpec::audio(2, tone()))
                .add_node(NodeSpec::master(10))
                .route(1, 10, 0.25)
                .route(2, 10, 0.25);
            (builder.build().unwrap(), workers, missed)
        };
        let (graph, mut workers, missed) = build();
        let (mut ui, mut engine) = create_engine(graph);
        ui.immediate(EngineCommand::Play).unwrap();
        let mut output = Vec::new();
        let mut data = vec![0.0; frames * 2];
        for callback in 0..callbacks {
            if swap_at == Some(callback) {
                // The running worker is adopted, so the new pair is unused.
                let (next, _, _) = build();
                assert!(ui.replace_graph_live(next, 1).is_ok());
            }
            if device {
                engine.note_device_callback(frames);
            }
            engine.process_interleaved(&mut data, 2);
            output.extend(data.chunks_exact(2).map(|frame| frame[0]));
            for worker in &mut workers {
                while let Some(block) = worker.recv() {
                    assert!(worker.send(block));
                }
            }
        }
        let missed = missed
            .iter()
            .map(|count| count.load(std::sync::atomic::Ordering::Relaxed))
            .sum();
        (output, missed)
    }

    #[test]
    fn long_device_callbacks_do_not_miss_plugin_replies_and_stay_aligned() {
        use crate::live_plugin::LIVE_BLOCK;
        let (reference, missed) = render_bridged(128, 40 * 4096 / 128, true, None, 1);
        assert_eq!(missed, 0);
        assert!(reference.iter().any(|sample| sample.abs() > 0.01));
        // Callback sizes measured on PulseAudio and PipeWire, and common
        // ALSA and JACK periods, with the padding blocks each needs.
        for (frames, blocks) in [
            (85, 2),
            (128, 2),
            (170, 3),
            (256, 2),
            (341, 4),
            (512, 4),
            (682, 7),
            (1024, 8),
            (1365, 12),
            (2048, 16),
            // The padding limit: the longest callback that is covered.
            (4096, 32),
        ] {
            let (output, missed) = render_bridged(frames, 40, true, None, 1);
            assert_eq!(missed, 0, "{frames}-frame callbacks");
            // Both paths still land together, only later: the same output
            // as 128-frame callbacks, shifted by the extra padding.
            let shift = (blocks - 2) * LIVE_BLOCK;
            for (n, &sample) in output.iter().enumerate().skip(blocks * LIVE_BLOCK) {
                assert!(
                    (sample - reference[n - shift]).abs() < 1e-6,
                    "{frames}-frame callbacks, frame {n}: {sample} != {}",
                    reference[n - shift]
                );
            }
        }
    }

    #[test]
    fn a_chain_of_plugins_stays_aligned_with_the_dry_path_as_padding_grows() {
        use crate::live_plugin::LIVE_BLOCK;
        // Six in series grow by more than the slack a delay line has beyond
        // the latency known when the graph was built.
        let (reference, _) = render_bridged(128, 80 * 2048 / 128, true, None, 6);
        let (output, missed) = render_bridged(2048, 80, true, None, 6);
        assert_eq!(missed, 0);
        let delay = 6 * 16 * LIVE_BLOCK;
        let shift = delay - 6 * 2 * LIVE_BLOCK;
        for (n, &sample) in output.iter().enumerate().skip(delay) {
            assert!(
                (sample - reference[n - shift]).abs() < 1e-6,
                "frame {n}: {sample} != {}",
                reference[n - shift]
            );
        }
    }

    #[test]
    fn a_longer_first_callback_is_forgotten_as_stream_prefill() {
        let (_ui, mut engine) = fixture();
        engine.note_device_callback(512);
        engine.note_device_callback(264);
        assert_eq!(engine.largest_callback, 264);
        assert_eq!(engine.callback_granularity, 8);
        engine.note_device_callback(528);
        assert_eq!(engine.largest_callback, 528);
    }

    #[test]
    fn a_live_graph_swap_keeps_the_longer_padding_without_misses() {
        let (unswapped, _) = render_bridged(682, 40, true, None, 1);
        let (swapped, missed) = render_bridged(682, 40, true, Some(20), 1);
        assert_eq!(missed, 0);
        // A swap itself changes 256 frames at any callback length. The
        // bridge must be unchanged on both sides of that.
        let swap = 20 * 682;
        for (n, (a, b)) in unswapped.iter().zip(&swapped).enumerate() {
            if (swap..swap + 256).contains(&n) {
                continue;
            }
            assert!((a - b).abs() < 1e-6, "frame {n}: {a} != {b}");
        }
    }

    #[test]
    fn offline_renders_keep_the_transport_padding() {
        use crate::live_plugin::{LIVE_DELAY, live_plugin_pair};
        let (_, missed) = render_bridged(1024, 4, false, None, 1);
        assert!(missed > 0, "without a device the padding does not grow");
        let (mut effect, _worker) = live_plugin_pair();
        effect.enable_offline_wait();
        effect.cover_callback(1024, 128);
        assert_eq!(effect.declared_latency_samples(), LIVE_DELAY);
    }

    #[test]
    fn plugin_transport_uses_worker_block_start_across_partial_callbacks_and_wraps() {
        use crate::live_plugin::{LIVE_BLOCK, live_plugin_pair};
        use daw_core::{MusicalTime, Tempo, TempoMap, TimeSignature};

        let mut tempo = TempoMap::default();
        tempo
            .insert(
                MusicalTime::from_quarters(4).unwrap(),
                Tempo::from_bpm(90.0).unwrap(),
            )
            .unwrap();
        let (effect, mut worker) = live_plugin_pair();
        let mut track = NodeSpec::audio(1, Source::Silence);
        track.effects.add_live(effect);
        let mut builder = GraphBuilder::new(48_000);
        builder.plugin_transport(&tempo, TimeSignature::new(7, 8).unwrap());
        builder
            .add_node(track)
            .add_node(NodeSpec::master(10))
            .route(1, 10, 1.0);
        let (mut ui, mut engine) = create_engine(builder.build().unwrap());
        ui.immediate(EngineCommand::SetArrangementLoop {
            start: 800,
            end: 1173,
            enabled: true,
        })
        .unwrap();
        ui.seek_arrangement(1000, 1).unwrap();
        ui.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut [0.0; 37 * 2], 2);
        engine.process_interleaved(&mut [0.0; LIVE_BLOCK * 2], 2);
        engine.process_interleaved(&mut [0.0; (LIVE_BLOCK - 37) * 2], 2);
        engine.process_interleaved(&mut [0.0; LIVE_BLOCK * 2], 2);
        for start in [1000, 1128, 883] {
            let transport = worker.recv().unwrap().transport;
            assert_eq!(transport.project_frame, start);
            assert!((transport.song_pos_beats - (start as f64 / 24_000.0)).abs() < 1e-10);
            assert!(transport.playing() && transport.loop_active());
            assert_eq!(transport.tempo, 120.0);
        }
        assert!(worker.recv().is_none());

        ui.immediate(EngineCommand::SetArrangementLoop {
            start: 0,
            end: 0,
            enabled: false,
        })
        .unwrap();
        ui.seek_arrangement(96_000, 2).unwrap();
        engine.process_interleaved(&mut [0.0; LIVE_BLOCK * 2], 2);
        let transport = worker.recv().unwrap().transport;
        assert_eq!(transport.project_frame, 96_000);
        assert!(!transport.loop_active());
        assert_eq!(transport.tempo, 90.0);
        assert_eq!(
            (
                transport.time_signature_numerator,
                transport.time_signature_denominator
            ),
            (7, 8)
        );
        assert_eq!(transport.bar_start_beats, 3.5);
    }

    #[test]
    fn transport_pause_seek_and_exact_rendered_audio() {
        let (mut ui, mut engine) = fixture();
        let mut out = [9.0; 8];
        engine.process_interleaved(&mut out, 2);
        assert_eq!(out, [0.0; 8]);
        ui.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut out, 2);
        assert_eq!(out, [0.5, 0.25, 0.5, 0.25, 0.5, 0.25, 0.5, 0.25]);
        assert_eq!(engine.project_frame(), 4);
        ui.immediate(EngineCommand::Stop).unwrap();
        engine.process_interleaved(&mut out, 2);
        assert_eq!(out, [0.0; 8]);
        assert_eq!(engine.project_frame(), 4);
        ui.immediate(EngineCommand::Seek { project_frame: 1 })
            .unwrap();
        ui.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut out, 2);
        assert_eq!(engine.project_frame(), 5);
        assert_eq!(out, [0.5, 0.25, 0.5, 0.25, 0.5, 0.25, 0.5, 0.25]);
    }

    #[test]
    fn sample_accurate_automation_mid_buffer_and_future_schedule() {
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::Play).unwrap();
        ui.schedule(ScheduledCommand {
            at_engine_frame: 3,
            command: EngineCommand::SetGain { node: 1, gain: 0.0 },
        })
        .unwrap();
        let mut out = [0.0; 10];
        engine.process_interleaved(&mut out, 2);
        assert_eq!(out, [0.5, 0.25, 0.5, 0.25, 0.5, 0.25, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(engine.engine_frame(), 5);
    }

    #[test]
    fn buffer_boundaries_do_not_lose_scheduled_events() {
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::Play).unwrap();
        ui.schedule(ScheduledCommand {
            at_engine_frame: 5,
            command: EngineCommand::SetGain { node: 1, gain: 0.0 },
        })
        .unwrap();
        let mut out = [0.0; 8];
        engine.process_interleaved(&mut out, 2);
        assert_eq!(out[6], 0.5);
        engine.process_interleaved(&mut out, 2);
        assert_eq!(out[0], 0.5);
        assert_eq!(out[2], 0.0);
    }

    #[test]
    fn stereo_and_mono_channel_layouts_and_telemetry() {
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::Play).unwrap();
        let mut out = [0.0; 4];
        engine.process_interleaved(&mut out, 1);
        assert_eq!(out, [0.375; 4]);
        assert_eq!(ui.telemetry().rendered_frames.load(Ordering::Relaxed), 4);
        assert_eq!(ui.telemetry().callbacks.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn stereo_peaks_follow_each_channel() {
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::Play).unwrap();
        let mut out = [0.0; 8];
        engine.process_interleaved(&mut out, 2);
        let telemetry = ui.telemetry();
        let bits = |atomic: &AtomicU32| f32::from_bits(atomic.load(Ordering::Relaxed));
        assert_eq!(bits(&telemetry.current_peak_left_bits), 0.5);
        assert_eq!(bits(&telemetry.current_peak_right_bits), 0.25);
        assert_eq!(bits(&telemetry.current_peak_bits), 0.5);
        assert_eq!(bits(&telemetry.output_peak_left_bits), 0.5);
        assert_eq!(bits(&telemetry.output_peak_right_bits), 0.25);
        // Mono device: both channels report the folded-down signal.
        engine.process_interleaved(&mut out, 1);
        assert_eq!(bits(&telemetry.current_peak_left_bits), 0.375);
        assert_eq!(bits(&telemetry.current_peak_right_bits), 0.375);
        assert_eq!(bits(&telemetry.output_peak_left_bits), 0.5);
        assert_eq!(bits(&telemetry.output_peak_right_bits), 0.375);
    }

    #[test]
    fn scope_ring_holds_latest_decimated_mono_samples() {
        let ring = ScopeRing::default();
        let mut out = [1.0_f32; 512];
        ring.read_latest(&mut out);
        assert!(out.iter().all(|&s| s == 0.0), "empty ring reads silent");
        // A ramp longer than the ring: the newest 512 come back in order.
        for i in 0..1500 {
            ring.push(i as f32);
        }
        ring.read_latest(&mut out);
        let expected: Vec<f32> = (988..1500).map(|i| i as f32).collect();
        assert_eq!(out.as_slice(), expected.as_slice());

        // The callback writes the mono sum of every 4th frame.
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::Play).unwrap();
        let mut frames = [0.0; 32];
        engine.process_interleaved(&mut frames, 2);
        assert_eq!(ui.telemetry().scope.written.load(Ordering::Relaxed), 4);
        let mut latest = [0.0_f32; 4];
        ui.telemetry().scope.read_latest(&mut latest);
        assert_eq!(latest, [0.375; 4]);
    }

    #[test]
    fn bounded_ring_reports_overflow_to_ui() {
        let (mut ui, _engine) = fixture();
        for _ in 0..COMMAND_RING_CAPACITY {
            ui.immediate(EngineCommand::Play).unwrap();
        }
        assert_eq!(ui.immediate(EngineCommand::Stop), Err(QueueError::Full));
        assert_eq!(ui.telemetry().queue_overflows.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn stop_with_ack_keeps_ring_order_and_reserves_pending_capacity() {
        // Earlier Play before StopWithAck: the stop applies after it and the
        // acknowledged boundary is the block start, with no rendered frames.
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::Play).unwrap();
        ui.immediate(EngineCommand::StopWithAck { ticket: 7 })
            .unwrap();
        let mut silent = [1.0; 8];
        engine.process_interleaved(&mut silent, 2);
        assert_eq!(ui.telemetry().stop_ack.load(Ordering::Acquire), 7);
        assert_eq!(ui.telemetry().stop_ack_frame.load(Ordering::Relaxed), 0);
        assert_eq!(silent, [0.0; 8], "earlier Play must not run after the stop");
        assert_eq!(ui.telemetry().project_frame.load(Ordering::Relaxed), 0);
        assert!(!engine.playing());
        // A later Play still starts after the acknowledged stop.
        ui.immediate(EngineCommand::Play).unwrap();
        let mut out = [0.0; 8];
        engine.process_interleaved(&mut out, 2);
        assert!(engine.playing());

        // Pending store saturated: a scheduled stop evicts the farthest
        // future command instead of being dropped.
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::Play).unwrap();
        let mut out = [0.0; 8];
        engine.process_interleaved(&mut out, 2);
        for _ in 0..MAX_PENDING_COMMANDS {
            ui.schedule(ScheduledCommand {
                at_engine_frame: 1_000_000,
                command: EngineCommand::ResetClipMeters,
            })
            .unwrap();
        }
        let mut drain = [0.0; 8];
        engine.process_interleaved(&mut drain, 2);
        assert_eq!(ui.telemetry().pending_overflows.load(Ordering::Relaxed), 0);
        ui.schedule(ScheduledCommand {
            at_engine_frame: 1,
            command: EngineCommand::StopWithAck { ticket: 11 },
        })
        .unwrap();
        let mut silent = [1.0; 8];
        engine.process_interleaved(&mut silent, 2);
        assert_eq!(ui.telemetry().stop_ack.load(Ordering::Acquire), 11);
        assert_eq!(ui.telemetry().stop_ack_frame.load(Ordering::Relaxed), 8);
        assert_eq!(silent, [0.0; 8]);
        assert!(!engine.playing());
        assert_eq!(
            ui.telemetry().pending_overflows.load(Ordering::Relaxed),
            1,
            "evicting one future command must be counted"
        );

        // Command ring saturated: delivery is explicitly rejected, so the
        // handover caller takes its bounded failure path instead of waiting.
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut out, 2);
        assert!(engine.playing());
        for _ in 0..COMMAND_RING_CAPACITY {
            ui.immediate(EngineCommand::ResetClipMeters).unwrap();
        }
        assert_eq!(
            ui.immediate(EngineCommand::StopWithAck { ticket: 9 }),
            Err(QueueError::Full)
        );
        assert_eq!(ui.telemetry().queue_overflows.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn scheduled_stop_eviction_preserves_an_accepted_acknowledged_stop() {
        let (mut ui, mut engine) = fixture();
        for _ in 0..MAX_PENDING_COMMANDS - 1 {
            ui.schedule(ScheduledCommand {
                at_engine_frame: 1_000_000,
                command: EngineCommand::ResetClipMeters,
            })
            .unwrap();
        }
        ui.schedule(ScheduledCommand {
            at_engine_frame: 2_000_000,
            command: EngineCommand::StopWithAck { ticket: 5 },
        })
        .unwrap();
        let mut out = [0.0; 8];
        engine.process_interleaved(&mut out, 2);
        assert_eq!(engine.pending_len, MAX_PENDING_COMMANDS);
        assert_eq!(ui.telemetry().pending_overflows.load(Ordering::Relaxed), 0);
        ui.schedule(ScheduledCommand {
            at_engine_frame: 1,
            command: EngineCommand::StopWithAck { ticket: 6 },
        })
        .unwrap();
        engine.process_interleaved(&mut out, 2);
        assert_eq!(ui.telemetry().stop_ack.load(Ordering::Acquire), 6);
        assert_eq!(ui.telemetry().pending_overflows.load(Ordering::Relaxed), 1);
        assert!(
            engine.pending.iter().flatten().any(|entry| matches!(
                entry.event.command,
                EngineCommand::StopWithAck { ticket: 5 }
            )),
            "an accepted acknowledged stop was evicted by a newer stop"
        );
    }

    #[test]
    fn applied_stop_ends_monitoring_without_a_pending_slot() {
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
        let mut out = [0.0; 8];
        engine.process_interleaved(&mut out, 2);
        assert!(engine.monitoring);
        for _ in 0..MAX_PENDING_COMMANDS {
            ui.schedule(ScheduledCommand {
                at_engine_frame: 1_000_000,
                command: EngineCommand::ResetClipMeters,
            })
            .unwrap();
        }
        engine.process_interleaved(&mut out, 2);
        assert_eq!(engine.pending_len, MAX_PENDING_COMMANDS);
        ui.immediate(EngineCommand::Stop).unwrap();
        engine.process_interleaved(&mut out, 2);
        assert!(
            !engine.monitoring,
            "stop left monitoring enabled under pending saturation"
        );
        assert!(!engine.playing());
    }

    #[test]
    fn unadmittable_acknowledged_stop_is_reported() {
        let (mut ui, mut engine) = fixture();
        for _ in 0..MAX_PENDING_COMMANDS {
            ui.schedule(ScheduledCommand {
                at_engine_frame: 1_000_000,
                command: EngineCommand::Stop,
            })
            .unwrap();
        }
        let mut out = [0.0; 8];
        engine.process_interleaved(&mut out, 2);
        assert_eq!(engine.pending_len, MAX_PENDING_COMMANDS);
        ui.schedule(ScheduledCommand {
            at_engine_frame: 1,
            command: EngineCommand::StopWithAck { ticket: 77 },
        })
        .unwrap();
        engine.process_interleaved(&mut out, 2);
        assert_eq!(
            ui.telemetry().stop_ack_rejected.load(Ordering::Acquire),
            77,
            "unadmittable acknowledged stop was dropped silently"
        );
        assert_eq!(ui.telemetry().stop_ack.load(Ordering::Acquire), 0);
    }

    #[test]
    fn immediate_stop_keeps_ring_order_with_later_commands() {
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::Stop).unwrap();
        ui.immediate(EngineCommand::Play).unwrap();
        let mut out = [0.0; 8];
        engine.process_interleaved(&mut out, 2);
        assert!(
            engine.playing(),
            "a Stop before Play must not stop after it"
        );
        ui.immediate(EngineCommand::Play).unwrap();
        ui.immediate(EngineCommand::Stop).unwrap();
        engine.process_interleaved(&mut out, 2);
        assert!(
            !engine.playing(),
            "a Stop after Play must win in ring order"
        );
    }

    #[test]
    fn ordinary_stop_bypasses_full_pending_store() {
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::Play).unwrap();
        let mut out = [0.0; 8];
        engine.process_interleaved(&mut out, 2);
        assert!(engine.playing());
        for _ in 0..MAX_PENDING_COMMANDS {
            ui.schedule(ScheduledCommand {
                at_engine_frame: 1_000_000,
                command: EngineCommand::ResetClipMeters,
            })
            .unwrap();
        }
        let mut drain = [0.0; 8];
        engine.process_interleaved(&mut drain, 2);
        assert_eq!(ui.telemetry().pending_overflows.load(Ordering::Relaxed), 0);
        ui.immediate(EngineCommand::Stop).unwrap();
        let mut silent = [1.0; 8];
        engine.process_interleaved(&mut silent, 2);
        assert_eq!(silent, [0.0; 8]);
        assert!(!engine.playing());
        assert_eq!(
            ui.telemetry().pending_overflows.load(Ordering::Relaxed),
            0,
            "ordinary stop must not be dropped by a full pending store"
        );
    }

    #[test]
    fn gain_curve_is_sample_accurate_in_single_buffer() {
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::Play).unwrap();
        ui.schedule(ScheduledCommand {
            at_engine_frame: 2,
            command: EngineCommand::RampGain {
                node: 1,
                target_gain: 0.0,
                duration_frames: 4,
            },
        })
        .unwrap();
        let mut out = [0.0_f32; 14];
        engine.process_interleaved(&mut out, 2);
        let left = out
            .as_chunks::<2>()
            .0
            .iter()
            .map(|f| f[0])
            .collect::<Vec<_>>();
        assert_eq!(left, vec![0.5, 0.5, 0.375, 0.25, 0.125, 0.0, 0.0]);
    }

    #[test]
    fn zero_duration_ramp_updates_immediately() {
        let (mut ui, mut engine) = fixture();
        ui.immediate(EngineCommand::Play).unwrap();
        ui.immediate(EngineCommand::RampGain {
            node: 1,
            target_gain: 0.0,
            duration_frames: 0,
        })
        .unwrap();
        let mut out = [1.0_f32; 4];
        engine.process_interleaved(&mut out, 2);
        assert_eq!(out, [0.0; 4]);
    }

    #[test]
    fn session_switch_is_sample_accurate_without_restarting_transport() {
        // Two preloaded loops share an existing graph and one uninterrupted engine.
        let mut builder = GraphBuilder::new(48_000);
        let frame = |v| StereoFrame { left: v, right: v };
        builder.add_node(NodeSpec::audio(
            1,
            Source::LoopedSamples {
                frames: vec![frame(0.2); 16].into(),
                start_frame: 0,
                loop_frames: 16,
                source_offset_frames: 0,
                gain: 1.0,
                fade_in_frames: 0,
                fade_out_frames: 0,
                play: crate::graph::ClipPlayback::NORMAL,
            },
        ));
        let mut next = NodeSpec::audio(
            2,
            Source::LoopedSamples {
                frames: vec![frame(0.7), frame(0.8)].into(),
                start_frame: 0,
                loop_frames: 2,
                source_offset_frames: 0,
                gain: 1.0,
                fade_in_frames: 0,
                fade_out_frames: 0,
                play: crate::graph::ClipPlayback::NORMAL,
            },
        );
        next.gain = 0.0;
        builder.add_node(next).add_node(NodeSpec::master(10));
        builder.route(1, 10, 1.0).route(2, 10, 1.0);
        let (mut controller, mut engine) = create_engine(builder.build().unwrap());
        controller.immediate(EngineCommand::Play).unwrap();
        for command in [
            EngineCommand::SetGain { node: 1, gain: 0.0 },
            EngineCommand::SetLoopStart {
                node: 2,
                project_frame: 4,
            },
            EngineCommand::SetGain { node: 2, gain: 1.0 },
        ] {
            controller
                .schedule(ScheduledCommand {
                    at_engine_frame: 4,
                    command,
                })
                .unwrap();
        }
        let mut out = [0.0_f32; 16];
        engine.process_interleaved(&mut out, 2);
        let left: Vec<_> = out.as_chunks::<2>().0.iter().map(|s| s[0]).collect();
        assert_eq!(left, vec![0.2, 0.2, 0.2, 0.2, 0.7, 0.8, 0.7, 0.8]);
        assert_eq!(engine.engine_frame(), 8);
        assert_eq!(engine.project_frame(), 8);
    }

    #[test]
    fn session_midi_all_notes_off_does_not_reset_other_clip() {
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::midi(1))
            .add_node(NodeSpec::midi(2));
        builder.add_node(NodeSpec::master(10));
        builder.route(1, 10, 1.0).route(2, 10, 1.0);
        let (mut controller, mut engine) = create_engine(builder.build().unwrap());
        controller.immediate(EngineCommand::Play).unwrap();
        controller
            .immediate(EngineCommand::NoteOn {
                node: 1,
                note: 69,
                velocity: 100,
            })
            .unwrap();
        controller
            .immediate(EngineCommand::NoteOn {
                node: 2,
                note: 72,
                velocity: 100,
            })
            .unwrap();
        let mut out = [0.0_f32; 128];
        engine.process_interleaved(&mut out, 2);
        controller
            .immediate(EngineCommand::AllNotesOff { node: 1 })
            .unwrap();
        engine.process_interleaved(&mut out, 2);
        assert!(
            out.iter().any(|value| value.abs() > 0.001),
            "other independent MIDI clip must keep sounding"
        );
        controller
            .immediate(EngineCommand::AllNotesOff { node: 2 })
            .unwrap();
        engine.process_interleaved(&mut out, 2);
        assert!(
            out.iter().all(|value| *value == 0.0),
            "both MIDI clips should now be silent"
        );
    }

    #[test]
    fn invalid_floats_are_sanitized_at_output() {
        assert_eq!(sanitize(f32::NAN), 0.0);
        assert_eq!(sanitize(f32::INFINITY), 0.0);
        assert_eq!(sanitize(-2.0), -1.0);
    }
}

#[cfg(test)]
mod midi_monitor_regression {
    use super::*;
    use crate::graph::{GraphBuilder, NodeSpec, Source};

    #[test]
    fn stopped_monitor_plays_midi_without_playing_audio_or_advancing_song() {
        let mut builder = GraphBuilder::new(44_100);
        builder.add_node(NodeSpec::midi(1));
        builder.add_node(NodeSpec::audio(
            2,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        ));
        builder.add_node(NodeSpec::master(3));
        builder.route(1, 3, 1.0);
        builder.route(2, 3, 1.0);
        let (mut commands, mut engine) = create_engine(builder.build().unwrap());
        commands
            .immediate(EngineCommand::SetMonitoring(true))
            .unwrap();
        commands
            .immediate(EngineCommand::NoteOn {
                node: 1,
                note: 60,
                velocity: 100,
            })
            .unwrap();
        let mut output = [0.0_f32; 512];
        engine.process_interleaved(&mut output, 2);
        assert!(output.iter().any(|sample| sample.abs() > 0.005));
        assert!(!engine.playing());
        assert_eq!(
            engine.project_frame(),
            0,
            "audition must not move the playhead"
        );

        commands
            .immediate(EngineCommand::SetMonitoring(false))
            .unwrap();
        output.fill(1.0);
        engine.process_interleaved(&mut output, 2);
        assert!(output.iter().all(|sample| *sample == 0.0));

        commands.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut output, 2);
        assert!(output.iter().any(|sample| sample.abs() > 0.005));
        assert!(engine.project_frame() > 0);
    }
}

#[cfg(test)]
mod graph_swap_tests {
    use super::*;
    use crate::graph::{GraphBuilder, NodeSpec, Source};

    fn tone_graph() -> AudioGraph {
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::audio(
                1,
                Source::Tone {
                    frequency_hz: 440.0,
                    phase: 0.0,
                },
            ))
            .add_node(NodeSpec::master(99));
        builder.route(1, 99, 1.0);
        builder.build().unwrap()
    }

    fn silent_graph() -> AudioGraph {
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::master(99));
        builder.build().unwrap()
    }

    #[test]
    fn reported_project_frame_is_stale_until_the_next_callback_applies_seek_and_play() {
        let (mut controller, mut engine) = create_engine(tone_graph());
        let mut block = [0.0_f32; 256];
        controller.immediate(EngineCommand::Play).unwrap();
        for _ in 0..40 {
            engine.process_interleaved(&mut block, 2);
        }
        controller.immediate(EngineCommand::Stop).unwrap();
        engine.process_interleaved(&mut block, 2);
        let stopped_at = controller.telemetry().project_frame.load(Ordering::Relaxed);
        assert!(stopped_at >= 4_000, "transport advanced before Stop");

        // Record from the top: Seek(0) + Play are only queued here.
        controller
            .immediate(EngineCommand::Seek { project_frame: 0 })
            .unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let callbacks = controller.telemetry().callbacks.load(Ordering::Acquire);
        assert_eq!(
            controller.telemetry().project_frame.load(Ordering::Relaxed),
            stopped_at,
            "before a callback the engine still reports the old stop position"
        );
        engine.process_interleaved(&mut block, 2);
        assert!(controller.telemetry().callbacks.load(Ordering::Acquire) > callbacks);
        let now = controller.telemetry().project_frame.load(Ordering::Relaxed);
        assert!(
            now <= 128,
            "one callback later the frame is from the new start, got {now}"
        );
    }

    #[test]
    fn node_peaks_report_each_node_per_block_and_reset() {
        let mut builder = GraphBuilder::new(48_000);
        let mut quiet = NodeSpec::audio(
            2,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        );
        quiet.gain = 0.0;
        builder
            .add_node(NodeSpec::audio(
                1,
                Source::Tone {
                    frequency_hz: 440.0,
                    phase: 0.0,
                },
            ))
            .add_node(quiet)
            .add_node(NodeSpec::master(99));
        builder.route(1, 99, 1.0);
        builder.route(2, 99, 1.0);
        let (mut controller, mut engine) = create_engine(builder.build().unwrap());
        let mut block = [0.0_f32; 512];
        engine.process_interleaved(&mut block, 2);
        let peaks = &controller.telemetry().node_peaks;
        assert_eq!(peaks.peak_of(1), Some(0.0), "stopped transport is silent");
        assert_eq!(peaks.peak_of(42), None, "unknown nodes are not metered");

        controller.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut block, 2);
        let peaks = &controller.telemetry().node_peaks;
        let tone = peaks.peak_of(1).unwrap();
        assert!(tone > 0.05, "tone node should meter, got {tone}");
        assert_eq!(
            peaks.peak_of(2),
            Some(0.0),
            "a node at zero gain meters silence"
        );
        let master = peaks.peak_of(99).unwrap();
        assert!((master - tone).abs() < 1e-6, "master carries the tone");
        assert_eq!(peaks.iter().count(), 3);
        let rms = controller.telemetry().node_rms.peak_of(1).unwrap();
        assert!(rms > 0.005, "tone RMS should meter, got {rms}");
        assert!(rms < tone, "RMS {rms} should sit below peak {tone}");
        assert_eq!(
            controller.telemetry().node_rms.peak_of(2),
            Some(0.0),
            "a silent node meters RMS 0"
        );

        controller.immediate(EngineCommand::Stop).unwrap();
        engine.process_interleaved(&mut block, 2);
        engine.process_interleaved(&mut block, 2);
        assert_eq!(
            controller.telemetry().node_peaks.peak_of(1),
            Some(0.0),
            "peaks reset every block"
        );
    }

    #[test]
    fn master_loudness_reads_a_reference_tone_and_resets_integration_on_play() {
        let mut builder = GraphBuilder::new(48_000);
        let mut tone = NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 1_000.0,
                phase: 0.0,
            },
        );
        // The tone source peaks at 0.15; 0.6667 makes a -20 dBFS sine.
        tone.gain = 0.1 / 0.15;
        builder.add_node(tone).add_node(NodeSpec::master(99));
        builder.route(1, 99, 1.0);
        let (mut controller, mut engine) = create_engine(builder.build().unwrap());
        let mut block = [0.0_f32; 512];
        controller.immediate(EngineCommand::Play).unwrap();
        // 700 stereo frames per callback? `block` is 512 f32 = 256 frames,
        // so this covers the three-second short-term window.
        for _ in 0..700 {
            engine.process_interleaved(&mut block, 2);
        }
        let loudness = controller.telemetry().master_loudness();
        let integrated = loudness.integrated.expect("audible reference tone");
        assert!(
            (integrated - -20.04).abs() < 0.5,
            "live integrated {integrated:.2} LUFS"
        );
        let momentary = loudness.momentary.expect("momentary reading");
        assert!((momentary - -20.04).abs() < 0.5, "momentary {momentary:.2}");
        let short = loudness.short_term.expect("short-term reading");
        assert!((short - -20.04).abs() < 0.5, "short-term {short:.2}");
        assert!(
            loudness.true_peak >= 0.08 && loudness.true_peak < 0.2,
            "true peak {:.3}",
            loudness.true_peak
        );

        // Stop then Play starts a new integrated take: the old take must not
        // leak into the fresh reading. The second take is -40 dBFS.
        controller.immediate(EngineCommand::Stop).unwrap();
        engine.process_interleaved(&mut block, 2);
        controller
            .immediate(EngineCommand::SetGain {
                node: 1,
                gain: 0.01 / 0.15,
            })
            .unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        for _ in 0..20 {
            engine.process_interleaved(&mut block, 2);
        }
        assert!(
            controller
                .telemetry()
                .master_loudness()
                .integrated
                .is_none(),
            "a new take needs a full 400 ms block"
        );
        for _ in 0..80 {
            engine.process_interleaved(&mut block, 2);
        }
        let integrated = controller
            .telemetry()
            .master_loudness()
            .integrated
            .expect("the quiet take now has a full block");
        assert!(
            (integrated - -40.04).abs() < 0.5,
            "the reset must exclude the loud take, got {integrated:.2} LUFS"
        );
    }

    #[test]
    fn clip_meters_latch_until_the_reset_command() {
        let mut builder = GraphBuilder::new(48_000);
        let mut tone = NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            },
        );
        tone.gain = 10.0;
        builder.add_node(tone).add_node(NodeSpec::master(99));
        builder.route(1, 99, 1.0);
        let (mut controller, mut engine) = create_engine(builder.build().unwrap());
        let mut block = [0.0_f32; 512];
        controller.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut block, 2);
        assert_eq!(
            controller.telemetry().node_clips.peak_of(1),
            Some(1.0),
            "an over node latches its clip flag"
        );
        assert!(controller.telemetry().master_clip.load(Ordering::Relaxed));
        assert_eq!(controller.telemetry().node_clips.peak_of(99), Some(1.0));
        assert!(
            controller.telemetry().master_loudness().true_peak >= 1.0,
            "the live true peak must see pre-clamp overs"
        );

        controller
            .immediate(EngineCommand::SetGain { node: 1, gain: 0.0 })
            .unwrap();
        engine.process_interleaved(&mut block, 2);
        controller
            .immediate(EngineCommand::ResetClipMeters)
            .unwrap();
        engine.process_interleaved(&mut block, 2);
        assert_eq!(controller.telemetry().node_clips.peak_of(1), Some(0.0));
        assert_eq!(controller.telemetry().node_clips.peak_of(99), Some(0.0));
        assert!(!controller.telemetry().master_clip.load(Ordering::Relaxed));
    }

    #[test]
    fn swap_stops_transport_and_the_next_play_starts_on_the_next_block() {
        let (mut controller, mut engine) = create_engine(silent_graph());
        let mut block = [0.0_f32; 256];
        engine.process_interleaved(&mut block, 2);
        controller.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut block, 2);
        assert!(engine.playing());

        assert!(controller.replace_graph(tone_graph()).is_ok());
        engine.process_interleaved(&mut block, 2);
        assert!(!engine.playing(), "a new graph starts stopped");
        assert_eq!(
            controller.telemetry().graph_swaps.load(Ordering::Relaxed),
            1
        );

        controller
            .immediate(EngineCommand::Seek {
                project_frame: 48_000,
            })
            .unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut block, 2);
        assert!(engine.playing());
        assert_eq!(engine.project_frame(), 48_000 + 128);
        assert!(
            block.iter().any(|sample| sample.abs() > 0.01),
            "new graph is audible"
        );
        assert_eq!(controller.collect_retired(), 1);
    }

    #[test]
    fn pending_events_from_the_old_graph_are_discarded() {
        let (mut controller, mut engine) = create_engine(tone_graph());
        let mut block = [0.0_f32; 256];
        controller
            .schedule(ScheduledCommand {
                at_engine_frame: 10_000,
                command: EngineCommand::Play,
            })
            .unwrap();
        engine.process_interleaved(&mut block, 2);
        assert!(controller.replace_graph(silent_graph()).is_ok());
        for _ in 0..100 {
            engine.process_interleaved(&mut block, 2);
        }
        assert!(
            !engine.playing(),
            "stale scheduled Play must not fire on the new graph"
        );
    }

    #[test]
    fn commands_queued_before_a_swap_but_not_yet_drained_are_dropped() {
        let (mut controller, mut engine) = create_engine(silent_graph());
        let mut block = [0.0_f32; 256];
        // Old-graph Play sits in the ring when the swap is published.
        controller.immediate(EngineCommand::Play).unwrap();
        assert!(controller.replace_graph(tone_graph()).is_ok());
        engine.process_interleaved(&mut block, 2);
        assert!(!engine.playing());
        controller.immediate(EngineCommand::Play).unwrap();
        engine.process_interleaved(&mut block, 2);
        assert!(
            engine.playing(),
            "commands written after the swap still apply"
        );
    }

    #[test]
    fn a_full_swap_queue_returns_the_graph_to_the_caller() {
        let (mut controller, _engine) = create_engine(silent_graph());
        assert!(controller.replace_graph(silent_graph()).is_ok());
        assert!(controller.replace_graph(silent_graph()).is_ok());
        assert!(controller.replace_graph(silent_graph()).is_err());
    }
}

#[cfg(test)]
mod master_monitor_tests {
    use super::*;
    use crate::graph::{GraphBuilder, NodeSpec, Source, StereoFrame};
    use daw_core::model::{BuiltinEffect, BuiltinEffectKind};
    use std::sync::Arc;

    const RATE: u32 = 48_000;

    fn master_graph(effects: &[BuiltinEffect], source: Source) -> crate::graph::AudioGraph {
        let mut builder = GraphBuilder::new(RATE);
        let tones = NodeSpec::audio(1, source);
        let mut master = NodeSpec::master(10);
        master.effects = crate::effects::EffectRack::prepare(effects, RATE);
        builder.add_node(tones).add_node(master);
        builder.route(1, 10, 1.0);
        builder.build().unwrap()
    }

    fn constant_source(left: f32, right: f32, frames: usize) -> Source {
        let data: Vec<StereoFrame> = (0..frames).map(|_| StereoFrame { left, right }).collect();
        Source::Samples {
            frames: Arc::from(data),
            start_frame: 0,
        }
    }

    fn tone_source() -> Source {
        Source::Tone {
            frequency_hz: 1_000.0,
            phase: 0.5,
        }
    }

    fn render(_controller: &mut Controller, engine: &mut RenderEngine, frames: usize) -> Vec<f32> {
        let mut data = vec![0.0_f32; frames * 2];
        let mut done = 0;
        while done < frames {
            let take = (frames - done).min(4096);
            let slice = &mut data[done * 2..(done + take) * 2];
            engine.process_interleaved(slice, 2);
            done += take;
        }
        data
    }

    #[test]
    fn fresh_and_replaced_stopped_graphs_start_with_settled_monitor_state() {
        for monitoring in [false, true] {
            for replaced in [false, true] {
                let graph = || {
                    let mut gain = BuiltinEffect::new(BuiltinEffectKind::Utility);
                    gain.utility.gain_db = -6.0;
                    let mut node = NodeSpec::midi(1);
                    node.source = constant_source(0.2, -0.1, 128);
                    let mut master = NodeSpec::master(10);
                    master.effects = crate::effects::EffectRack::prepare(&[gain], RATE);
                    let mut builder = GraphBuilder::new(RATE);
                    builder.add_node(node).add_node(master).route(1, 10, 1.0);
                    builder.build().unwrap()
                };
                let (mut controller, mut engine) = create_engine(graph());
                if replaced {
                    controller.immediate(EngineCommand::Play).unwrap();
                    let _ = render(&mut controller, &mut engine, 1);
                    controller.immediate(EngineCommand::Stop).unwrap();
                    controller
                        .immediate(EngineCommand::SetMonitoring(false))
                        .unwrap();
                    let _ = render(&mut controller, &mut engine, 1);
                    assert!(controller.replace_graph(graph()).is_ok());
                }
                controller
                    .immediate(EngineCommand::SetMasterMonitor {
                        before: true,
                        gain_db: 0.0,
                        mono: true,
                    })
                    .unwrap();
                controller
                    .immediate(if monitoring {
                        EngineCommand::SetMonitoring(true)
                    } else {
                        EngineCommand::Play
                    })
                    .unwrap();
                let first = render(&mut controller, &mut engine, 1);
                assert!(
                    (first[0] - 0.05).abs() < 1e-5 && (first[1] - 0.05).abs() < 1e-5,
                    "monitoring {monitoring}, replaced {replaced}: first {first:?}"
                );
            }
        }
    }

    #[test]
    fn repeating_settled_non_neutral_monitor_settings_keeps_them_active() {
        let wet = StereoFrame {
            left: 0.3,
            right: 0.1,
        };
        let dry = StereoFrame {
            left: 0.05,
            right: 0.07,
        };
        for (before, gain_db, mono) in [
            (true, 0.0, false),
            (false, -12.0, false),
            (false, 0.0, true),
        ] {
            let mut monitor = MasterMonitor::new(RATE);
            monitor.set_target(before, gain_db, mono);
            for _ in 0..12_000 {
                monitor.step(wet, dry);
            }
            let expected = monitor.step(wet, dry);
            assert!(
                (expected.left - wet.left).abs() > 0.01
                    || (expected.right - wet.right).abs() > 0.01
            );
            monitor.set_target(before, gain_db, mono);
            let actual = monitor.step(wet, dry);
            assert!(
                (actual.left - expected.left).abs() < 1.0e-6
                    && (actual.right - expected.right).abs() < 1.0e-6,
                "repeating before={before} gain_db={gain_db} mono={mono} changed the monitored signal: {actual:?} vs {expected:?}"
            );
        }
    }

    #[test]
    fn count_in_is_metered_at_output_without_affecting_mastering_analysis() {
        let (_, mut engine) = create_engine(master_graph(&[], constant_source(0.0, 0.0, 1_000)));
        engine.count_in = Some(ActiveCountIn {
            spec: CountIn {
                frames_per_beat: 100.0,
                beats_per_bar: 4,
                bars: 1,
                metronome_node: 1,
                gain: 8.0,
                playback_click: false,
            },
            end: 400,
            playback_start: 400,
            click_started: false,
        });
        let mut output = [0.0; 512];
        engine.process_interleaved(&mut output, 2);
        let telemetry = &engine.telemetry;
        assert!(output.iter().any(|sample| sample.abs() > 0.1));
        assert_eq!(
            f32::from_bits(telemetry.master_true_peak_bits.load(Ordering::Relaxed)),
            0.0
        );
        assert_eq!(
            f32::from_bits(telemetry.current_peak_bits.load(Ordering::Relaxed)),
            1.0
        );
        assert!(telemetry.master_clip.load(Ordering::Relaxed));
    }

    #[test]
    fn before_monitor_intersample_over_latches_clip_without_changing_mix_analysis() {
        // The dry before signal has an intersample over but no over-range
        // samples. The wet mastering mix is attenuated well below 0 dBTP.
        let frames: Vec<_> = (0..16_384)
            .map(|n| {
                let value = (std::f64::consts::TAU * 12_000.0 * n as f64 / f64::from(RATE)
                    + std::f64::consts::FRAC_PI_4)
                    .sin() as f32
                    * 1.15;
                StereoFrame {
                    left: value,
                    right: value,
                }
            })
            .collect();
        let source = Source::Samples {
            frames: Arc::from(frames),
            start_frame: 0,
        };
        let mut gain = BuiltinEffect::new(BuiltinEffectKind::Utility);
        gain.utility.gain_db = -12.0;
        let (mut controller, mut engine) = create_engine(master_graph(&[gain], source));
        controller.immediate(EngineCommand::Play).unwrap();
        controller
            .immediate(EngineCommand::SetMasterMonitor {
                before: true,
                gain_db: 0.0,
                mono: false,
            })
            .unwrap();
        let output = render(&mut controller, &mut engine, 8192);
        let sample_peak = output.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
        let mix_peak = f32::from_bits(
            engine
                .telemetry
                .master_true_peak_bits
                .load(Ordering::Relaxed),
        );
        assert!(
            sample_peak > 0.75 && sample_peak < 1.0,
            "output sample peak {sample_peak}"
        );
        assert!(mix_peak < 0.5, "wet mix true peak {mix_peak}");
        assert!(
            engine.telemetry.master_clip.load(Ordering::Relaxed),
            "monitored intersample over must latch clip"
        );
    }

    #[test]
    fn offline_paths_keep_mix_analysis_without_running_output_detector() {
        for path in 0..3 {
            let (mut controller, mut engine) =
                create_engine(master_graph(&[], constant_source(0.3, -0.1, 1_000)));
            controller.immediate(EngineCommand::Play).unwrap();
            let mut output = [0.0; 256];
            match path {
                0 => engine.process_offline_interleaved(&mut output, 2),
                1 => engine.process_interleaved_unclamped(&mut output, 2),
                _ => engine.process_export_interleaved(&mut output, &mut [0; 128], true),
            }
            assert!(output.iter().any(|sample| sample.abs() > 0.05));
            assert!(
                f32::from_bits(
                    engine
                        .telemetry
                        .master_true_peak_bits
                        .load(Ordering::Relaxed)
                ) > 0.05,
                "the mix analyser must remain active on offline path {path}"
            );
            // A detector that was fed the preceding nonzero frames would
            // retain them in its FIR history after the block peak was read.
            engine.output_true_peak.push_frame(0.0, 0.0);
            assert_eq!(
                engine.output_true_peak.take_block_peak(),
                0.0,
                "offline path {path}"
            );
        }
    }

    #[test]
    fn before_is_latency_aligned_dry_after_is_wet_and_toggles_are_smooth() {
        let mut gain = BuiltinEffect::new(BuiltinEffectKind::Utility);
        gain.utility.gain_db = -6.0;
        let graph = master_graph(&[gain], constant_source(0.2, -0.1, 24_000));
        let (mut controller, mut engine) = create_engine(graph);
        controller.immediate(EngineCommand::Play).unwrap();
        let _ = render(&mut controller, &mut engine, 64);

        controller
            .immediate(EngineCommand::SetMasterMonitor {
                before: true,
                gain_db: 0.0,
                mono: false,
            })
            .unwrap();
        let changed = render(&mut controller, &mut engine, 4096);
        let peak = changed[changed.len() - 512..]
            .chunks_exact(2)
            .map(|p| p[0].abs().max(p[1].abs()))
            .fold(0.0_f32, f32::max);
        assert!(
            (peak - 0.2).abs() < 0.002,
            "before is the aligned dry signal: {peak}"
        );

        controller
            .immediate(EngineCommand::SetMasterMonitor {
                before: false,
                gain_db: 0.0,
                mono: false,
            })
            .unwrap();
        let wet = render(&mut controller, &mut engine, 4096);
        let wet_peak = wet[wet.len() - 512..]
            .chunks_exact(2)
            .map(|p| p[0].abs().max(p[1].abs()))
            .fold(0.0_f32, f32::max);
        assert!(
            (wet_peak - 0.2 * 10.0_f32.powf(-6.0 / 20.0)).abs() < 0.002,
            "after is the wet chain: {wet_peak}"
        );
        let max_step = |channel: usize| {
            wet.chunks_exact(2)
                .map(|pair| pair[channel])
                .collect::<Vec<_>>()
                .windows(2)
                .map(|pair| (pair[1] - pair[0]).abs())
                .fold(0.0_f32, f32::max)
        };
        assert!(
            max_step(0) < 0.01 && max_step(1) < 0.01,
            "the toggle glides, no click: left {} right {}",
            max_step(0),
            max_step(1)
        );

        // Extreme match attenuation can only reduce, and mono folds both
        // channels to their average without changing the project.
        controller
            .immediate(EngineCommand::SetMasterMonitor {
                before: true,
                gain_db: -24.0,
                mono: true,
            })
            .unwrap();
        let folded = render(&mut controller, &mut engine, 4096);
        let tail = &folded[folded.len() - 64..];
        let expected = (0.2 + -0.1) * 0.5 * 10.0_f32.powf(-24.0 / 20.0);
        for pair in tail.chunks_exact(2) {
            assert!((pair[0] - expected).abs() < 0.001, "{:?}", pair);
            assert!((pair[1] - expected).abs() < 0.001, "{:?}", pair);
        }
    }

    #[test]
    fn dry_tap_matches_a_transparent_limiter_latency_sample_for_sample() {
        let limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        let frames: Arc<[StereoFrame]> = (0..30_000)
            .map(|i| {
                let value = ((i % 31) as f32 - 15.0) * 0.02;
                StereoFrame {
                    left: value,
                    right: -value,
                }
            })
            .collect::<Vec<_>>()
            .into();
        let source = || Source::Samples {
            frames: Arc::clone(&frames),
            start_frame: 0,
        };
        let (mut after_ui, mut after) =
            create_engine(master_graph(std::slice::from_ref(&limiter), source()));
        let (mut before_ui, mut before) =
            create_engine(master_graph(std::slice::from_ref(&limiter), source()));
        after_ui.immediate(EngineCommand::Play).unwrap();
        before_ui.immediate(EngineCommand::Play).unwrap();
        before_ui
            .immediate(EngineCommand::SetMasterMonitor {
                before: true,
                gain_db: 0.0,
                mono: false,
            })
            .unwrap();
        let after_out = render(&mut after_ui, &mut after, 20_000);
        let before_out = render(&mut before_ui, &mut before, 20_000);
        // The limiter adds lookahead delay. The dry tap is delayed by the same
        // amount; after the 12 ms monitor glide and lookahead settle they
        // match sample for sample even on this non-periodic sequence.
        let start = 4000 * 2;
        for (a, b) in after_out[start..].iter().zip(&before_out[start..]) {
            assert!((a - b).abs() < 1e-5, "{a} != {b}");
        }
        assert!(after_out[start..].iter().any(|sample| sample.abs() > 0.05));
    }

    #[test]
    fn resetting_graph_clears_delayed_dry_audition_history() {
        let limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        let frames: Arc<[StereoFrame]> = (0..4096)
            .map(|frame| {
                if frame < 1024 {
                    StereoFrame {
                        left: 0.4,
                        right: -0.2,
                    }
                } else {
                    StereoFrame::ZERO
                }
            })
            .collect::<Vec<_>>()
            .into();
        let mut graph = master_graph(
            &[limiter],
            Source::Samples {
                frames,
                start_frame: 0,
            },
        );
        for frame in 0..1024 {
            graph.render_frame(frame);
        }
        assert!(graph.master_dry_frame().left.abs() > 0.1);
        graph.reset();
        graph.render_frame(2048);
        let dry = graph.master_dry_frame();
        assert_eq!(
            (dry.left, dry.right),
            (0.0, 0.0),
            "reset must discard pre-seek audio"
        );
    }

    #[test]
    fn dry_tap_tracks_master_fader_at_the_output_frame() {
        for block_mode in [false, true] {
            let limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
            let mut graph = master_graph(&[limiter], constant_source(0.2, -0.1, 4096));
            if block_mode {
                let mut block = [StereoFrame::ZERO; 128];
                for start in (0..1024).step_by(block.len()) {
                    graph.render_block(start as u64, &mut block);
                }
                graph.set_gain(10, 0.25);
                graph.render_block(1024, &mut block);
                let dry = graph.master_dry_block(block.len())[0];
                assert!(
                    (dry.left - block[0].left).abs() < 1e-5,
                    "block dry {:?}, wet {:?}",
                    dry,
                    block[0]
                );
                let mut n = 0;
                graph.fill_ramp_curve(10, false, block.len(), || {
                    n += 1;
                    n as f32 / 128.0
                });
                let mut n = 0;
                graph.fill_ramp_curve(10, true, block.len(), || {
                    n += 1;
                    n as f32 / 128.0 - 0.5
                });
                graph.render_block(1152, &mut block);
                for (dry, wet) in graph.master_dry_block(block.len()).iter().zip(block) {
                    assert!(
                        (dry.left - wet.left).abs() < 1e-5 && (dry.right - wet.right).abs() < 1e-5,
                        "automated block dry {dry:?}, wet {wet:?}"
                    );
                }
            } else {
                for frame in 0..1024 {
                    graph.render_frame(frame);
                }
                graph.set_gain(10, 0.25);
                let wet = graph.render_frame(1024);
                let dry = graph.master_dry_frame();
                assert!(
                    (dry.left - wet.left).abs() < 1e-5,
                    "frame dry {dry:?}, wet {wet:?}"
                );
                for frame in 1025..1153 {
                    let n = (frame - 1024) as f32 / 128.0;
                    graph.set_gain(10, n);
                    graph.set_pan(10, n - 0.5);
                    let wet = graph.render_frame(frame);
                    let dry = graph.master_dry_frame();
                    assert!(
                        (dry.left - wet.left).abs() < 1e-5 && (dry.right - wet.right).abs() < 1e-5,
                        "automated frame dry {dry:?}, wet {wet:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn dry_and_wet_loudness_telemetry_allow_level_matching() {
        let mut gain = BuiltinEffect::new(BuiltinEffectKind::Utility);
        gain.utility.gain_db = 12.0;
        let graph = master_graph(&[gain], tone_source());
        let (mut controller, mut engine) = create_engine(graph);
        controller.immediate(EngineCommand::Play).unwrap();
        let _ = render(&mut controller, &mut engine, 48_000);
        let telemetry = controller.telemetry();
        let dry = telemetry.master_dry_loudness();
        let wet = telemetry.master_loudness();
        assert!(dry.integrated.is_some(), "dry meter fed: {dry:?}");
        assert!(wet.integrated.is_some(), "wet meter fed: {wet:?}");
        let delta = wet.integrated.unwrap() - dry.integrated.unwrap();
        assert!(
            (delta - 12.0).abs() < 1.2,
            "gain boosts wet by 12 LU: {delta}"
        );
        assert!(telemetry.master_dry_integrated_bits.load(Ordering::Relaxed) != 0);
    }

    #[test]
    fn wet_loudness_is_independent_of_monitor_matching() {
        for (before, mono) in [(false, false), (true, true)] {
            let mut gain = BuiltinEffect::new(BuiltinEffectKind::Utility);
            gain.utility.gain_db = 12.0;
            let (mut controller, mut engine) = create_engine(master_graph(&[gain], tone_source()));
            controller
                .immediate(EngineCommand::SetMasterMonitor {
                    before,
                    gain_db: -12.0,
                    mono,
                })
                .unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            let _ = render(&mut controller, &mut engine, 144_000);
            let telemetry = controller.telemetry();
            let wet = telemetry.master_loudness().integrated.unwrap();
            let dry = telemetry.master_dry_loudness().integrated.unwrap();
            assert!(
                ((wet - dry) - 12.0).abs() < 1.2,
                "before {before}, mono {mono}: wet {wet}, dry {dry}"
            );
        }
    }

    #[test]
    fn monitored_before_and_gain_remain_active_during_graph_swap() {
        for (before, mono) in [(true, false), (false, true)] {
            let mut gain = BuiltinEffect::new(BuiltinEffectKind::Utility);
            gain.utility.gain_db = 12.0;
            let build = || {
                master_graph(
                    std::slice::from_ref(&gain),
                    constant_source(0.1, 0.1, 24_000),
                )
            };
            let (mut controller, mut engine) = create_engine(build());
            controller.immediate(EngineCommand::Play).unwrap();
            controller
                .immediate(EngineCommand::SetMasterMonitor {
                    before,
                    gain_db: -24.0,
                    mono,
                })
                .unwrap();
            let _ = render(&mut controller, &mut engine, 12_000);
            assert!(controller.replace_graph_live(build(), 1).is_ok());
            let swapped = render(&mut controller, &mut engine, 512);
            let peak = swapped
                .iter()
                .map(|sample| sample.abs())
                .fold(0.0_f32, f32::max);
            assert!(
                peak < 0.04,
                "before {before}, mono {mono}: monitor bypassed during swap: {peak}"
            );
        }
    }

    #[test]
    fn master_correlation_reports_in_phase_and_anti_phase_signals() {
        let (mut controller, mut engine) =
            create_engine(master_graph(&[], constant_source(0.2, 0.2, 2048)));
        controller.immediate(EngineCommand::Play).unwrap();
        let _ = render(&mut controller, &mut engine, 256);
        let in_phase = controller.telemetry().master_correlation().unwrap();
        assert!(in_phase > 0.99, "in-phase correlation {in_phase}");
        let (mut controller, mut engine) =
            create_engine(master_graph(&[], constant_source(0.2, -0.2, 2048)));
        controller.immediate(EngineCommand::Play).unwrap();
        let _ = render(&mut controller, &mut engine, 256);
        let anti_phase = controller.telemetry().master_correlation().unwrap();
        assert!(anti_phase < -0.99, "anti-phase correlation {anti_phase}");
    }

    #[test]
    fn master_correlation_distinguishes_zero_from_missing_audio() {
        let frames: Arc<[StereoFrame]> = (0..256)
            .map(|n| StereoFrame {
                left: 0.2,
                right: if n % 2 == 0 { 0.2 } else { -0.2 },
            })
            .collect::<Vec<_>>()
            .into();
        let source = Source::Samples {
            frames,
            start_frame: 0,
        };
        let (mut controller, mut engine) = create_engine(master_graph(&[], source));
        assert_eq!(controller.telemetry().master_correlation(), None);
        controller.immediate(EngineCommand::Play).unwrap();
        let _ = render(&mut controller, &mut engine, 256);
        assert_eq!(controller.telemetry().master_correlation(), Some(0.0));

        for (left, right) in [(0.0, 0.0), (0.2, 0.0)] {
            let (mut controller, mut engine) =
                create_engine(master_graph(&[], constant_source(left, right, 256)));
            controller.immediate(EngineCommand::Play).unwrap();
            let _ = render(&mut controller, &mut engine, 256);
            assert_eq!(controller.telemetry().master_correlation(), None);
        }
    }

    #[test]
    fn export_path_never_applies_monitoring_comparison_or_compensation() {
        let mut gain = BuiltinEffect::new(BuiltinEffectKind::Utility);
        gain.utility.gain_db = -6.0;
        let graph = master_graph(&[gain], constant_source(0.2, -0.1, 20_000));
        let (mut controller, mut engine) = create_engine(graph);
        controller.immediate(EngineCommand::Play).unwrap();
        controller
            .immediate(EngineCommand::SetMasterMonitor {
                before: true,
                gain_db: -24.0,
                mono: true,
            })
            .unwrap();
        let mut latency = vec![0_u64; 256];
        let mut data = vec![0.0_f32; 512];
        engine.process_export_interleaved(&mut data, &mut latency, true);
        let scale = 10.0_f32.powf(-6.0 / 20.0);
        for pair in data.chunks_exact(2) {
            assert!((pair[0] - 0.2 * scale).abs() < 0.002, "left {:?}", pair);
            assert!((pair[1] - -0.1 * scale).abs() < 0.002, "right {:?}", pair);
        }
        // The live path would have applied before + mono + -24 dB.
        let live = render(&mut controller, &mut engine, 6000);
        // The transition itself glides from the exported wet level; after
        // settling the live monitor is attenuated and mono-folded.
        let tail = &live[4000 * 2..];
        let max_live = tail
            .chunks_exact(2)
            .map(|p| p[0].abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_live < 0.01,
            "monitor active live tail: max {max_live}, playing {}, monitor {:?}",
            engine.playing,
            engine.master_monitor
        );
    }
}

#[cfg(test)]
mod ownership_recovery_regression_tests {
    use super::*;
    use crate::graph::{GraphBuilder, NodeSpec};
    use crate::live_plugin::LiveMidiMessage;

    fn midi_engine() -> (Controller, RenderEngine) {
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::midi(2))
            .add_node(NodeSpec::master(9))
            .route(2, 9, 1.0);
        create_engine(builder.build().unwrap())
    }

    fn block(engine: &mut RenderEngine, now_ns: u64) -> [f32; 256] {
        let mut out = [0.0_f32; 256];
        engine.process_interleaved_at(&mut out, 2, now_ns);
        out
    }

    #[test]
    fn recovery_barrier_bypasses_a_full_command_ring_and_fences_old_live_notes() {
        let (mut ui, mut engine) = midi_engine();
        let now = live_clock_ns();
        ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
        let _ = block(&mut engine, now);
        let sender = ui.live_midi_sender();
        // A future note has already entered the pending store.
        assert!(sender.send(TimedLiveMidi {
            time_ns: now + 50_000_000,
            node: 2,
            channel: 0,
            message: LiveMidiMessage::NoteOn(67, 110),
            generation: 0,
            delivery_id: 17,
        }));
        let _ = block(&mut engine, now + 500_000);
        assert_eq!(engine.pending_len, 1);
        // A live note already in the ordinary command ring and one in the live
        // ring both belong to generation zero.
        ui.immediate(EngineCommand::LiveInputMidi {
            node: 2,
            channel: 0,
            message: LiveMidiMessage::NoteOn(60, 110),
            generation: 0,
        })
        .unwrap();
        assert!(sender.send(TimedLiveMidi {
            time_ns: now,
            node: 2,
            channel: 0,
            message: LiveMidiMessage::NoteOn(64, 110),
            generation: 0,
            delivery_id: 18,
        }));
        let mut filled = 0usize;
        while ui.immediate(EngineCommand::ResetClipMeters).is_ok() {
            filled += 1;
            assert!(filled <= COMMAND_RING_CAPACITY + 1);
        }
        assert_eq!(
            filled,
            COMMAND_RING_CAPACITY - 1,
            "ordinary command ring saturated (one slot already holds the old live note)"
        );
        assert_eq!(ui.recovery_applied(), 0);
        let barrier = ui
            .recovery_barrier(1)
            .expect("recovery barrier bypasses ring");
        let silence = ui
            .recovery_silence(2)
            .expect("recovery silence bypasses ring");
        let out = block(&mut engine, now + 1_000_000);
        assert!(
            out.iter().all(|sample| *sample == 0.0),
            "fenced generation-zero notes must not sound after recovery: {out:?}"
        );
        assert!(sender.delivery_rejections().is_rejected(17));
        assert!(sender.delivery_rejections().is_rejected(18));
        assert!(ui.recovery_applied() >= silence && barrier < silence);
        assert_eq!(ui.telemetry().queue_overflows.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn recovery_silence_bypasses_a_full_pending_store_and_clears_the_voice() {
        let (mut ui, mut engine) = midi_engine();
        let now = live_clock_ns();
        ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
        ui.immediate(EngineCommand::LiveInputMidi {
            node: 2,
            channel: 0,
            message: LiveMidiMessage::NoteOn(60, 110),
            generation: 0,
        })
        .unwrap();
        let sounding = block(&mut engine, now);
        assert!(sounding.iter().any(|sample| sample.abs() > 0.01));
        for _ in 0..MAX_PENDING_COMMANDS {
            ui.schedule(ScheduledCommand {
                at_engine_frame: 1_000_000,
                command: EngineCommand::ResetClipMeters,
            })
            .unwrap();
        }
        // One block drains the queue into the now-full pending store.
        let _ = block(&mut engine, now + 1_000_000);
        assert_eq!(
            ui.telemetry().pending_overflows.load(Ordering::Relaxed),
            0,
            "pending store is exactly full, not overflowing yet"
        );
        let barrier = ui
            .recovery_barrier(1)
            .expect("recovery barrier bypasses pending");
        let silence = ui
            .recovery_silence(2)
            .expect("recovery silence bypasses pending");
        let out = block(&mut engine, now + 2_000_000);
        assert_eq!(
            ui.telemetry().pending_overflows.load(Ordering::Relaxed),
            0,
            "recovery must not displace ordinary pending commands"
        );
        assert!(
            out.iter().all(|sample| *sample == 0.0),
            "recovery All Notes Off must silence the held voice: {out:?}"
        );
        assert!(ui.recovery_applied() >= silence && barrier < silence);
    }
}

#[cfg(test)]
mod followup_review2_engine_tests {
    use super::*;
    use crate::graph::{GraphBuilder, NodeSpec};
    use crate::live_plugin::LiveMidiMessage;

    fn engine_fixture() -> (Controller, RenderEngine) {
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::midi(2))
            .add_node(NodeSpec::master(9))
            .route(2, 9, 1.0);
        create_engine(builder.build().unwrap())
    }

    #[test]
    fn accepted_live_release_lost_to_full_pending_store_fails_closed() {
        let (mut ui, mut engine) = engine_fixture();
        let start = live_clock_ns();
        ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
        ui.immediate(EngineCommand::LiveInputMidi {
            node: 2,
            channel: 0,
            message: LiveMidiMessage::NoteOn(60, 110),
            generation: 0,
        })
        .unwrap();
        let mut sounding = [0.0_f32; 256];
        engine.process_interleaved_at(&mut sounding, 2, start);
        assert!(sounding.iter().any(|sample| sample.abs() > 0.01));
        // Fill the 1,024-entry pending store with future non-live commands.
        for _ in 0..MAX_PENDING_COMMANDS {
            ui.schedule(ScheduledCommand {
                at_engine_frame: 1_000_000,
                command: EngineCommand::ResetClipMeters,
            })
            .unwrap();
        }
        let mut drain = [0.0_f32; 256];
        engine.process_interleaved_at(&mut drain, 2, start + 1_000_000);
        assert_eq!(ui.telemetry().pending_overflows.load(Ordering::Relaxed), 0);
        let sender = ui.live_midi_sender();
        for (index, message) in [
            LiveMidiMessage::ControlChange(11, 90),
            LiveMidiMessage::ChannelPressure(65),
            LiveMidiMessage::PolyPressure(60, 65),
            LiveMidiMessage::PitchBend(10_000),
            LiveMidiMessage::Sustain(127),
        ]
        .into_iter()
        .enumerate()
        {
            let delivery_id = index as u64 + 1;
            assert!(sender.send(TimedLiveMidi {
                time_ns: start + 2_000_000,
                node: 2,
                channel: 0,
                message,
                generation: 0,
                delivery_id,
            }));
        }
        engine.process_interleaved_at(&mut sounding, 2, start + 2_500_000);
        for id in 1..=5 {
            assert!(sender.delivery_rejections().is_rejected(id));
        }
        assert!(sounding.iter().any(|sample| sample.abs() > 0.01));
        // A normal timestamped release accepted by the live ring must not be
        // silently discarded by insert_pending when the store is full.
        assert!(sender.send(TimedLiveMidi {
            time_ns: start + 2_800_000,
            node: 2,
            channel: 0,
            message: LiveMidiMessage::NoteOff(60),
            generation: 0,
            delivery_id: 0,
        }));
        let mut released = [0.0_f32; 256];
        engine.process_interleaved_at(&mut released, 2, start + 3_000_000);
        assert_eq!(ui.telemetry().pending_overflows.load(Ordering::Relaxed), 6);
        assert!(
            released.iter().all(|sample| *sample == 0.0),
            "callback pending-store loss must fail closed and release the voice"
        );
    }

    #[test]
    fn pending_capacity_boundary_keeps_live_note_pair_ordered() {
        for occupied in [MAX_PENDING_COMMANDS - 2, MAX_PENDING_COMMANDS - 1] {
            let (mut ui, mut engine) = engine_fixture();
            let start = live_clock_ns();
            ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
            for _ in 0..occupied {
                ui.schedule(ScheduledCommand {
                    at_engine_frame: 1_000_000,
                    command: EngineCommand::ResetClipMeters,
                })
                .unwrap();
            }
            let mut warm = [0.0_f32; 256];
            engine.process_interleaved_at(&mut warm, 2, start);
            assert_eq!(ui.telemetry().pending_overflows.load(Ordering::Relaxed), 0);
            let sender = ui.live_midi_sender();
            assert!(sender.send(TimedLiveMidi {
                time_ns: start + 1_000_000,
                node: 2,
                channel: 0,
                message: LiveMidiMessage::NoteOn(60, 110),
                generation: 0,
                delivery_id: 0,
            }));
            assert!(sender.send(TimedLiveMidi {
                time_ns: start + 10_000_000,
                node: 2,
                channel: 0,
                message: LiveMidiMessage::NoteOff(60),
                generation: 0,
                delivery_id: 0,
            }));
            let mut sounded = false;
            let mut final_out = [0.0_f32; 256];
            let mut now = start;
            for _ in 0..24 {
                now += 5_300_000;
                let mut out = [0.0_f32; 256];
                engine.process_interleaved_at(&mut out, 2, now);
                if out.iter().any(|sample| sample.abs() > 0.01) {
                    sounded = true;
                }
                final_out = out;
            }
            assert!(
                final_out.iter().all(|sample| *sample == 0.0),
                "occupied={occupied}: ordered pair must end silent, got {final_out:?}"
            );
            if occupied == MAX_PENDING_COMMANDS - 2 {
                assert!(
                    sounded,
                    "control pair with both slots free must sound before release"
                );
                assert_eq!(ui.telemetry().pending_overflows.load(Ordering::Relaxed), 0);
            } else {
                assert_eq!(ui.telemetry().pending_overflows.load(Ordering::Relaxed), 1);
            }
        }
    }

    #[test]
    fn scheduled_stop_cannot_leave_an_evicted_live_release_hanging() {
        let (mut ui, mut engine) = engine_fixture();
        let start = live_clock_ns();
        ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
        ui.immediate(EngineCommand::LiveInputMidi {
            node: 2,
            channel: 0,
            message: LiveMidiMessage::NoteOn(60, 110),
            generation: 0,
        })
        .unwrap();
        let mut audio = [0.0_f32; 256];
        engine.process_interleaved_at(&mut audio, 2, start);
        assert!(audio.iter().any(|sample| sample.abs() > 0.01));

        for _ in 0..MAX_PENDING_COMMANDS - 1 {
            ui.schedule(ScheduledCommand {
                at_engine_frame: 1_000_000,
                command: EngineCommand::ResetClipMeters,
            })
            .unwrap();
        }
        ui.schedule(ScheduledCommand {
            at_engine_frame: 1_000_001,
            command: EngineCommand::LiveInputMidi {
                node: 2,
                channel: 0,
                message: LiveMidiMessage::NoteOff(60),
                generation: 0,
            },
        })
        .unwrap();
        engine.process_interleaved_at(&mut audio, 2, start + 5_300_000);
        assert!(audio.iter().any(|sample| sample.abs() > 0.01));

        ui.schedule(ScheduledCommand {
            at_engine_frame: 500_000,
            command: EngineCommand::StopWithAck { ticket: 37 },
        })
        .unwrap();
        engine.process_interleaved_at(&mut audio, 2, start + 10_600_000);
        assert!(audio.iter().all(|sample| *sample == 0.0));
        assert_eq!(ui.telemetry().pending_overflows.load(Ordering::Relaxed), 1);
        assert_eq!(ui.telemetry().stop_ack.load(Ordering::Acquire), 0);
    }

    #[test]
    fn ordinary_immediate_note_pair_fails_closed_at_pending_boundary() {
        for occupied in [MAX_PENDING_COMMANDS - 2, MAX_PENDING_COMMANDS - 1] {
            let (mut ui, mut engine) = engine_fixture();
            let start = live_clock_ns();
            ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
            let mut warm = [0.0_f32; 256];
            engine.process_interleaved_at(&mut warm, 2, start);
            for _ in 0..occupied {
                ui.schedule(ScheduledCommand {
                    at_engine_frame: 1_000_000,
                    command: EngineCommand::ResetClipMeters,
                })
                .unwrap();
            }
            let mut filled = [0.0_f32; 256];
            engine.process_interleaved_at(&mut filled, 2, start + 100_000);
            assert_eq!(ui.telemetry().pending_overflows.load(Ordering::Relaxed), 0);
            ui.immediate(EngineCommand::NoteOn {
                node: 2,
                note: 60,
                velocity: 110,
            })
            .unwrap();
            ui.immediate(EngineCommand::NoteOff { node: 2, note: 60 })
                .unwrap();
            let mut now = start + 5_300_000;
            let mut sounded = false;
            for _ in 0..8 {
                let mut out = [0.0_f32; 256];
                engine.process_interleaved_at(&mut out, 2, now);
                if out.iter().any(|sample| sample.abs() > 0.01) {
                    sounded = true;
                }
                now += 5_300_000;
            }
            assert!(
                !sounded,
                "occupied={occupied}: a lost ordinary release must not leave its onset sounding"
            );
            assert_eq!(
                ui.telemetry().pending_overflows.load(Ordering::Relaxed),
                if occupied == MAX_PENDING_COMMANDS - 1 {
                    1
                } else {
                    0
                }
            );
        }
    }

    #[test]
    fn take_delivery_waits_for_dispatch_or_late_stop_eviction() {
        for evict in [false, true] {
            let (mut ui, mut engine) = engine_fixture();
            let sender = ui.live_midi_sender();
            let registry = sender.delivery_rejections();
            let start = live_clock_ns();
            let mut audio = [0.0_f32; 256];
            assert!(sender.send(TimedLiveMidi {
                time_ns: start + 5_000_000,
                node: 2,
                channel: 0,
                message: LiveMidiMessage::PitchBend(9_000),
                generation: 0,
                delivery_id: 47,
            }));
            let first = registry.track_take(47);
            assert_eq!(first.outcome(), None);
            // A later submission can execute sooner. Its completion must not
            // authorize retirement of the earlier, still evictable message.
            assert!(sender.send(TimedLiveMidi {
                time_ns: start,
                node: 2,
                channel: 0,
                message: LiveMidiMessage::ControlChange(11, 96),
                generation: 0,
                delivery_id: 52,
            }));
            let second = registry.track_take(52);
            engine.process_interleaved_at(&mut audio, 2, start);
            engine.process_interleaved_at(&mut audio, 2, start + 2_666_667);
            assert_eq!(engine.pending_len, 1);
            assert_eq!(first.outcome(), None);
            if evict {
                for _ in 0..MAX_PENDING_COMMANDS - 1 {
                    ui.schedule(ScheduledCommand {
                        at_engine_frame: 300,
                        command: EngineCommand::ResetClipMeters,
                    })
                    .unwrap();
                }
                ui.schedule(ScheduledCommand {
                    at_engine_frame: 280,
                    command: EngineCommand::Stop,
                })
                .unwrap();
            }
            engine.process_interleaved_at(&mut audio, 2, start + 5_333_333);
            assert_eq!(first.outcome(), Some(!evict));
            assert_eq!(second.outcome(), Some(true));
        }
    }

    #[test]
    fn pending_rejection_reports_every_discarded_live_delivery() {
        let (mut ui, mut engine) = engine_fixture();
        let start = live_clock_ns();
        ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
        let mut audio = [0.0_f32; 256];
        engine.process_interleaved_at(&mut audio, 2, start);
        for _ in 0..MAX_PENDING_COMMANDS - 1 {
            ui.schedule(ScheduledCommand {
                at_engine_frame: 1_000_000,
                command: EngineCommand::ResetClipMeters,
            })
            .unwrap();
        }
        engine.process_interleaved_at(&mut audio, 2, start + 100_000);
        assert_eq!(engine.pending_len, MAX_PENDING_COMMANDS - 1);
        let sender = ui.live_midi_sender();
        for (delivery_id, message) in [
            (11, LiveMidiMessage::NoteOn(60, 110)),
            (12, LiveMidiMessage::NoteOff(60)),
        ] {
            assert!(sender.send(TimedLiveMidi {
                time_ns: start + 200_000,
                node: 2,
                channel: 0,
                message,
                generation: 0,
                delivery_id,
            }));
        }
        engine.process_interleaved_at(&mut audio, 2, start + 5_300_000);
        assert!(audio.iter().all(|sample| *sample == 0.0));
        let rejections = sender.delivery_rejections();
        assert!(
            rejections.is_rejected(11),
            "the onset discarded by fail-closed cleanup must be reported"
        );
        assert!(
            rejections.is_rejected(12),
            "the release that failed admission must be reported"
        );
    }

    const BLOCK_NS: u64 = 2_666_667;

    /// Three separate instruments, so deliveries can span destinations.
    fn three_node_engine() -> (Controller, RenderEngine) {
        let mut builder = GraphBuilder::new(48_000);
        for node in 2..=4 {
            builder.add_node(NodeSpec::midi(node));
        }
        builder.add_node(NodeSpec::master(9));
        for node in 2..=4 {
            builder.route(node, 9, 1.0);
        }
        create_engine(builder.build().unwrap())
    }

    fn tagged(id: u64, node: u32, time_ns: u64, message: LiveMidiMessage) -> TimedLiveMidi {
        TimedLiveMidi {
            time_ns,
            node,
            channel: 0,
            message,
            generation: 0,
            delivery_id: id,
        }
    }

    fn fill_pending(ui: &mut Controller, count: usize, at_engine_frame: u64) {
        for _ in 0..count {
            ui.schedule(ScheduledCommand {
                at_engine_frame,
                command: EngineCommand::ResetClipMeters,
            })
            .unwrap();
        }
    }

    fn audible(audio: &[f32]) -> bool {
        audio.iter().any(|sample| sample.abs() > 0.01)
    }

    #[test]
    fn retrigger_delivery_is_admitted_whole_or_fails_closed_at_the_pending_boundary() {
        for free in 0..=2 {
            let (mut ui, mut engine) = engine_fixture();
            let sender = ui.live_midi_sender();
            let registry = sender.delivery_rejections();
            let mut now = live_clock_ns();
            let mut audio = [0.0_f32; 256];
            ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
            assert!(sender.send(tagged(4, 2, now, LiveMidiMessage::NoteOn(60, 110))));
            // Failing closed on this node discards this note and frees its
            // slot, which must not let the rest of the retrigger in.
            let future = now + 1_000_000_000;
            assert!(sender.send(tagged(5, 2, future, LiveMidiMessage::NoteOn(72, 110))));
            // A stamp plays one block later: let the held note leave the store.
            for _ in 0..2 {
                engine.process_interleaved_at(&mut audio, 2, now);
                now += BLOCK_NS;
            }
            fill_pending(&mut ui, MAX_PENDING_COMMANDS - 1 - free, 1_000_000);
            engine.process_interleaved_at(&mut audio, 2, now);
            assert!(audible(&audio), "free={free}: the held note sounds");
            assert_eq!(engine.pending_len, MAX_PENDING_COMMANDS - free);

            assert!(sender.send_group(&[
                tagged(9, 2, now, LiveMidiMessage::NoteOff(60)),
                tagged(9, 2, now, LiveMidiMessage::NoteOn(60, 110)),
            ]));
            let status = registry.track_take(9);
            assert_eq!(status.outcome(), None);
            let fits = free == 2;
            for _ in 0..4 {
                now += BLOCK_NS;
                engine.process_interleaved_at(&mut audio, 2, now);
                assert!(
                    fits || audio.iter().all(|sample| *sample == 0.0),
                    "free={free}: a rejected retrigger must neither sound nor hang"
                );
            }
            assert_eq!(audible(&audio), fits, "free={free}");
            assert_eq!(registry.is_rejected(9), !fits, "free={free}");
            assert_eq!(registry.is_rejected(5), !fits, "free={free}");
            assert!(!registry.is_rejected(4));
            assert_eq!(
                ui.telemetry().pending_overflows.load(Ordering::Relaxed),
                if fits { 0 } else { 2 }
            );
            assert_eq!(
                engine.pending_len,
                MAX_PENDING_COMMANDS - free - usize::from(!fits)
            );
            // The note discarded with a rejected retrigger is resolved too;
            // an admitted one leaves it pending after the retrigger.
            assert_eq!(status.outcome(), if fits { None } else { Some(false) });
        }
    }

    #[test]
    fn restore_delivery_without_a_release_is_dropped_whole_and_keeps_held_notes() {
        for free in [3, 4] {
            let (mut ui, mut engine) = engine_fixture();
            let sender = ui.live_midi_sender();
            let mut now = live_clock_ns();
            let mut audio = [0.0_f32; 256];
            ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
            assert!(sender.send(tagged(4, 2, now, LiveMidiMessage::NoteOn(60, 110))));
            engine.process_interleaved_at(&mut audio, 2, now);
            fill_pending(&mut ui, MAX_PENDING_COMMANDS - free, 1_000_000);
            now += BLOCK_NS;
            engine.process_interleaved_at(&mut audio, 2, now);
            let future = now + 1_000_000_000;
            assert!(sender.send_group(&[
                tagged(9, 2, future, LiveMidiMessage::PitchBend(8_192)),
                tagged(9, 2, future, LiveMidiMessage::ChannelPressure(0)),
                tagged(9, 2, future, LiveMidiMessage::ControlChange(74, 64)),
                tagged(9, 2, future, LiveMidiMessage::NoteOn(67, 110)),
            ]));
            now += BLOCK_NS;
            engine.process_interleaved_at(&mut audio, 2, now);
            assert!(audible(&audio), "free={free}: the held note keeps sounding");
            assert_eq!(sender.delivery_rejections().is_rejected(9), free == 3);
            assert_eq!(
                engine.pending_len,
                MAX_PENDING_COMMANDS - if free == 3 { 3 } else { 0 }
            );
        }
    }

    #[test]
    fn stop_eviction_removes_a_whole_delivery_across_destinations() {
        let (mut ui, mut engine) = three_node_engine();
        let sender = ui.live_midi_sender();
        let mut now = live_clock_ns();
        let mut audio = [0.0_f32; 256];
        ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
        assert!(sender.send(tagged(4, 2, now, LiveMidiMessage::NoteOn(60, 110))));
        let future = now + 10_000_000_000;
        assert!(sender.send_group(&[
            tagged(21, 2, future, LiveMidiMessage::NoteOff(60)),
            tagged(21, 3, future, LiveMidiMessage::NoteOn(64, 110)),
        ]));
        // A stamp plays one block later: let the held note leave the store.
        for _ in 0..2 {
            engine.process_interleaved_at(&mut audio, 2, now);
            now += BLOCK_NS;
        }
        fill_pending(&mut ui, MAX_PENDING_COMMANDS - 2, 100_000);
        engine.process_interleaved_at(&mut audio, 2, now);
        assert!(audible(&audio));
        assert_eq!(engine.pending_len, MAX_PENDING_COMMANDS);

        ui.schedule(ScheduledCommand {
            at_engine_frame: 90_000,
            command: EngineCommand::Stop,
        })
        .unwrap();
        now += BLOCK_NS;
        engine.process_interleaved_at(&mut audio, 2, now);
        assert!(audio.iter().all(|sample| *sample == 0.0));
        assert!(sender.delivery_rejections().is_rejected(21));
        assert_eq!(engine.pending_len, MAX_PENDING_COMMANDS - 1);
        assert!(
            engine.pending[..engine.pending_len]
                .iter()
                .flatten()
                .all(|entry| entry.delivery_id == 0 && !entry.lost_release)
        );
        assert_eq!(ui.telemetry().pending_overflows.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn failing_closed_follows_deliveries_to_every_node_that_loses_a_release() {
        let (mut ui, mut engine) = three_node_engine();
        let sender = ui.live_midi_sender();
        let mut now = live_clock_ns();
        let mut audio = [0.0_f32; 256];
        ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
        // Only node 3 sounds; its release is part of a delivery with node 2.
        assert!(sender.send(tagged(4, 3, now, LiveMidiMessage::NoteOn(64, 110))));
        let future = now + 1_000_000_000;
        for group in [
            [
                tagged(31, 2, future, LiveMidiMessage::NoteOn(60, 110)),
                tagged(31, 3, future, LiveMidiMessage::NoteOff(64)),
            ],
            [
                tagged(32, 3, future, LiveMidiMessage::NoteOn(67, 110)),
                tagged(32, 4, future, LiveMidiMessage::PitchBend(9_000)),
            ],
        ] {
            assert!(sender.send_group(&group));
        }
        assert!(sender.send(tagged(33, 4, future, LiveMidiMessage::PitchBend(9_500))));
        // A stamp plays one block later: let the held note leave the store.
        for _ in 0..2 {
            engine.process_interleaved_at(&mut audio, 2, now);
            now += BLOCK_NS;
        }
        fill_pending(&mut ui, MAX_PENDING_COMMANDS - 5, 1_000_000);
        engine.process_interleaved_at(&mut audio, 2, now);
        assert!(audible(&audio));
        assert_eq!(engine.pending_len, MAX_PENDING_COMMANDS);

        assert!(sender.send(tagged(34, 2, now, LiveMidiMessage::NoteOff(60))));
        now += BLOCK_NS;
        engine.process_interleaved_at(&mut audio, 2, now);
        assert!(
            audio.iter().all(|sample| *sample == 0.0),
            "node 3 lost its release with delivery 31 and must be silenced"
        );
        let registry = sender.delivery_rejections();
        for (id, rejected) in [(4, false), (31, true), (32, true), (33, false), (34, true)] {
            assert_eq!(registry.is_rejected(id), rejected, "delivery {id}");
        }
        assert_eq!(engine.pending_len, MAX_PENDING_COMMANDS - 4);
    }

    #[test]
    fn a_fence_rejects_a_mixed_generation_delivery_whole_in_ring_and_pending() {
        for pending in [false, true] {
            let (mut ui, mut engine) = engine_fixture();
            let sender = ui.live_midi_sender();
            let now = live_clock_ns();
            let mut audio = [0.0_f32; 256];
            ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
            engine.process_interleaved_at(&mut audio, 2, now);
            // Different stamps too: members still have to move together.
            assert!(sender.send_group(&[
                tagged(9, 2, now, LiveMidiMessage::NoteOff(60)),
                TimedLiveMidi {
                    generation: 1,
                    ..tagged(9, 2, now + 50_000_000, LiveMidiMessage::NoteOn(60, 110))
                },
            ]));
            if pending {
                engine.process_interleaved_at(&mut audio, 2, now + BLOCK_NS);
                assert_eq!(engine.pending_len, 2, "both wait for the later stamp");
            }
            ui.recovery_barrier(1).unwrap();
            for block in 2..30 {
                engine.process_interleaved_at(&mut audio, 2, now + block * BLOCK_NS);
                assert!(!audible(&audio), "pending={pending}");
                assert_eq!(engine.pending_len, 0);
            }
            assert!(sender.delivery_rejections().is_rejected(9));
        }
    }

    #[test]
    fn immediate_live_release_lost_to_full_pending_store_fails_closed() {
        for occupied in [MAX_PENDING_COMMANDS - 1, MAX_PENDING_COMMANDS] {
            let (mut ui, mut engine) = engine_fixture();
            let start = live_clock_ns();
            ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
            ui.immediate(EngineCommand::LiveInputMidi {
                node: 2,
                channel: 0,
                message: LiveMidiMessage::NoteOn(60, 110),
                generation: 0,
            })
            .unwrap();
            let mut sounding = [0.0_f32; 256];
            engine.process_interleaved_at(&mut sounding, 2, start);
            assert!(sounding.iter().any(|sample| sample.abs() > 0.01));
            for _ in 0..occupied {
                ui.schedule(ScheduledCommand {
                    at_engine_frame: 1_000_000,
                    command: EngineCommand::ResetClipMeters,
                })
                .unwrap();
            }
            let mut filled = [0.0_f32; 256];
            engine.process_interleaved_at(&mut filled, 2, start + 5_300_000);
            assert!(filled.iter().any(|sample| sample.abs() > 0.01));
            ui.immediate(EngineCommand::LiveInputMidi {
                node: 2,
                channel: 0,
                message: LiveMidiMessage::NoteOff(60),
                generation: 0,
            })
            .unwrap();
            let mut released = [0.0_f32; 256];
            engine.process_interleaved_at(&mut released, 2, start + 10_600_000);
            assert!(
                released.iter().all(|sample| *sample == 0.0),
                "occupied={occupied}: immediate lost release must silence the voice"
            );
            assert_eq!(
                ui.telemetry().pending_overflows.load(Ordering::Relaxed),
                if occupied == MAX_PENDING_COMMANDS {
                    1
                } else {
                    0
                }
            );
        }
    }

    #[test]
    fn joint_stop_ack_rejection_fails_closed_live_release() {
        let (mut ui, mut engine) = engine_fixture();
        let start = live_clock_ns();
        ui.immediate(EngineCommand::SetMonitoring(true)).unwrap();
        ui.immediate(EngineCommand::LiveInputMidi {
            node: 2,
            channel: 0,
            message: LiveMidiMessage::NoteOn(60, 110),
            generation: 0,
        })
        .unwrap();
        let mut audio = [0.0_f32; 256];
        engine.process_interleaved_at(&mut audio, 2, start);
        assert!(audio.iter().any(|sample| sample.abs() > 0.01));
        for _ in 0..MAX_PENDING_COMMANDS {
            ui.schedule(ScheduledCommand {
                at_engine_frame: 1_000_000,
                command: EngineCommand::Stop,
            })
            .unwrap();
        }
        engine.process_interleaved_at(&mut audio, 2, start + 100_000);
        assert_eq!(engine.pending_len, MAX_PENDING_COMMANDS);
        let sender = ui.live_midi_sender();
        assert!(sender.send(TimedLiveMidi {
            time_ns: start + 200_000,
            node: 2,
            channel: 0,
            message: LiveMidiMessage::NoteOff(60),
            generation: 0,
            delivery_id: 0,
        }));
        engine.process_interleaved_at(&mut audio, 2, start + 5_300_000);
        assert!(
            audio.iter().all(|sample| *sample == 0.0),
            "a live release rejected by the full pending store must fail closed: {audio:?}"
        );
        assert_eq!(ui.telemetry().pending_overflows.load(Ordering::Relaxed), 1);
        ui.schedule(ScheduledCommand {
            at_engine_frame: 1,
            command: EngineCommand::StopWithAck { ticket: 77 },
        })
        .unwrap();
        engine.process_interleaved_at(&mut audio, 2, start + 10_600_000);
        assert_eq!(
            ui.telemetry().stop_ack_rejected.load(Ordering::Acquire),
            77,
            "an unadmittable acknowledged stop must be reported"
        );
        assert_eq!(ui.telemetry().stop_ack.load(Ordering::Acquire), 0);
        assert_eq!(ui.telemetry().pending_overflows.load(Ordering::Relaxed), 2);
    }
}
