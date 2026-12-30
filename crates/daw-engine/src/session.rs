// SPDX-License-Identifier: GPL-3.0-or-later
//! Session intentions cross the control boundary as one fixed-size ring item.
//! The render thread chooses the grid line when it observes that item.
use crate::graph::{LaneClipPlacement, NodeSpec, Source, StereoFrame, deliver_live_midi};
use crate::live_plugin::LiveMidiMessage;
use crate::media::{MediaTransport, StreamedAsset};
use crate::midi_fx::{MidiFxChain, MidiFxEventBuffer};
use daw_core::{
    Clip, ClipKind, ClipLaunch, ControllerTarget, FollowStep, GroovePlan, LaunchGrid, LaunchMode,
    PitchGrooves, TempoMap, TimeSignature, clip_controller_events, groove_clip_notes,
    meter::MeterTimeline, time::TempoTimeline,
};
use std::sync::{
    Arc,
    atomic::{AtomicI64, AtomicU8, AtomicU64, Ordering},
};

mod streamed;
use streamed::StreamedLoop;
mod clock_update;
mod envelopes;
mod mix_trace;
mod performance;
pub use clock_update::SessionSceneClockUpdate;
pub use envelopes::SessionEnvelope;
pub(crate) use mix_trace::SessionMixerTraceWriter;
pub use mix_trace::{SessionMixerTrace, SessionMixerTransition};
use performance::{SessionReplay, SessionTraceWriter};
pub use performance::{
    SessionReplayCue, SessionTraceReader, SessionTransition, SessionTransitionKind,
};
#[cfg(test)]
mod performance_tests;
mod replay;
pub(crate) use envelopes::{SessionEnvelopeAction, SessionFaderValue};

/// Lane actions per launch, one per track position (the project's track limit).
pub const SESSION_TRACKS: usize = daw_core::session::MAX_TRACKS;

#[derive(Debug, Clone, Copy, Default)]
pub enum TrackLaunch {
    #[default]
    Keep,
    Stop,
    Clip(u64),
    Cancel,
}

#[derive(Clone, Copy)]
pub struct SessionLaunch {
    /// Session grid step in ticks; `0` launches on the block that carries it.
    pub grid_ticks: i64,
    pub tracks: [TrackLaunch; SESSION_TRACKS],
}

impl SessionLaunch {
    pub fn new(grid_ticks: i64) -> Self {
        Self {
            grid_ticks: grid_ticks.max(0),
            tracks: [TrackLaunch::Keep; SESSION_TRACKS],
        }
    }
}

#[derive(Debug)]
pub struct SessionClock {
    timeline: TempoTimeline,
    rate: NonZeroU32,
    meter: MeterTimeline,
}

impl SessionClock {
    pub fn new(map: &TempoMap, rate: u32) -> Result<Self, &'static str> {
        Self::with_meter(map, rate, TimeSignature::default(), &[])
    }

    /// The project clock with its meter changes, so a bar-length launch step
    /// follows 7/8 or 3/4 at the launch position.
    pub fn with_meter(
        map: &TempoMap,
        rate: u32,
        initial: TimeSignature,
        changes: &[(u32, TimeSignature)],
    ) -> Result<Self, &'static str> {
        let rate = NonZeroU32::new(rate).ok_or("invalid Session clock")?;
        TempoTimeline::new(map, rate.get())
            .map(|timeline| Self {
                timeline,
                rate,
                meter: MeterTimeline::new(initial, changes),
            })
            .map_err(|_| "invalid Session clock")
    }
    pub fn tick_at_frame(&self, frame: u64) -> i64 {
        self.tick(frame as f64).round() as i64
    }

    pub fn frame(&self, tick: i64) -> u64 {
        self.timeline.frame_at_tick(tick)
    }
    fn tick(&self, frame: f64) -> f64 {
        self.timeline.position_at_frame(frame).0
    }
    fn next_grid(&self, frame: u64, step: i64) -> i64 {
        self.timeline.next_grid(frame, step)
    }
    /// First Session grid frame strictly after the requested sample.
    /// Bar grids follow the bar ordinal through meter changes.
    pub fn recording_boundary_after(&self, frame: u64, grid: LaunchGrid) -> u64 {
        let bars = match grid {
            LaunchGrid::None => return frame.saturating_add(1),
            LaunchGrid::Bar => 1,
            LaunchGrid::TwoBars => 2,
            LaunchGrid::FourBars => 4,
            LaunchGrid::EightBars => 8,
            _ => return self.frame(self.next_grid(frame, grid.ticks(0))),
        };
        let (bar, start, _) = self
            .meter
            .bar_at_tick(self.tick(frame as f64).floor() as i64);
        if bar.is_multiple_of(bars) && self.frame(start) > frame {
            return self.frame(start);
        }
        let next = bar.saturating_sub(bar % bars).saturating_add(bars);
        self.meter
            .start_tick(next)
            .map_or(u64::MAX, |tick| self.frame(tick))
    }
    /// Bar the tick falls in, for bar-counted follow actions.
    fn bar_at_tick(&self, tick: i64) -> u64 {
        self.meter.bar_at_tick(tick.max(0)).0
    }
    /// Bar length in ticks at the tick, for bar-length launch steps.
    fn bar_ticks_at(&self, tick: i64) -> i64 {
        daw_core::meter::bar_ticks(self.meter.bar_at_tick(tick.max(0)).2)
    }
    /// Tick where `bar` starts, for a follow action's boundary.
    fn tick_at_bar(&self, bar: u64) -> Option<i64> {
        self.meter.start_tick(bar)
    }
}

#[derive(Debug, Default)]
pub struct SlotMeter {
    flags: AtomicU8,
    origin: AtomicU64,
    cycle_anchor: AtomicI64,
    activation: AtomicU64,
    watched_activation: AtomicU64,
    first_watched_change: AtomicU64,
    cycle_start: AtomicU64,
    cycle_end: AtomicU64,
}
impl SlotMeter {
    /// Realized activation and the clip's tick phase, including legato.
    /// Ordinary loop wraps keep the activation. A Repeat relaunch does not.
    pub fn overdub_state(&self) -> Option<(u64, i64)> {
        let revision = self.activation.load(Ordering::Acquire);
        let anchor = self.cycle_anchor.load(Ordering::Acquire);
        (revision.is_multiple_of(2)
            && self.state().0
            && self.activation.load(Ordering::Acquire) == revision)
            .then_some((revision, anchor))
    }

    /// Watch the first realized phase change even when several transitions
    /// occur before the control thread next observes this slot.
    pub fn watch_overdub(&self) -> Option<(u64, i64)> {
        let (revision, anchor) = self.overdub_state()?;
        self.first_watched_change.store(u64::MAX, Ordering::Relaxed);
        // A single total order makes the renderer's transition and this
        // registration race in only one direction. Either it sees the
        // watch, or its new revision is visible to the validation below.
        self.watched_activation
            .store(revision.wrapping_add(1), Ordering::SeqCst);
        (self.activation.load(Ordering::SeqCst) == revision).then_some((revision, anchor))
    }

    pub fn first_overdub_change(&self) -> Option<u64> {
        let frame = self.first_watched_change.load(Ordering::Acquire);
        (frame != u64::MAX).then_some(frame)
    }

    fn begin_activation_change(&self, frame: u64) {
        let revision = self.activation.fetch_add(1, Ordering::SeqCst);
        if self.watched_activation.load(Ordering::SeqCst) == revision.wrapping_add(1) {
            self.first_watched_change.store(frame, Ordering::Release);
        }
    }

    pub fn progress(&self, frame: u64) -> f32 {
        let start = self.cycle_start.load(Ordering::Acquire);
        let end = self.cycle_end.load(Ordering::Relaxed);
        (frame.saturating_sub(start) as f64 / end.saturating_sub(start).max(1) as f64)
            .clamp(0.0, 1.0) as f32
    }
    pub fn state(&self) -> (bool, bool, u64) {
        let flags = self.flags.load(Ordering::Acquire);
        (
            flags & 1 != 0,
            flags & 2 != 0,
            self.origin.load(Ordering::Relaxed),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Hash)]
enum VoiceMessage {
    NoteOn(u8, u8),
    NoteOff(u8),
    /// Controller lane data (CC, pitch bend, pressure).
    Midi(LiveMidiMessage),
    /// A note or expression message on its recorded member channel.
    Member(u8, LiveMidiMessage),
}

#[derive(Debug)]
struct NoteEvent {
    tick: i64,
    message: VoiceMessage,
}

impl NoteEvent {
    /// Note-offs first, then controllers, then note-ons on a shared tick.
    fn order(&self) -> u8 {
        match self.message {
            VoiceMessage::NoteOff(_) => 0,
            VoiceMessage::Midi(_) => 1,
            VoiceMessage::NoteOn(..) => 2,
            VoiceMessage::Member(_, LiveMidiMessage::NoteOff(_)) => 0,
            VoiceMessage::Member(_, LiveMidiMessage::NoteOn(..)) => 2,
            VoiceMessage::Member(_, LiveMidiMessage::PolyPressure(..)) => 3,
            VoiceMessage::Member(..) => 1,
        }
    }
}

/// The live MIDI message that carries one densified controller value.
pub fn controller_message(target: ControllerTarget, raw: u16) -> LiveMidiMessage {
    match target {
        ControllerTarget::PitchBend => LiveMidiMessage::PitchBend(raw.min(16_383)),
        ControllerTarget::ChannelPressure => LiveMidiMessage::ChannelPressure(raw.min(127) as u8),
        ControllerTarget::Cc(cc) => LiveMidiMessage::ControlChange(cc & 0x7F, raw.min(127) as u8),
    }
}

use daw_core::session_capture::CapturedAudioState;
use std::num::{NonZeroU32, NonZeroU64};

/// Maps project frames to the loop reader's clock. Resumed voices use a
/// zero-based reader so their saved phase also works when moved to frame zero.
#[derive(Clone, Copy, Debug)]
struct SessionAudioCycle {
    project_anchor: u64,
    reader_anchor: u64,
    length: NonZeroU64,
    resumed: bool,
}

impl SessionAudioCycle {
    fn reader_frame(self, frame: u64) -> u64 {
        if !self.resumed {
            return frame;
        }
        let length = self.length.get();
        let elapsed = frame.saturating_sub(self.project_anchor) % length;
        let wrap_at = length - self.reader_anchor;
        if elapsed >= wrap_at {
            elapsed - wrap_at
        } else {
            self.reader_anchor + elapsed
        }
    }
}

/// One Session clip, prepared on the control thread: its sorted MIDI events,
/// controller rest values, loop length and, for audio, its looped source.
/// A [`SessionLane`] owns the voices and their playback state.
#[derive(Debug)]
pub struct SessionVoice {
    clip: u64,
    meter: Arc<SlotMeter>,
    events: Vec<NoteEvent>,
    scale_override: Option<daw_core::ScaleDefinition>,
    /// Rest values for the controllers this clip moves, with the MIDI
    /// channel that owns them, sent on wrap and when it stops.
    resets: Vec<(u8, LiveMidiMessage)>,
    duration: i64,
    audio: Option<SessionAudio>,
    audio_cycle: Option<SessionAudioCycle>,
    /// Launch mode, quantize override, legato and follow action.
    launch: ClipLaunch,
    /// Scene row of this clip on its track, for Previous/Next/First/Last.
    slot: u32,
    /// Session scene id, for Jump to scene.
    scene: u64,
    envelopes: Vec<SessionEnvelope>,
}

#[derive(Debug)]
enum SessionAudio {
    Resident(Source),
    Streamed(Box<StreamedLoop>),
    Offline(Box<crate::OfflineLaneClip>),
}

impl SessionAudio {
    fn set_cycle(&mut self, start: u64, length: u64) {
        match self {
            Self::Resident(Source::LoopedSamples {
                start_frame,
                loop_frames,
                ..
            }) => {
                *start_frame = start;
                *loop_frames = length;
            }
            Self::Streamed(source) => source.begin_cycle(start, length),
            Self::Offline(source) => source.begin_session_loop(start, length),
            Self::Resident(_) => {}
        }
    }

    fn sample(&mut self, frame: u64, rate: u32, block: u64) -> StereoFrame {
        match self {
            Self::Resident(source) => source.sample(frame, rate),
            Self::Streamed(source) => source.sample(frame, block),
            Self::Offline(source) => source.sample_session_loop(frame),
        }
    }
}

impl SessionVoice {
    pub fn with_offline_audio(mut self, source: crate::OfflineLaneClip) -> Self {
        self.audio = Some(SessionAudio::Offline(Box::new(source)));
        self
    }

    pub fn account_windows(&self, memory: &mut crate::media::MediaMemory) {
        if let Some(SessionAudio::Streamed(voice)) = &self.audio {
            voice.account_windows(memory);
        }
    }
    pub fn new(clip: &Clip) -> Self {
        let _shared = crate::process::shared_scope();
        Self::new_grooved(clip, None, None, &TempoMap::default())
    }

    /// Like [`SessionVoice::new`], with the clip's groove applied. The swung
    /// note times are computed here, on the control thread, so the render
    /// thread only walks a sorted list. Session clips swing on their own
    /// grid (clip start = bar line of the launch quantum). `pads` is the
    /// track's drum-pad swing, built by the caller on the control thread.
    pub fn new_grooved(
        clip: &Clip,
        groove: Option<&GroovePlan>,
        pads: Option<&PitchGrooves>,
        tempo: &TempoMap,
    ) -> Self {
        let duration = clip.session_loop_ticks();
        let mut events = Vec::new();
        let mut resets: Vec<(u8, LiveMidiMessage)> = Vec::new();
        if let ClipKind::Midi(midi) = &clip.kind {
            let seed = clip
                .session_capture
                .as_ref()
                .map_or(clip.id, |capture| capture.source_clip);
            let clip_channel = midi.midi_channel.filter(|channel| *channel < 16);
            // Controller lanes are not swung. Emit them before note-owned
            // expression so same-tick unowned values apply first on every
            // playback path.
            for event in clip_controller_events(&midi.controllers, duration, false) {
                let message = controller_message(event.target, event.raw);
                events.push(NoteEvent {
                    tick: event.tick,
                    message: match event.midi_channel.or(clip_channel) {
                        Some(channel) if channel > 0 => VoiceMessage::Member(channel, message),
                        _ => VoiceMessage::Midi(message),
                    },
                });
            }
            let played =
                groove_clip_notes(&midi.notes, duration, 0, groove, pads, tempo, Some(seed));
            let reset_notes: Vec<daw_core::ClipResetNote> = played
                .iter()
                .map(|note| (note.index, note.start, note.end))
                .collect();
            for note in played {
                let expression = midi.notes[note.index].expression.as_ref();
                let channel = match expression {
                    Some(expression) => Some(
                        expression
                            .channel
                            .filter(|channel| *channel < 16)
                            .unwrap_or(0),
                    ),
                    None => clip_channel.filter(|channel| *channel > 0),
                };
                let on =
                    channel.map_or(VoiceMessage::NoteOn(note.pitch, note.velocity), |channel| {
                        VoiceMessage::Member(
                            channel,
                            LiveMidiMessage::NoteOn(note.pitch, note.velocity),
                        )
                    });
                let off = channel.map_or(VoiceMessage::NoteOff(note.pitch), |channel| {
                    VoiceMessage::Member(channel, LiveMidiMessage::NoteOff(note.pitch))
                });
                events.push(NoteEvent {
                    tick: note.start,
                    message: on,
                });
                events.push(NoteEvent {
                    tick: note.end,
                    message: off,
                });
                if let (Some(expression), Some(channel)) = (expression, channel) {
                    for (offset, value) in expression.events(note.end.saturating_sub(note.start)) {
                        use daw_core::model::NoteExpressionKind;
                        let message = match value {
                            NoteExpressionKind::Pitch(value) => LiveMidiMessage::PitchBend(value),
                            NoteExpressionKind::Pressure(value) => {
                                LiveMidiMessage::PolyPressure(note.pitch, value)
                            }
                            NoteExpressionKind::Timbre(value) => {
                                LiveMidiMessage::ControlChange(74, value)
                            }
                        };
                        events.push(NoteEvent {
                            tick: note.start.saturating_add(offset),
                            message: VoiceMessage::Member(channel, message),
                        });
                    }
                }
            }
            events.sort_by_key(|e| (e.tick, e.order()));
            resets = daw_core::clip_release_reset_events_for_notes(midi, duration, &reset_notes, 0)
                .into_iter()
                .filter_map(|event| {
                    let channel = event.midi_channel.or(clip_channel).unwrap_or(0);
                    (channel < 16).then(|| (channel, controller_message(event.target, event.raw)))
                })
                .collect();
            resets.sort_by_key(|(channel, message)| {
                let target = match message {
                    LiveMidiMessage::PitchBend(_) => 200,
                    LiveMidiMessage::ChannelPressure(_) => 201,
                    LiveMidiMessage::ControlChange(cc, _) => *cc,
                    _ => u8::MAX,
                };
                (*channel, target)
            });
        }
        Self {
            clip: clip.id,
            meter: Arc::new(SlotMeter::default()),
            events,
            scale_override: clip.scale_override,
            resets,
            duration,
            audio: None,
            audio_cycle: None,
            launch: ClipLaunch {
                clip: clip.id,
                ..ClipLaunch::default()
            },
            slot: 0,
            scene: 0,
            envelopes: Vec::new(),
        }
    }

    /// Attach the slot's launch behaviour and its Session identity: the row
    /// orders Previous/Next/First/Last, the scene id serves Jump to scene.
    pub fn with_launch(mut self, launch: ClipLaunch, slot: u32, scene: u64) -> Self {
        self.launch = ClipLaunch {
            clip: self.clip,
            ..launch
        };
        self.slot = slot;
        self.scene = scene;
        self
    }

    /// Play this clip's audio through `source`, normally a
    /// [`Source::LoopedSamples`]; its anchor and loop length are set at
    /// every cycle start.
    pub fn with_audio(mut self, source: Source) -> Self {
        self.audio = Some(SessionAudio::Resident(source));
        self
    }

    pub fn with_envelopes(mut self, envelopes: Vec<SessionEnvelope>) -> Self {
        self.envelopes = envelopes;
        self
    }

    /// Prepare a disk-backed slot on the control thread. The placement gives
    /// the initial cycle length and source edit parameters. The Session clock
    /// supplies each cycle's actual length at render time.
    pub fn with_streamed_audio(
        mut self,
        asset: &Arc<StreamedAsset>,
        transport: &MediaTransport,
        placement: LaneClipPlacement,
    ) -> std::io::Result<Self> {
        let _shared = crate::process::shared_scope();
        self.audio = Some(SessionAudio::Streamed(Box::new(StreamedLoop::new(
            asset, transport, placement,
        )?)));
        Ok(self)
    }

    pub fn clip_id(&self) -> u64 {
        self.clip
    }

    pub fn meter(&self) -> Arc<SlotMeter> {
        Arc::clone(&self.meter)
    }
}

/// Every Session clip of one track, played by a single graph node so the
/// track's instrument and effects run once and clips add no nodes. At most
/// one clip plays; a launch switches it at the quantized grid line. Audio
/// clips crossfade over [`GATE_FRAMES`]; the node gate (start and stop of the
/// whole track) also ramps over [`GATE_FRAMES`].
#[derive(Debug)]
pub struct SessionLane {
    clock: Arc<SessionClock>,
    track: usize,
    /// Sorted by clip id.
    voices: Vec<SessionVoice>,
    active: Option<usize>,
    /// (frame, tick, target): `None` target stops the track.
    pending: Option<(u64, i64, Option<usize>)>,
    /// Track gate, applied after the effects.
    envelope: u8,
    /// Incoming audio clip's crossfade gain (pre-effects).
    fade_in: u8,
    /// Audio clip still sounding after a switch or stop, with its crossfade
    /// gain, and whether that gain is falling (a switch) or held while the
    /// track gate closes (a stop).
    outgoing: Option<(usize, u8, bool)>,
    cycle_tick: i64,
    cycle_end: u64,
    next_event: usize,
    next_frame: u64,
    block: u64,
    /// Voice indices in Session row order: Previous/Next/First/Last.
    rows: Vec<u16>,
    /// Follow-action chance state; seeded per project on the control thread.
    rng: u64,
    /// Tick of the next Repeat-mode retrigger.
    repeat_next: i64,
    /// Tick where the playing clip's follow action fires (`i64::MAX` = none).
    follow_at: i64,
    launch_anchor: i64,
    /// Boundary already processed by the graph before it applies automation.
    prepared_frame: Option<u64>,
    curve_owner: Option<usize>,
    curve_next: u64,
    trace: Option<SessionTraceWriter>,
    midi_history: bool,
    replay: Option<SessionReplay>,
    replay_source_clip: u64,
}

/// Length of every Session gain ramp.
pub const GATE_FRAMES: u8 = 128;

impl SessionLane {
    pub(crate) fn offline_media(&self) -> impl Iterator<Item = &crate::OfflineLaneClip> {
        self.voices.iter().filter_map(|voice| match &voice.audio {
            Some(SessionAudio::Offline(source)) => Some(source.as_ref()),
            _ => None,
        })
    }

    pub(crate) fn has_blocking_media(&self) -> bool {
        self.voices.iter().any(|voice| {
            matches!(&voice.audio, Some(SessionAudio::Resident(source)) if source.has_blocking_media())
        })
    }

    pub(crate) fn app_work(&self, work: &mut Vec<crate::graph::shared::AppWorkItem>) {
        work.extend(self.voices.iter().filter_map(|voice| match &voice.audio {
            Some(SessionAudio::Streamed(audio)) => Some(audio.app_work()),
            _ => None,
        }));
    }

    /// `active` names the clip already playing (by id) and the frame it
    /// started from; used when a graph is rebuilt during a performance.
    pub fn new(
        clock: Arc<SessionClock>,
        track: usize,
        mut voices: Vec<SessionVoice>,
        active: Option<(u64, u64)>,
    ) -> Self {
        voices.sort_by_key(|v| v.clip);
        let index =
            active.and_then(|(clip, _)| voices.binary_search_by_key(&clip, |v| v.clip).ok());
        let origin = active.map_or(0, |(_, origin)| origin);
        let cycle_tick = clock.tick(origin as f64).round() as i64;
        for (i, voice) in voices.iter().enumerate() {
            let on = Some(i) == index;
            voice.meter.flags.store(u8::from(on), Ordering::Relaxed);
            voice
                .meter
                .origin
                .store(if on { origin } else { 0 }, Ordering::Relaxed);
            if on {
                voice
                    .meter
                    .cycle_anchor
                    .store(cycle_tick, Ordering::Relaxed);
            }
        }
        let mut rows: Vec<u16> = (0..voices.len() as u16).collect();
        rows.sort_by_key(|&index| {
            let voice = &voices[usize::from(index)];
            (voice.slot, voice.clip)
        });
        Self {
            clock,
            track,
            voices,
            active: index,
            pending: None,
            envelope: 0,
            fade_in: GATE_FRAMES,
            outgoing: None,
            cycle_tick,
            cycle_end: 0,
            next_event: 0,
            next_frame: u64::MAX,
            block: 0,
            rows,
            rng: 1,
            repeat_next: i64::MAX,
            follow_at: i64::MAX,
            launch_anchor: cycle_tick,
            prepared_frame: None,
            curve_owner: None,
            curve_next: u64::MAX,
            trace: None,
            midi_history: false,
            replay: None,
            replay_source_clip: 0,
        }
    }

    /// Seed the follow-action chance with the project's saved seed. The track
    /// index decorrelates tracks that share one project seed. Control thread.
    pub fn with_follow_seed(mut self, seed: u64) -> Self {
        self.rng = (seed ^ (self.track as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)) | 1;
        self
    }

    pub fn with_performance_replay(mut self, cues: Vec<SessionReplayCue>) -> Self {
        for cue in &cues {
            if let Some(state) = cue.opening_audio
                && let Some(clip) = cue.clip
                && let Ok(index) = self.voices.binary_search_by_key(&clip, |voice| voice.clip)
                && let Some(SessionAudio::Streamed(source)) = &mut self.voices[index].audio
            {
                let (position, length) = state.playback_position(self.clock.rate.get());
                source.prime_at(position, length);
            }
        }
        self.replay = Some(SessionReplay::new(cues));
        self
    }

    pub(crate) fn suppresses_arrangement_audio(&self) -> bool {
        self.replay.is_some() && (self.active.is_some() || self.outgoing.is_some())
    }

    /// Structural identity of this lane for state-preserving live swaps:
    /// track position, tempo clock and every clip's prepared content. Two
    /// lanes with the same key play identically from the same state.
    pub fn content_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.track.hash(&mut h);
        if let Some(replay) = &self.replay {
            replay.cues.hash(&mut h);
        }
        self.clock.timeline.hash(&mut h);
        for voice in &self.voices {
            voice.clip.hash(&mut h);
            voice.duration.hash(&mut h);
            voice
                .scale_override
                .map(|scale| (scale.root.semitone(), scale.mode as u8))
                .hash(&mut h);
            for event in &voice.events {
                event.tick.hash(&mut h);
                event.message.hash(&mut h);
            }
            voice.resets.hash(&mut h);
            voice.slot.hash(&mut h);
            voice.scene.hash(&mut h);
            voice.launch.hash(&mut h);
            for envelope in &voice.envelopes {
                envelope.hash(&mut h);
            }
            match &voice.audio {
                Some(SessionAudio::Resident(Source::LoopedSamples {
                    frames,
                    source_offset_frames,
                    gain,
                    fade_in_frames,
                    fade_out_frames,
                    play,
                    ..
                })) => {
                    1_u8.hash(&mut h);
                    (frames.as_ptr() as usize).hash(&mut h);
                    frames.len().hash(&mut h);
                    source_offset_frames.hash(&mut h);
                    gain.to_bits().hash(&mut h);
                    fade_in_frames.hash(&mut h);
                    fade_out_frames.hash(&mut h);
                    play.reversed.hash(&mut h);
                    play.rate.to_bits().hash(&mut h);
                }
                Some(SessionAudio::Streamed(source)) => {
                    2_u8.hash(&mut h);
                    source.hash_content(&mut h);
                }
                _ => 0_u8.hash(&mut h),
            }
        }
        h.finish()
    }

    /// Continue `old`'s performance in this structurally identical lane
    /// (same [`Self::content_key`]) at a live swap: the playing clip, its
    /// loop position, a pending launch and the gain ramps carry over, and
    /// this lane's meters take over the old meters' readings. Audio thread;
    /// no allocation.
    pub(crate) fn take_state_from(&mut self, old: &mut SessionLane) {
        if old.voices.len() != self.voices.len() {
            return;
        }
        self.active = old.active;
        self.pending = old.pending;
        self.envelope = old.envelope;
        self.fade_in = old.fade_in;
        self.outgoing = old.outgoing;
        self.cycle_tick = old.cycle_tick;
        self.cycle_end = old.cycle_end;
        self.next_event = old.next_event;
        self.next_frame = old.next_frame;
        self.block = old.block;
        self.rng = old.rng;
        self.midi_history = old.midi_history;
        self.repeat_next = old.repeat_next;
        self.follow_at = old.follow_at;
        if let (Some(next), Some(old)) = (&mut self.replay, &mut old.replay) {
            next.take_position_from(old);
        }
        self.replay_source_clip = old.replay_source_clip;
        self.launch_anchor = old.launch_anchor;
        self.prepared_frame = None;
        self.curve_owner = None;
        self.curve_next = 0;
        for (new, old) in self.voices.iter_mut().zip(&mut old.voices) {
            new.audio_cycle = old.audio_cycle;
            match (&mut new.audio, &mut old.audio) {
                (
                    Some(SessionAudio::Resident(Source::LoopedSamples {
                        start_frame,
                        loop_frames,
                        ..
                    })),
                    Some(SessionAudio::Resident(Source::LoopedSamples {
                        start_frame: old_start,
                        loop_frames: old_loop,
                        ..
                    })),
                ) => {
                    *start_frame = *old_start;
                    *loop_frames = *old_loop;
                }
                (Some(SessionAudio::Streamed(new)), Some(SessionAudio::Streamed(old))) => {
                    // The running ring and cursor move together. The unused
                    // replacement goes back with the retiring graph.
                    std::mem::swap(new, old);
                }
                _ => {}
            }
            for (to, from) in [
                (&new.meter.origin, &old.meter.origin),
                (&new.meter.cycle_start, &old.meter.cycle_start),
                (&new.meter.cycle_end, &old.meter.cycle_end),
            ] {
                to.store(from.load(Ordering::Relaxed), Ordering::Relaxed);
            }
            new.meter
                .flags
                .store(old.meter.flags.load(Ordering::Acquire), Ordering::Release);
        }
    }

    /// Track position this lane answers to in a [`SessionLaunch`].
    pub fn track(&self) -> usize {
        self.track
    }

    pub fn clip_count(&self) -> usize {
        self.voices.len()
    }

    /// Meter of every clip, by clip id.
    pub fn meters(&self) -> impl Iterator<Item = (u64, Arc<SlotMeter>)> + '_ {
        self.voices.iter().map(|v| (v.clip, v.meter()))
    }

    /// The clip id that is playing now (render-thread state; tests).
    pub fn active_clip(&self) -> Option<u64> {
        self.active.map(|i| self.voices[i].clip)
    }

    /// Only interactive Session graphs preallocate a trace channel. One
    /// lane owns one producer, including under node-parallel rendering.
    pub fn enable_performance_trace(&mut self) -> SessionTraceReader {
        let (writer, reader) = SessionTraceWriter::channel();
        self.trace = Some(writer);
        reader
    }

    pub(crate) fn set_performance_trace(&mut self, frame: u64, enabled: bool) {
        let tick = self.clock.tick(frame as f64).round() as i64;
        let mut state = self.performance_transition(frame, tick, SessionTransitionKind::Initial);
        state.opening_audio = self
            .active
            .and_then(|index| self.opening_audio_state(index, frame, self.fade_in, false));
        let outgoing = self.outgoing.and_then(|(index, gain, falling)| {
            self.opening_audio_state(index, frame, gain, falling)
                .map(|audio| SessionTransition {
                    clip: Some(self.voices[index].clip),
                    kind: SessionTransitionKind::OpeningTail,
                    opening_audio: Some(audio),
                    anchor_tick: tick,
                    launch_tick: tick,
                    ..state
                })
        });
        if let Some(trace) = &mut self.trace {
            if enabled {
                trace.start(state);
                if let Some(outgoing) = outgoing {
                    trace.publish(outgoing);
                }
            } else {
                trace.stop();
            }
        }
    }

    pub(crate) fn has_midi_history(&self) -> bool {
        self.midi_history
    }

    pub(crate) fn has_audio_history(&self) -> bool {
        self.voices.iter().any(|voice| voice.audio_cycle.is_some())
    }

    fn opening_audio_state(
        &self,
        index: usize,
        frame: u64,
        voice_gain: u8,
        falling: bool,
    ) -> Option<CapturedAudioState> {
        let cycle = self.voices[index].audio_cycle?;
        Some(CapturedAudioState {
            sample_rate: self.clock.rate,
            position: cycle
                .reader_frame(frame)
                .saturating_sub(cycle.reader_anchor)
                % cycle.length.get(),
            loop_frames: cycle.length,
            frames_to_wrap: self.cycle_end.saturating_sub(frame),
            voice_gain,
            track_gate: self.envelope,
            falling,
        })
    }

    fn performance_transition(
        &self,
        frame: u64,
        tick: i64,
        kind: SessionTransitionKind,
    ) -> SessionTransition {
        SessionTransition {
            frame,
            tick,
            clip: self.active_clip(),
            anchor_tick: self.cycle_tick,
            launch_tick: self.launch_anchor,
            kind,
            opening_audio: None,
        }
    }

    fn trace_transition(&mut self, frame: u64, tick: i64, kind: SessionTransitionKind) {
        let state = self.performance_transition(frame, tick, kind);
        if let Some(trace) = &mut self.trace {
            trace.publish(state);
        }
    }

    pub(crate) fn replace_scene_clock(&mut self, clock: Arc<SessionClock>) -> Arc<SessionClock> {
        let old = std::mem::replace(&mut self.clock, clock);
        if let Some(index) = self.active {
            self.cycle_end = self
                .clock
                .frame(self.cycle_tick.saturating_add(self.voices[index].duration));
            self.update_next_event(index);
        }
        if let Some((frame, tick, _)) = &mut self.pending {
            *frame = self.clock.frame(*tick);
        }
        self.curve_next = 0;
        old
    }

    pub(crate) fn queue(&mut self, launch: &SessionLaunch, now: u64) {
        self.queue_at(launch, now, None);
    }

    pub(crate) fn queue_at(&mut self, launch: &SessionLaunch, now: u64, exact_tick: Option<i64>) {
        if self.replay.is_some() {
            return;
        }
        let Some(action) = launch.tracks.get(self.track) else {
            return;
        };
        let mut target = match *action {
            TrackLaunch::Keep => return,
            TrackLaunch::Stop => Some(None),
            // An id this lane does not hold addresses no clip: stop.
            TrackLaunch::Clip(id) => Some(self.voices.binary_search_by_key(&id, |v| v.clip).ok()),
            TrackLaunch::Cancel => None,
        };
        // A second press on the playing clip stops a Toggle. Trigger, Repeat
        // and Gate relaunch it from the clip top; a Gate release arrives as a
        // track stop from the UI.
        if let Some(Some(index)) = target
            && self.active == Some(index)
            && self.voices[index].launch.mode == LaunchMode::Toggle
        {
            target = Some(None);
        }
        if target == Some(None) && self.active.is_none() {
            // Nothing is playing on this lane: nothing to stop.
            target = None;
        }
        // A clip launches on its own quantize override; a stop uses the
        // Session grid.
        let step = match target {
            Some(Some(index)) => {
                let tick = self.clock.tick(now as f64).round() as i64;
                self.voices[index]
                    .launch
                    .quantize
                    .ticks(launch.grid_ticks.max(0), self.clock.bar_ticks_at(tick))
            }
            _ => launch.grid_ticks.max(0),
        };
        let previous = self.pending.and_then(|(_, _, target)| target);
        self.pending = target.map(|target| {
            if let Some(tick) = exact_tick {
                (now, tick, target)
            } else if step <= 0 {
                // No wait: apply on the block that carries the launch.
                (now, self.clock.tick(now as f64).round() as i64, target)
            } else {
                let tick = self.clock.next_grid(now, step);
                (self.clock.frame(tick), tick, target)
            }
        });
        if let Some((at, tick, Some(index))) = self.pending
            && !self
                .outgoing
                .is_some_and(|(outgoing, _, _)| outgoing == index)
        {
            let voice = &mut self.voices[index];
            if let Some(SessionAudio::Streamed(source)) = &mut voice.audio {
                let end = self.clock.frame(tick.saturating_add(voice.duration));
                source.prime(end.saturating_sub(at).max(1));
            }
        }
        self.publish(previous);
        self.publish(self.active);
        self.publish(self.pending.and_then(|(_, _, target)| target));
    }

    /// Store one clip's meter flags: playing (bit 0), launch pending (bit 1).
    fn publish(&self, index: Option<usize>) {
        let Some(index) = index else {
            return;
        };
        let pending = self
            .pending
            .is_some_and(|(_, _, target)| target == Some(index) || self.active == Some(index));
        self.voices[index].meter.flags.store(
            u8::from(self.active == Some(index)) | (u8::from(pending) << 1),
            Ordering::Release,
        );
    }

    fn update_next_event(&mut self, index: usize) {
        let voice = &self.voices[index];
        self.next_frame = voice.events.get(self.next_event).map_or(u64::MAX, |e| {
            self.clock.frame(self.cycle_tick.saturating_add(e.tick))
        });
    }

    fn begin_cycle(&mut self, index: usize, frame: u64) {
        self.begin_cycle_from(index, frame, 0);
    }

    /// Start a clip's pass at `frame`. `skip_ticks` starts the pass part way
    /// in, at the play position the previously playing clip reached (legato):
    /// its notes before that position are skipped and its loop anchor moves
    /// into the past, so resident audio resumes at the same offset.
    fn begin_cycle_from(&mut self, index: usize, frame: u64, skip_ticks: i64) {
        let voice = &mut self.voices[index];
        self.cycle_end = self
            .clock
            .frame(self.cycle_tick.saturating_add(voice.duration))
            .max(frame.saturating_add(1));
        let offset_frames = if skip_ticks > 0 {
            self.clock
                .frame(self.cycle_tick.saturating_add(skip_ticks))
                .saturating_sub(frame)
        } else {
            0
        };
        if let Some(audio) = &mut voice.audio {
            // Session streaming starts each ordinary pass at its own origin.
            let start = if matches!(audio, SessionAudio::Resident(_)) {
                frame.saturating_sub(offset_frames)
            } else {
                frame
            };
            let length = NonZeroU64::new(self.cycle_end.saturating_sub(start).max(1)).unwrap();
            audio.set_cycle(start, length.get());
            voice.audio_cycle = Some(SessionAudioCycle {
                project_anchor: start,
                reader_anchor: start,
                length,
                resumed: false,
            });
        }
        voice
            .meter
            .cycle_end
            .store(self.cycle_end, Ordering::Relaxed);
        voice
            .meter
            .cycle_anchor
            .store(self.cycle_tick, Ordering::Release);
        voice.meter.cycle_start.store(frame, Ordering::Release);
        self.next_event = if skip_ticks > 0 {
            voice
                .events
                .partition_point(|event| event.tick < skip_ticks)
        } else {
            0
        };
        self.update_next_event(index);
    }

    /// Next chance value of the lane's xorshift state. Allocation-free; the
    /// seed is the project's saved follow seed, so a performance repeats.
    fn next_random(&mut self) -> u64 {
        let mut x = self.rng | 1;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x
    }

    /// Start `target` at the launch point `at`/`tick`, releasing and
    /// crossfading the clip that was playing. `legato_ok` is false for follow
    /// actions, which always start at the clip top.
    #[allow(clippy::too_many_arguments)]
    fn apply_target(
        &mut self,
        at: u64,
        tick: i64,
        target: Option<usize>,
        legato_ok: bool,
        frame: u64,
        rate: u32,
        source: &mut Source,
        effects: &mut crate::effects::EffectRack,
        midi_fx: &mut Option<Box<MidiFxChain>>,
    ) {
        let previous = self.active;
        let changed = [previous, target.filter(|&index| Some(index) != previous)];
        for index in changed.into_iter().flatten() {
            self.voices[index].meter.begin_activation_change(frame);
        }
        let legato_anchor = previous.map(|_| self.cycle_tick);
        if let Some(old) = previous {
            self.release(old, frame, rate, source, effects, midi_fx);
            if self.voices[old].audio.is_some() {
                // A switch crossfades; a stop holds the clip while the
                // track gate closes.
                self.outgoing = Some((old, self.fade_in, target.is_some()));
            }
        }
        self.active = target;
        if let Some(new) = target {
            if self.outgoing.is_some_and(|(index, _, _)| index == new) {
                // Relaunching a clip that is still fading out: its loop
                // anchor moves, so it cannot also play its tail.
                self.outgoing = None;
            }
            let duration = self.voices[new].duration;
            let skip = legato_anchor
                .filter(|_| legato_ok && self.voices[new].launch.legato)
                .map_or(0, |anchor| (tick - anchor).max(0))
                .min(duration.saturating_sub(1));
            self.cycle_tick = if skip > 0 { tick - skip } else { tick };
            self.launch_anchor = tick;
            self.cycle_end = 0;
            self.voices[new].meter.origin.store(at, Ordering::Relaxed);
            // Fade in only against a clip that is still sounding; from
            // silence the track gate makes the ramp.
            self.fade_in = if self.outgoing.is_some() {
                0
            } else {
                GATE_FRAMES
            };
            if let Some((_, _, falling)) = &mut self.outgoing {
                *falling = true;
            }
            self.begin_cycle_from(new, frame, skip);
            self.schedule_repeat(new);
            self.schedule_follow(new);
        } else {
            self.repeat_next = i64::MAX;
            self.follow_at = i64::MAX;
        }
        self.publish(previous);
        self.publish(target);
        for index in changed.into_iter().flatten() {
            self.voices[index]
                .meter
                .activation
                .fetch_add(1, Ordering::Release);
        }
    }

    /// Repeat mode restarts its clip on every rate step: the next retrigger
    /// tick, counted from the clip's loop anchor.
    fn schedule_repeat(&mut self, index: usize) {
        self.repeat_next = if self.voices[index].launch.mode == LaunchMode::Repeat {
            let step = self.voices[index]
                .launch
                .repeat
                .ticks(self.clock.bar_ticks_at(self.cycle_tick))
                .max(1);
            self.cycle_tick.saturating_add(step)
        } else {
            i64::MAX
        };
    }

    fn repeat_due(&self, frame: u64) -> bool {
        self.repeat_next != i64::MAX && frame >= self.clock.frame(self.repeat_next)
    }

    /// Schedule the playing clip's follow boundary from its launch anchor:
    /// `Linked` fires one clip length later, `N bars` at the bar line N bars
    /// on. Computed once per launch; the per-frame test is a comparison.
    fn schedule_follow(&mut self, index: usize) {
        let Some(follow) = self.voices[index].launch.follow else {
            self.follow_at = i64::MAX;
            return;
        };
        self.follow_at = match follow.bars() {
            None => self.cycle_tick.saturating_add(self.voices[index].duration),
            Some(bars) => {
                let bar = self
                    .clock
                    .bar_at_tick(self.cycle_tick)
                    .saturating_add(u64::from(bars));
                self.clock.tick_at_bar(bar).unwrap_or(i64::MAX)
            }
        };
    }

    /// True when the summary frame reaches the follow boundary.
    fn follow_due(&self, frame: u64) -> bool {
        self.follow_at != i64::MAX && frame >= self.clock.frame(self.follow_at)
    }

    /// Take the follow action at this loop boundary, which becomes the next
    /// clip's anchor: `a` with the saved chance, otherwise `b`. Render
    /// thread; no allocation.
    #[allow(clippy::too_many_arguments)]
    fn apply_follow(
        &mut self,
        anchor_tick: i64,
        frame: u64,
        rate: u32,
        source: &mut Source,
        effects: &mut crate::effects::EffectRack,
        midi_fx: &mut Option<Box<MidiFxChain>>,
    ) {
        let Some(index) = self.active else {
            return;
        };
        let Some(follow) = self.voices[index].launch.follow else {
            return;
        };
        let step = if u16::from(follow.chance.min(100)) > (self.next_random() % 100) as u16 {
            follow.a
        } else {
            follow.b
        };
        let target = match step {
            FollowStep::Stop => None,
            FollowStep::Again => Some(index),
            FollowStep::Previous => self.row_neighbour(index, false),
            FollowStep::Next => self.row_neighbour(index, true),
            FollowStep::First => self.rows.first().map(|&row| usize::from(row)),
            FollowStep::Last => self.rows.last().map(|&row| usize::from(row)),
            FollowStep::Any => self.random_row(None),
            FollowStep::Other => self.random_row(Some(index)),
            FollowStep::JumpToScene(scene) => {
                self.voices.iter().position(|voice| voice.scene == scene)
            }
        };
        self.apply_target(
            frame,
            anchor_tick,
            target,
            false,
            frame,
            rate,
            source,
            effects,
            midi_fx,
        );
        self.trace_transition(frame, anchor_tick, SessionTransitionKind::Follow);
    }

    /// The clip in the previous or next Session row of this track, wrapping.
    fn row_neighbour(&self, index: usize, forward: bool) -> Option<usize> {
        let position = self
            .rows
            .iter()
            .position(|&row| usize::from(row) == index)?;
        let len = self.rows.len();
        let next = if forward {
            (position + 1) % len
        } else {
            (position + len - 1) % len
        };
        Some(usize::from(self.rows[next]))
    }

    /// A row chosen by the lane's chance state, optionally excluding one.
    fn random_row(&mut self, exclude: Option<usize>) -> Option<usize> {
        let candidates = self.rows.len()
            - usize::from(
                exclude.is_some_and(|index| self.rows.iter().any(|&row| usize::from(row) == index)),
            );
        if candidates == 0 {
            return None;
        }
        let mut pick = (self.next_random() % candidates as u64) as usize;
        for &row in &self.rows {
            let index = usize::from(row);
            if Some(index) == exclude {
                continue;
            }
            if pick == 0 {
                return Some(index);
            }
            pick -= 1;
        }
        None
    }

    fn emit_due(
        &mut self,
        index: usize,
        frame: u64,
        rate: u32,
        source: &mut Source,
        effects: &mut crate::effects::EffectRack,
        midi_fx: &mut Option<Box<MidiFxChain>>,
    ) {
        while self.next_frame <= frame {
            let Some(event) = self.voices[index].events.get(self.next_event) else {
                break;
            };
            self.midi_history = true;
            match event.message {
                VoiceMessage::NoteOn(pitch, velocity) => {
                    emit_midi_scaled(
                        midi_fx,
                        frame,
                        LiveMidiMessage::NoteOn(pitch, velocity),
                        source,
                        effects,
                        rate,
                        MidiDelivery {
                            scale: self.voices[index].scale_override,
                            channel: 0,
                        },
                    );
                }
                VoiceMessage::NoteOff(pitch) => {
                    emit_midi(
                        midi_fx,
                        frame,
                        LiveMidiMessage::NoteOff(pitch),
                        source,
                        effects,
                        rate,
                    );
                }
                VoiceMessage::Midi(message) => {
                    emit_midi(midi_fx, frame, message, source, effects, rate);
                }
                VoiceMessage::Member(channel, message) => {
                    emit_midi_scaled(
                        midi_fx,
                        frame,
                        message,
                        source,
                        effects,
                        rate,
                        MidiDelivery {
                            scale: self.voices[index].scale_override,
                            channel,
                        },
                    );
                }
            }
            self.next_event += 1;
            self.update_next_event(index);
        }
    }

    /// Return the controllers this clip moved to rest on their owning
    /// channel. Raw-MIDI workers do not derive controller resets from Panic.
    fn release_controllers(
        &self,
        index: usize,
        frame: u64,
        rate: u32,
        source: &mut Source,
        effects: &mut crate::effects::EffectRack,
        midi_fx: &mut Option<Box<MidiFxChain>>,
    ) {
        for &(channel, message) in &self.voices[index].resets {
            emit_midi_scaled(
                midi_fx,
                frame,
                message,
                source,
                effects,
                rate,
                MidiDelivery {
                    scale: None,
                    channel,
                },
            );
        }
    }

    /// Silence the instrument and return the controllers the clip moved.
    fn release(
        &self,
        index: usize,
        frame: u64,
        rate: u32,
        source: &mut Source,
        effects: &mut crate::effects::EffectRack,
        midi_fx: &mut Option<Box<MidiFxChain>>,
    ) {
        source.all_notes_off();
        effects.all_notes_off();
        emit_midi(
            midi_fx,
            frame,
            LiveMidiMessage::Panic,
            source,
            effects,
            rate,
        );
        self.release_controllers(index, frame, rate, source, effects, midi_fx);
    }

    pub(crate) fn prepare_events(
        &mut self,
        frame: u64,
        rate: u32,
        source: &mut Source,
        effects: &mut crate::effects::EffectRack,
        midi_fx: &mut Option<Box<MidiFxChain>>,
        defer_midi: bool,
    ) {
        if self.replay.is_some() {
            self.prepare_replay(frame, rate, source, effects, midi_fx);
        }
        if let Some((at, tick, target)) = self.pending
            && frame >= at
        {
            self.pending = None;
            self.apply_target(
                at, tick, target, true, frame, rate, source, effects, midi_fx,
            );
            self.trace_transition(
                frame,
                tick,
                if target.is_some() {
                    SessionTransitionKind::Launch
                } else {
                    SessionTransitionKind::Stop
                },
            );
        }
        if let Some(index) = self.active {
            if self.cycle_end == 0 {
                self.begin_cycle(index, frame);
                self.schedule_repeat(index);
            }
            // A follow action fires at its own boundary, which may fall part
            // way through a pass longer than the follow interval.
            let followed = self.replay.is_none() && self.follow_due(frame);
            if !defer_midi || followed || frame >= self.cycle_end || self.repeat_due(frame) {
                self.emit_due(index, frame, rate, source, effects, midi_fx);
            }
            if followed {
                let at = self.follow_at;
                self.apply_follow(at, frame, rate, source, effects, midi_fx);
            }
        }
        if let Some(index) = self.active {
            let wrapped = self.cycle_end != 0 && frame >= self.cycle_end;
            let repeated = self.replay.is_none() && self.repeat_due(frame);
            if wrapped || repeated {
                // Repeat cuts the pass short at its rate step; a plain loop
                // continues from its own anchor.
                let anchor = if repeated {
                    self.repeat_next
                } else {
                    self.cycle_tick.saturating_add(self.voices[index].duration)
                };
                if repeated {
                    self.voices[index].meter.begin_activation_change(frame);
                    self.release(index, frame, rate, source, effects, midi_fx);
                } else {
                    // Ordinary wraps never enter `release`, so reset moved
                    // controllers before restarting the event cursor.
                    self.release_controllers(index, frame, rate, source, effects, midi_fx);
                }
                self.cycle_tick = anchor;
                self.begin_cycle(index, frame);
                self.schedule_repeat(index);
                if !defer_midi {
                    self.emit_due(index, frame, rate, source, effects, midi_fx);
                }
                if repeated {
                    self.voices[index]
                        .meter
                        .activation
                        .fetch_add(1, Ordering::Release);
                    self.trace_transition(frame, anchor, SessionTransitionKind::Repeat);
                }
            }
        }
    }

    pub(crate) fn envelope_capacity(&self) -> usize {
        self.voices
            .iter()
            .map(|voice| voice.envelopes.len())
            .max()
            .unwrap_or(0)
            * 3
    }

    pub(crate) fn envelope_boundary(&self) -> u64 {
        self.transition_boundary().min(self.curve_next)
    }

    pub(crate) fn next_event_frame(&self) -> u64 {
        let note = if self.active.is_some() {
            self.next_frame
        } else {
            u64::MAX
        };
        self.transition_boundary().min(note)
    }

    pub(crate) fn has_replay(&self) -> bool {
        self.replay.is_some()
    }

    fn transition_boundary(&self) -> u64 {
        let tick_frame = |tick| {
            if tick == i64::MAX {
                u64::MAX
            } else {
                self.clock.frame(tick)
            }
        };
        let active = self.active.is_some();
        let cycle = if active { self.cycle_end } else { u64::MAX };
        cycle
            .min(self.pending.map_or(u64::MAX, |(frame, _, _)| frame))
            .min(tick_frame(self.follow_at))
            .min(tick_frame(self.repeat_next))
            .min(
                self.replay
                    .as_ref()
                    .map_or(u64::MAX, SessionReplay::next_frame),
            )
    }

    pub(crate) fn restore_envelopes(
        &mut self,
        frame: u64,
        actions: &mut Vec<SessionEnvelopeAction>,
    ) {
        self.prepared_frame = Some(frame);
        if self.curve_owner != self.active {
            if let Some(previous) = self.curve_owner {
                actions.extend(
                    self.voices[previous]
                        .envelopes
                        .iter()
                        .map(SessionEnvelope::reset),
                );
            }
            self.curve_owner = self.active;
        }
    }

    pub(crate) fn chase_envelopes(&mut self, frame: u64, actions: &mut Vec<SessionEnvelopeAction>) {
        self.curve_next = u64::MAX;
        if let Some(voice) = self.active.map(|index| &self.voices[index]) {
            for curve in &voice.envelopes {
                let cut = curve.chase(
                    frame,
                    &self.clock,
                    self.cycle_tick,
                    self.launch_anchor,
                    voice.duration,
                    |action| {
                        actions.push(action);
                    },
                );
                self.curve_next = self.curve_next.min(cut);
            }
        }
    }

    /// Render the track's clip and gate. Enveloped lanes prepare the first
    /// frame of a block before the engine applies new curve commands.
    pub(crate) fn advance(
        &mut self,
        frame: u64,
        rate: u32,
        source: &mut Source,
        effects: &mut crate::effects::EffectRack,
        midi_fx: &mut Option<Box<MidiFxChain>>,
    ) -> (f32, StereoFrame) {
        if self.prepared_frame.take() == Some(frame) {
            if let Some(index) = self.active {
                self.emit_due(index, frame, rate, source, effects, midi_fx);
            }
        } else {
            self.prepare_events(frame, rate, source, effects, midi_fx, false);
        }
        self.advance_audio(frame, rate, source)
    }

    /// Sample the lane and its gate after event dispatch. Between event
    /// boundaries no update here changes the instrument or the effect rack.
    pub(crate) fn advance_audio(
        &mut self,
        frame: u64,
        rate: u32,
        source: &Source,
    ) -> (f32, StereoFrame) {
        let mut audio = StereoFrame::ZERO;
        if let Some(index) = self.active {
            self.envelope = self.envelope.saturating_add(1).min(GATE_FRAMES);
            let voice = &mut self.voices[index];
            if let Some(looped) = &mut voice.audio {
                let read = voice
                    .audio_cycle
                    .map_or(frame, |cycle| cycle.reader_frame(frame));
                self.fade_in = self.fade_in.saturating_add(1).min(GATE_FRAMES);
                audio = looped
                    .sample(read, rate, self.block)
                    .scaled(f32::from(self.fade_in) / f32::from(GATE_FRAMES));
            }
        } else {
            self.envelope = self.envelope.saturating_sub(1);
        }
        if let Some((index, gain, falling)) = &mut self.outgoing {
            if *falling {
                *gain = gain.saturating_sub(1);
            }
            let voice = &mut self.voices[*index];
            if let Some(looped) = &mut voice.audio {
                let read = voice
                    .audio_cycle
                    .map_or(frame, |cycle| cycle.reader_frame(frame));
                audio.add(
                    looped
                        .sample(read, rate, self.block)
                        .scaled(f32::from(*gain) / f32::from(GATE_FRAMES)),
                );
            }
            if *gain == 0 || self.envelope == 0 {
                self.outgoing = None;
            }
        }
        let gate = if !self.suppresses_arrangement_audio()
            && self.replay.is_some()
            && matches!(source, Source::ClipLane(lane) if !lane.is_empty())
        {
            1.0
        } else {
            f32::from(self.envelope) / f32::from(GATE_FRAMES)
        };
        (gate, audio)
    }

    pub(crate) fn begin_block(&mut self) {
        self.block = self.block.wrapping_add(1);
    }
}

#[derive(Clone, Copy)]
struct MidiDelivery {
    scale: Option<daw_core::ScaleDefinition>,
    channel: u8,
}

/// Route a Session event through the track's MIDI-FX chain before it reaches
/// the instrument and live plug-ins. The fixed-capacity buffer stays on the
/// stack, so Session playback remains allocation-free on the render thread.
fn emit_midi(
    midi_fx: &mut Option<Box<MidiFxChain>>,
    frame: u64,
    message: LiveMidiMessage,
    source: &mut Source,
    effects: &mut crate::effects::EffectRack,
    rate: u32,
) {
    emit_midi_scaled(
        midi_fx,
        frame,
        message,
        source,
        effects,
        rate,
        MidiDelivery {
            scale: None,
            channel: 0,
        },
    );
}

fn emit_midi_scaled(
    midi_fx: &mut Option<Box<MidiFxChain>>,
    frame: u64,
    message: LiveMidiMessage,
    source: &mut Source,
    effects: &mut crate::effects::EffectRack,
    rate: u32,
    delivery: MidiDelivery,
) {
    let Some(chain) = midi_fx else {
        deliver_live_midi(source, effects, delivery.channel, message, rate);
        return;
    };
    let mut output = MidiFxEventBuffer::default();
    chain.input_with_scale(
        frame,
        delivery.channel,
        message,
        delivery.scale,
        &mut output,
    );
    for event in output.as_slice() {
        if let Some(message) = event.message {
            deliver_live_midi(source, effects, event.channel, message, rate);
        }
    }
}

impl NodeSpec {
    pub(crate) fn queue_session(&mut self, launch: &SessionLaunch, now: u64) {
        if let Some(lane) = &mut self.session {
            lane.queue(launch, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daw_core::PPQ;
    use daw_core::{CrossfadeCurve, MusicalTime, Tempo};
    use daw_core::{FollowAction, FollowAfter, LaunchQuantize, RepeatRate};

    #[test]
    fn session_launch_uses_the_first_grid_line_that_rounds_to_a_future_frame() {
        for (bpm, step, tick) in [(100.0, 120, 3720), (200.0, 240, 7440)] {
            let map = TempoMap::new(Tempo::from_bpm(bpm).unwrap());
            let clock = SessionClock::new(&map, 44_100).unwrap();
            assert_eq!(clock.frame(tick), 102_533);
            assert_eq!(clock.next_grid(102_532, step), tick);
            assert_eq!(clock.next_grid(102_533, step), tick + step);
        }
    }

    #[test]
    fn session_grid_before_on_and_after_fractional_bpm_meter_and_tempo_boundaries() {
        for (bar, bpm) in [(PPQ * 4, 120.0), (PPQ * 7 / 2, 137.125), (PPQ * 3, 99.9)] {
            let mut map = TempoMap::new(Tempo::from_bpm(bpm).unwrap());
            map.insert(
                MusicalTime::from_ticks(3 * bar + PPQ / 3),
                Tempo::from_bpm(87.25).unwrap(),
            )
            .unwrap();
            for rate in [44_100, 48_000] {
                let clock = SessionClock::new(&map, rate).unwrap();
                for step in [PPQ / 4, PPQ, bar] {
                    for n in [1, 2, 4, 101, 4096] {
                        let tick = step * n;
                        let frame = map
                            .sample_frame_at(MusicalTime::from_ticks(tick), rate)
                            .unwrap();
                        assert_eq!(clock.frame(tick), frame);
                        assert_eq!(clock.next_grid(frame - 1, step), tick);
                        assert_eq!(clock.next_grid(frame, step), tick + step);
                        assert_eq!(clock.next_grid(frame + 1, step), tick + step);
                    }
                }
            }
        }
    }

    #[test]
    fn session_keeps_pressure_and_equal_pitches_on_their_member_channels() {
        use daw_core::model::{NoteExpression, NoteExpressionPoint};
        use daw_core::{MidiClip, MidiNote};
        let make_note = |channel, pressure| MidiNote {
            expression: Some(NoteExpression {
                channel: Some(channel),
                pressure: vec![
                    NoteExpressionPoint {
                        tick: 0,
                        value: pressure,
                    },
                    NoteExpressionPoint {
                        tick: PPQ / 2,
                        value: pressure + 1,
                    },
                ],
                ..Default::default()
            }),
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            velocity: 100,
            muted: false,
        };
        let clip = Clip {
            id: 1,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![make_note(1, 50), make_note(2, 70)])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let voice = SessionVoice::new(&clip);
        let messages: Vec<_> = voice
            .events
            .iter()
            .map(|event| (event.tick, event.message))
            .collect();
        assert_eq!(
            messages,
            vec![
                (0, VoiceMessage::Member(1, LiveMidiMessage::PitchBend(8192))),
                (
                    0,
                    VoiceMessage::Member(1, LiveMidiMessage::ControlChange(74, 64))
                ),
                (0, VoiceMessage::Member(2, LiveMidiMessage::PitchBend(8192))),
                (
                    0,
                    VoiceMessage::Member(2, LiveMidiMessage::ControlChange(74, 64))
                ),
                (0, VoiceMessage::Member(1, LiveMidiMessage::NoteOn(60, 100))),
                (0, VoiceMessage::Member(2, LiveMidiMessage::NoteOn(60, 100))),
                (
                    0,
                    VoiceMessage::Member(1, LiveMidiMessage::PolyPressure(60, 50))
                ),
                (
                    0,
                    VoiceMessage::Member(2, LiveMidiMessage::PolyPressure(60, 70))
                ),
                (
                    PPQ / 2,
                    VoiceMessage::Member(1, LiveMidiMessage::PolyPressure(60, 51))
                ),
                (
                    PPQ / 2,
                    VoiceMessage::Member(2, LiveMidiMessage::PolyPressure(60, 71))
                ),
                (PPQ, VoiceMessage::Member(1, LiveMidiMessage::NoteOff(60))),
                (PPQ, VoiceMessage::Member(2, LiveMidiMessage::NoteOff(60))),
            ]
        );
    }

    #[test]
    fn session_voice_emits_member_pitch_timbre_and_pressure_per_channel() {
        use daw_core::model::{NoteExpression, NoteExpressionPoint};
        use daw_core::{MidiClip, MidiNote};
        let make_note = |channel, pitch_end, timbre_end, pressure_end| MidiNote {
            expression: Some(NoteExpression {
                channel: Some(channel),
                pitch: vec![
                    NoteExpressionPoint {
                        tick: 0,
                        value: 8192,
                    },
                    NoteExpressionPoint {
                        tick: 60,
                        value: pitch_end,
                    },
                ],
                pressure: vec![
                    NoteExpressionPoint { tick: 0, value: 10 },
                    NoteExpressionPoint {
                        tick: 60,
                        value: pressure_end,
                    },
                ],
                timbre: vec![
                    NoteExpressionPoint {
                        tick: 0,
                        value: if channel == 1 { 40 } else { 64 },
                    },
                    NoteExpressionPoint {
                        tick: 60,
                        value: timbre_end,
                    },
                ],
            }),
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(60),
            velocity: 100,
            muted: false,
        };
        let clip = Clip {
            id: 1,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![
                make_note(1, 9000, 90, 60),
                make_note(2, 4000, 100, 90),
            ])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let voice = SessionVoice::new(&clip);
        let messages: Vec<_> = voice
            .events
            .iter()
            .map(|event| (event.tick, event.message))
            .collect();
        for expected in [
            (0, VoiceMessage::Member(1, LiveMidiMessage::PitchBend(8192))),
            (
                30,
                VoiceMessage::Member(1, LiveMidiMessage::PitchBend(8596)),
            ),
            (0, VoiceMessage::Member(2, LiveMidiMessage::PitchBend(8192))),
            (
                30,
                VoiceMessage::Member(2, LiveMidiMessage::PitchBend(6096)),
            ),
            (
                0,
                VoiceMessage::Member(1, LiveMidiMessage::ControlChange(74, 40)),
            ),
            (
                30,
                VoiceMessage::Member(1, LiveMidiMessage::ControlChange(74, 65)),
            ),
            (
                0,
                VoiceMessage::Member(2, LiveMidiMessage::ControlChange(74, 64)),
            ),
            (
                30,
                VoiceMessage::Member(2, LiveMidiMessage::ControlChange(74, 82)),
            ),
            (
                0,
                VoiceMessage::Member(1, LiveMidiMessage::PolyPressure(60, 10)),
            ),
            (
                30,
                VoiceMessage::Member(1, LiveMidiMessage::PolyPressure(60, 35)),
            ),
            (
                0,
                VoiceMessage::Member(2, LiveMidiMessage::PolyPressure(60, 10)),
            ),
            (
                30,
                VoiceMessage::Member(2, LiveMidiMessage::PolyPressure(60, 50)),
            ),
        ] {
            assert!(messages.contains(&expected), "missing {expected:?}");
        }
        assert!(messages.iter().all(|(_, message)| match message {
            VoiceMessage::Member(channel, _) => (1..=2).contains(channel),
            _ => true,
        }));
        assert!(messages.contains(&(0, VoiceMessage::Member(1, LiveMidiMessage::NoteOn(60, 100)))));
        assert!(messages.contains(&(0, VoiceMessage::Member(2, LiveMidiMessage::NoteOn(60, 100)))));
        assert!(messages.contains(&(60, VoiceMessage::Member(1, LiveMidiMessage::NoteOff(60)))));
        assert!(messages.contains(&(60, VoiceMessage::Member(2, LiveMidiMessage::NoteOff(60)))));
    }

    #[test]
    fn session_voice_keeps_discrete_expression_anchors_without_ramps() {
        use daw_core::model::{NoteExpression, NoteExpressionPoint};
        use daw_core::{MidiClip, MidiNote};
        let clip = Clip {
            id: 1,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                expression: Some(NoteExpression {
                    channel: Some(2),
                    pitch: vec![
                        NoteExpressionPoint {
                            tick: 0,
                            value: 10_000,
                        },
                        NoteExpressionPoint {
                            tick: 59,
                            value: 10_000,
                        },
                        NoteExpressionPoint {
                            tick: 60,
                            value: 11_000,
                        },
                    ],
                    ..Default::default()
                }),
                step: Default::default(),
                pitch: 60,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(120),
                velocity: 100,
                muted: false,
            }])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let voice = SessionVoice::new(&clip);
        let messages: Vec<_> = voice
            .events
            .iter()
            .map(|event| (event.tick, event.message))
            .collect();
        assert!(messages.contains(&(
            0,
            VoiceMessage::Member(2, LiveMidiMessage::PitchBend(10_000))
        )));
        assert!(messages.contains(&(
            60,
            VoiceMessage::Member(2, LiveMidiMessage::PitchBend(11_000))
        )));
        assert!(
            !messages.iter().any(|(tick, message)| {
                *tick > 0
                    && *tick < 60
                    && matches!(message, VoiceMessage::Member(2, LiveMidiMessage::PitchBend(value)) if *value != 10_000)
            }),
            "Session playback interpolated an imported expression gesture: {messages:?}"
        );
    }

    #[test]
    fn grooved_session_voice_swings_off_beats_and_keeps_every_note() {
        use daw_core::{GrooveGrid, MidiClip, MidiNote};
        let map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let notes = (0..16)
            .map(|i| MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 42,
                start: MusicalTime::from_ticks(i * PPQ / 4),
                duration: MusicalTime::from_ticks(PPQ / 4),
                velocity: 100,
                muted: false,
            })
            .collect();
        let clip = Clip {
            id: 1,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(notes)),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let plan = GroovePlan::swing(60.0, GrooveGrid::Sixteenth).unwrap();
        let voice = SessionVoice::new_grooved(&clip, Some(&plan), None, &map);
        let ons: Vec<i64> = voice
            .events
            .iter()
            .filter(|e| matches!(e.message, VoiceMessage::NoteOn(..)))
            .map(|e| e.tick)
            .collect();
        assert_eq!(ons.len(), 16);
        for (i, tick) in ons.iter().enumerate() {
            let straight = i as i64 * PPQ / 4;
            let expected = if i % 2 == 1 {
                straight + PPQ / 4 / 5
            } else {
                straight
            };
            assert_eq!(*tick, expected);
        }
        // Legato hats shortened so each NoteOff precedes the next NoteOn.
        let mut held = false;
        for e in &voice.events {
            let on = matches!(e.message, VoiceMessage::NoteOn(..));
            assert_ne!(on, held, "no double trigger, no orphan off");
            held = on;
        }
        assert!(voice.events.iter().all(|e| (0..=4 * PPQ).contains(&e.tick)));
    }

    #[test]
    fn session_voice_on_a_drum_rack_plays_the_swung_pad_late() {
        use daw_core::{DrumRackState, MidiClip, MidiNote};
        let map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        // Kick (36) and closed hat (42) on every 1/16.
        let notes = (0..8)
            .flat_map(|i| {
                [36, 42].map(|pitch| MidiNote {
                    expression: None,
                    step: Default::default(),
                    pitch,
                    start: MusicalTime::from_ticks(i * PPQ / 4),
                    duration: MusicalTime::from_ticks(PPQ / 8),
                    velocity: 100,
                    muted: false,
                })
            })
            .collect();
        let clip = Clip {
            id: 4,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(2 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(notes)),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let mut rack = DrumRackState::default();
        let hat = rack.pad_for_note(42).unwrap();
        rack.pads[hat].swing_percent = 60.0;
        let pads = PitchGrooves::from_drum_rack(&rack).unwrap();
        let voice = SessionVoice::new_grooved(&clip, None, Some(&pads), &map);
        let ons = |pitch: u8| -> Vec<i64> {
            voice
                .events
                .iter()
                .filter(|e| e.message == VoiceMessage::NoteOn(pitch, 100))
                .map(|e| e.tick)
                .collect()
        };
        let grid: Vec<i64> = (0..8).map(|i| i * PPQ / 4).collect();
        assert_eq!(ons(36), grid, "kick pad stays straight");
        let hats = ons(42);
        assert_eq!(hats.len(), 8);
        for (i, (hat, straight)) in hats.iter().zip(&grid).enumerate() {
            let late = if i % 2 == 1 { PPQ / 4 / 5 } else { 0 };
            assert_eq!(*hat, straight + late, "hat {i}");
        }
    }

    fn same_tick_imported_clip() -> Clip {
        let track = vec![
            0x00, 0xE2, 0x00, 0x40, // unowned bend 8192
            0x00, 0x92, 0x3C, 0x64, // NoteOn 60 on channel 2
            0x00, 0xE2, 0x00, 0x60, // held-note bend 12288 at the same tick
            0x78, 0x82, 0x3C, 0x00, // NoteOff at tick 120
            0x00, 0xFF, 0x2F, 0x00,
        ];
        let mut bytes = vec![
            b'M', b'T', b'h', b'd', 0, 0, 0, 6, 0, 0, 0, 1, 0x03, 0xC0, b'M', b'T', b'r', b'k',
        ];
        bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&track);
        let imported = daw_core::import_midi(&bytes).unwrap();
        let track = imported.tracks.into_iter().next().unwrap();
        Clip {
            id: 1,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(track.length_ticks.max(1)),
            kind: ClipKind::Midi(track.clip),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        }
    }

    #[test]
    fn session_orders_same_tick_imported_lane_before_note_expression() {
        let clip = same_tick_imported_clip();
        let voice = SessionVoice::new(&clip);
        let bends: Vec<_> = voice
            .events
            .iter()
            .filter_map(|event| match (event.tick, event.message) {
                (0, VoiceMessage::Member(2, LiveMidiMessage::PitchBend(value))) => Some(value),
                _ => None,
            })
            .collect();
        assert!(
            bends.contains(&8192) && bends.contains(&12_288),
            "bends {bends:?}"
        );
        assert_eq!(
            bends.last().copied(),
            Some(12_288),
            "same-tick lane bend must precede the note expression: {bends:?}"
        );
    }

    #[test]
    fn session_loop_and_release_reset_imported_member_controllers_on_retained_channel() {
        use crate::instruments::Instrument;
        use std::sync::{Arc, Mutex};
        type RecorderLog = Arc<Mutex<Vec<(u8, u8, u8, u8)>>>;
        #[derive(Debug, Default)]
        struct MidiRecorder {
            log: RecorderLog,
        }
        impl Instrument for MidiRecorder {
            fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
            fn note_on(&mut self, _note: u8, _velocity: u8) {}
            fn note_off(&mut self, _note: u8) {}
            fn pitch_bend(&mut self, _value: u16) {}
            fn control_change(&mut self, _controller: u8, _value: u8) {}
            fn program_change(&mut self, _program: u8) {}
            fn all_notes_off(&mut self) {}
            fn reset(&mut self) {}
            fn midi_message(&mut self, channel: u8, command: u8, data1: u8, data2: u8) {
                self.log
                    .lock()
                    .unwrap()
                    .push((channel, command, data1, data2));
            }
        }
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut midi = daw_core::MidiClip::new(vec![daw_core::MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(120),
            velocity: 100,
            muted: false,
        }]);
        midi.midi_channel = Some(2);
        let lane = midi.controller_mut(ControllerTarget::PitchBend);
        lane.start_at_first = true;
        lane.set_point(240, ControllerTarget::PitchBend.from_raw(12_288), true);
        let clip = Clip {
            id: 1,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(480),
            kind: ClipKind::Midi(midi),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let voices = vec![SessionVoice::new(&clip).with_launch(ClipLaunch::default(), 0, 1)];
        let mut lane = SessionLane::new(clock, 0, voices, None);
        let mut launch = SessionLaunch::new(0);
        launch.tracks[0] = TrackLaunch::Clip(1);
        lane.queue(&launch, 0);
        let mut source = Source::SoundFont {
            instrument: Box::new(MidiRecorder {
                log: Arc::clone(&log),
            }),
        };
        let mut effects = crate::effects::EffectRack::default();
        let mut midi_fx = None;
        for frame in 0..=30_000 {
            lane.advance(frame, 48_000, &mut source, &mut effects, &mut midi_fx);
        }
        let mut stop = SessionLaunch::new(0);
        stop.tracks[0] = TrackLaunch::Stop;
        lane.queue(&stop, 30_001);
        lane.advance(30_001, 48_000, &mut source, &mut effects, &mut midi_fx);
        let messages = log.lock().unwrap().clone();
        let bends: Vec<_> = messages
            .iter()
            .copied()
            .filter(|(channel, command, _, _)| *channel == 2 && *command == 0xE0)
            .collect();
        assert!(
            bends.contains(&(2, 0xE0, 0x00, 0x60)),
            "late imported member bend must play: {messages:?}"
        );
        let resets = bends
            .iter()
            .filter(|bend| **bend == (2, 0xE0, 0, 0x40))
            .count();
        assert!(
            resets >= 3,
            "each ordinary wrap and the clip release must reset channel 2: bends {bends:?}"
        );
        assert!(
            !messages.contains(&(0, 0xE0, 0, 0x40)),
            "member clip reset leaked onto master channel 0: {messages:?}"
        );
        let first_bend = messages
            .iter()
            .position(|message| *message == (2, 0xE0, 0, 0x60))
            .unwrap();
        let first_wrap_reset = messages[first_bend + 1..]
            .iter()
            .position(|message| *message == (2, 0xE0, 0, 0x40))
            .expect("wrap reset on channel 2");
        let second_pass_note = messages[first_bend + 1 + first_wrap_reset..]
            .iter()
            .position(|message| matches!(message, (2, 0x90, 60, 100)));
        assert!(
            second_pass_note.is_some(),
            "second cycle starts after the wrap reset: {messages:?}"
        );
    }

    #[test]
    fn session_expression_only_wraps_reset_member_bend_and_timbre() {
        use crate::instruments::Instrument;
        use std::sync::{Arc, Mutex};
        type RecorderLog = Arc<Mutex<Vec<(u8, u8, u8, u8)>>>;
        #[derive(Debug, Default)]
        struct MidiRecorder {
            log: RecorderLog,
        }
        impl Instrument for MidiRecorder {
            fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
            fn note_on(&mut self, _note: u8, _velocity: u8) {}
            fn note_off(&mut self, _note: u8) {}
            fn pitch_bend(&mut self, _value: u16) {}
            fn control_change(&mut self, _controller: u8, _value: u8) {}
            fn program_change(&mut self, _program: u8) {}
            fn all_notes_off(&mut self) {}
            fn reset(&mut self) {}
            fn midi_message(&mut self, channel: u8, command: u8, data1: u8, data2: u8) {
                self.log
                    .lock()
                    .unwrap()
                    .push((channel, command, data1, data2));
            }
        }
        // Channel 2 SMF: note 60 with no expression, then note 64 with
        // bend 12288 and CC74 110 attached to that second note only.
        let track = vec![
            0x00, 0x92, 0x3C, 0x64, // tick 0 NoteOn 60
            0x78, 0x82, 0x3C, 0x00, // tick 120 NoteOff 60
            0x78, 0x92, 0x40, 0x64, // tick 240 NoteOn 64
            0x3C, 0xE2, 0x00, 0x60, // tick 300 bend 12288
            0x00, 0xB2, 0x4A, 0x6E, // tick 300 CC74 110
            0x81, 0x34, 0x82, 0x40, 0x00, // tick 480 NoteOff 64
            0x00, 0xFF, 0x2F, 0x00,
        ];
        let mut bytes = vec![
            b'M', b'T', b'h', b'd', 0, 0, 0, 6, 0, 0, 0, 1, 0x03, 0xC0, b'M', b'T', b'r', b'k',
        ];
        bytes.extend_from_slice(&(track.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&track);
        let imported = daw_core::import_midi(&bytes).unwrap();
        let imported_track = imported.tracks.into_iter().next().unwrap();
        assert!(imported_track.clip.notes[1].expression.is_some());
        assert!(
            imported_track.clip.controllers.is_empty(),
            "gestures belong to notes"
        );
        let clip = Clip {
            id: 1,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(imported_track.length_ticks.max(480)),
            kind: ClipKind::Midi(imported_track.clip),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let voice = SessionVoice::new(&clip);
        assert!(
            voice
                .resets
                .contains(&(2, LiveMidiMessage::PitchBend(8192))),
            "expression-only bend reset missing: {:?}",
            voice.resets
        );
        assert!(
            voice
                .resets
                .contains(&(2, LiveMidiMessage::ControlChange(74, 64))),
            "expression-only member timbre reset missing: {:?}",
            voice.resets
        );
        let log = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let mut lane = SessionLane::new(clock, 0, vec![voice], None);
        let mut launch = SessionLaunch::new(0);
        launch.tracks[0] = TrackLaunch::Clip(1);
        lane.queue(&launch, 0);
        let mut source = Source::SoundFont {
            instrument: Box::new(MidiRecorder {
                log: Arc::clone(&log),
            }),
        };
        let mut effects = crate::effects::EffectRack::default();
        let mut midi_fx = None;
        for frame in 0..=26_000 {
            lane.advance(frame, 48_000, &mut source, &mut effects, &mut midi_fx);
        }
        let messages = log.lock().unwrap().clone();
        let first_note_onset = messages
            .iter()
            .position(|message| *message == (2, 0x90, 60, 100))
            .expect("first note");
        let wrap_resets = messages[first_note_onset + 1..]
            .iter()
            .filter(|message| **message == (2, 0xE0, 0, 0x40))
            .count();
        let timbre_resets = messages
            .iter()
            .filter(|message| **message == (2, 0xB0, 74, 64))
            .count();
        assert!(
            wrap_resets >= 2,
            "each ordinary wrap resets bend: {messages:?}"
        );
        assert!(
            timbre_resets >= 2,
            "each ordinary wrap resets member CC74: {messages:?}"
        );
        assert!(
            !messages.iter().any(|&(channel, command, d1, d2)| {
                channel == 0 && command == 0xE0 && d1 == 0 && d2 == 0x40
            }),
            "member resets must not leak onto master: {messages:?}"
        );
    }

    #[test]
    fn session_controllers_are_not_swung_and_reset_when_the_clip_stops() {
        use daw_core::{GrooveGrid, MidiClip, MidiNote};
        let map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let mut midi = MidiClip::new(vec![MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::from_ticks(PPQ / 4),
            duration: MusicalTime::from_ticks(PPQ / 4),
            velocity: 90,
            muted: false,
        }]);
        // A step at the swung 1/16 position: it must stay put.
        midi.controller_mut(ControllerTarget::Cc(64))
            .set_point(0, 0.0, true);
        midi.controller_mut(ControllerTarget::Cc(64))
            .set_point(PPQ / 4, 1.0, true);
        midi.controller_mut(ControllerTarget::PitchBend)
            .set_point(0, 0.75, false);
        let clip = Clip {
            id: 3,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(midi),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let plan = GroovePlan::swing(66.0, GrooveGrid::Sixteenth).unwrap();
        let voice = SessionVoice::new_grooved(&clip, Some(&plan), None, &map);
        let note_on = voice
            .events
            .iter()
            .find(|e| matches!(e.message, VoiceMessage::NoteOn(..)))
            .unwrap()
            .tick;
        assert!(note_on > PPQ / 4, "the note swings");
        let pedal = voice
            .events
            .iter()
            .find(|e| e.message == VoiceMessage::Midi(LiveMidiMessage::ControlChange(64, 127)))
            .unwrap();
        assert_eq!(pedal.tick, PPQ / 4, "controller data is not swung");
        assert!(
            voice
                .resets
                .contains(&(0, LiveMidiMessage::PitchBend(8192)))
        );
        assert!(
            voice
                .resets
                .contains(&(0, LiveMidiMessage::ControlChange(64, 0)))
        );
    }

    fn dc_clip(id: u64, value: f32) -> SessionVoice {
        let clip = Clip {
            id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Audio(daw_core::AudioClip {
                source: "dc".into(),
                warped: false,
                warp: None,
                source_offset_frames: 0,
                placement_offset_ns: 0,
                gain: 1.0,
                fade_in_ms: 0,
                fade_out_ms: 0,
                reversed: false,
                pitch_semitones: 0.0,
                fine_cents: 0.0,

                crossfade_in_ms: None,

                crossfade_curve: CrossfadeCurve::EqualPower,
            }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        SessionVoice::new(&clip).with_audio(Source::LoopedSamples {
            frames: vec![
                StereoFrame {
                    left: value,
                    right: value
                };
                96_000
            ]
            .into(),
            start_frame: 0,
            loop_frames: 1,
            source_offset_frames: 0,
            gain: 1.0,
            fade_in_frames: 0,
            fade_out_frames: 0,
            play: crate::graph::ClipPlayback::NORMAL,
        })
    }

    #[test]
    fn launch_item_stays_small_with_a_lane_per_track() {
        assert_eq!(SESSION_TRACKS, 128);
        assert!(std::mem::size_of::<SessionLaunch>() < 4096);
    }

    #[test]
    fn switching_clips_crossfades_over_128_frames_from_the_grid_frame() {
        use crate::graph::GraphBuilder;
        let map = TempoMap::default();
        let clock = Arc::new(SessionClock::new(&map, 48_000).unwrap());
        let voices = vec![dc_clip(1, 0.25), dc_clip(2, 0.5)];
        let meters: Vec<_> = voices.iter().map(SessionVoice::meter).collect();
        let mut node = NodeSpec::audio(1, Source::Silence);
        node.session = Some(SessionLane::new(clock, 0, voices, Some((1, 0))));
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(node)
            .add_node(NodeSpec::master(9))
            .route(1, 9, 1.0);
        let mut graph = builder.build().unwrap();
        let mut out = Vec::new();
        for frame in 0..100 {
            out.push(graph.render_frame(frame).left);
        }
        assert_eq!(out[0], 0.25 / 128.0, "track gate opens from silence");
        let mut launch = SessionLaunch::new(PPQ / 4);
        launch.tracks[0] = TrackLaunch::Clip(2);
        graph.queue_session(&launch, 99);
        assert_eq!(meters[0].state(), (true, true, 0));
        assert_eq!(meters[1].state(), (false, true, 0));
        for frame in 100..7_000 {
            out.push(graph.render_frame(frame).left);
        }
        // 120 BPM at 48 kHz: the next sixteenth is frame 6000.
        assert_eq!(out[5_999], 0.25);
        for k in 0..128 {
            let expected = 0.25 * (127 - k) as f32 / 128.0 + 0.5 * (k + 1) as f32 / 128.0;
            assert!((out[6_000 + k] - expected).abs() < 1e-6, "frame {k}");
        }
        assert!(
            out[6_127..].iter().all(|&v| v == 0.5),
            "no overlap past the fade"
        );
        assert_eq!(meters[0].state(), (false, false, 0));
        assert_eq!(meters[1].state(), (true, false, 6_000));
        assert_eq!(meters[1].progress(6_000), 0.0);

        // Track stop: the gate closes over 128 frames, the meter clears.
        let mut stop = SessionLaunch::new(PPQ / 4);
        stop.tracks[0] = TrackLaunch::Stop;
        graph.queue_session(&stop, 6_999);
        let tail: Vec<f32> = (7_000..12_200)
            .map(|f| graph.render_frame(f).left)
            .collect();
        assert_eq!(tail[11_999 - 7_000], 0.5);
        assert_eq!(tail[12_000 - 7_000], 0.5 * 127.0 / 128.0);
        assert!(tail[12_127 - 7_000..].iter().all(|&v| v == 0.0));
        assert!(!meters[1].state().0);
    }

    #[test]
    fn scene_launch_switches_128_tracks_on_the_same_frame() {
        use crate::graph::GraphBuilder;
        let map = TempoMap::default();
        let clock = Arc::new(SessionClock::new(&map, 48_000).unwrap());
        let mut builder = GraphBuilder::new(48_000);
        let mut meters = Vec::new();
        for track in 0..SESSION_TRACKS {
            let base = track as u64 * 10;
            let voices = vec![dc_clip(base + 1, 0.001), dc_clip(base + 2, 0.002)];
            meters.push((voices[0].meter(), voices[1].meter()));
            let id = track as u32 + 1;
            let mut node = NodeSpec::audio(id, Source::Silence);
            node.session = Some(SessionLane::new(clock.clone(), track, voices, None));
            builder.add_node(node).route(id, 1_000, 1.0);
        }
        builder.add_node(NodeSpec::master(1_000));
        let mut graph = builder.build().unwrap();
        let mut scene = SessionLaunch::new(PPQ);
        for (track, action) in scene.tracks.iter_mut().enumerate() {
            *action = TrackLaunch::Clip(track as u64 * 10 + 1);
        }
        graph.queue_session(&scene, 10);
        assert_eq!(graph.render_frame(0).left, 0.0);
        for frame in 1..24_001 {
            graph.render_frame(frame);
        }
        assert!(
            meters
                .iter()
                .all(|(a, b)| a.state() == (true, false, 24_000) && !b.state().0)
        );
        for (track, action) in scene.tracks.iter_mut().enumerate() {
            *action = TrackLaunch::Clip(track as u64 * 10 + 2);
        }
        graph.queue_session(&scene, 24_001);
        assert!(meters.iter().all(|(a, b)| a.state().1 && b.state().1));
        for frame in 24_001..48_001 {
            graph.render_frame(frame);
        }
        assert!(
            meters
                .iter()
                .all(|(a, b)| !a.state().0 && b.state() == (true, false, 48_000))
        );
    }

    // --- Launch modes, quantize override, legato and follow actions --------

    /// One pass of a lane's `advance`: (track gate, lane audio).
    fn run(
        lane: &mut SessionLane,
        from: u64,
        to: u64,
        source: &mut Source,
        effects: &mut crate::effects::EffectRack,
        midi_fx: &mut Option<Box<MidiFxChain>>,
    ) -> Vec<(f32, f32)> {
        (from..to)
            .map(|frame| {
                let (gate, audio) = lane.advance(frame, 48_000, source, effects, midi_fx);
                (gate, audio.left)
            })
            .collect()
    }

    fn run_all(lane: &mut SessionLane, from: u64, to: u64) -> Vec<(f32, f32)> {
        let mut source = Source::Silence;
        let mut effects = crate::effects::EffectRack::default();
        let mut midi_fx = None;
        run(lane, from, to, &mut source, &mut effects, &mut midi_fx)
    }

    fn dc_clip_bars(id: u64, value: f32, bars: i64) -> SessionVoice {
        let mut voice = dc_clip(id, value);
        let clip = Clip {
            id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(bars * 4 * PPQ),
            kind: ClipKind::Audio(daw_core::AudioClip::new("dc".into())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        // Rebuild with the wanted length, keeping the DC source.
        voice.duration = clip.duration.ticks();
        voice
    }

    fn launch(lane: &mut SessionLane, grid: i64, now: u64, action: TrackLaunch) {
        let mut item = SessionLaunch::new(grid);
        item.tracks[0] = action;
        lane.queue(&item, now);
    }

    #[test]
    fn per_clip_quantize_override_launches_at_its_own_boundary() {
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let voices = vec![
            dc_clip(1, 0.25).with_launch(ClipLaunch::default(), 0, 1),
            dc_clip(2, 0.5).with_launch(
                ClipLaunch {
                    quantize: LaunchQuantize::Sixteenth,
                    ..ClipLaunch::default()
                },
                1,
                2,
            ),
        ];
        let mut lane = SessionLane::new(clock, 0, voices, Some((1, 0)));
        run_all(&mut lane, 0, 100);
        // The Session grid is a bar; this clip overrides it to a 1/16.
        launch(&mut lane, PPQ * 4, 99, TrackLaunch::Clip(2));
        let out = run_all(&mut lane, 100, 6_200);
        assert_eq!(out[5_999 - 100].1, 0.25, "still the old clip at frame 5999");
        assert_eq!(lane.active_clip(), Some(2));
        assert_eq!(
            out[6_000 - 100].1,
            0.25 * 127.0 / 128.0 + 0.5 / 128.0,
            "the override crossfades in at the 1/16 boundary, not the bar"
        );
        assert_eq!(out[6_127 - 100].1, 0.5);
    }

    #[test]
    fn immediate_quantize_starts_on_the_block_that_carries_the_launch() {
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let voices = vec![
            dc_clip(1, 0.25).with_launch(ClipLaunch::default(), 0, 1),
            dc_clip(2, 0.5).with_launch(
                ClipLaunch {
                    quantize: LaunchQuantize::None,
                    ..ClipLaunch::default()
                },
                1,
                2,
            ),
        ];
        let mut lane = SessionLane::new(clock, 0, voices, Some((1, 0)));
        run_all(&mut lane, 0, 100);
        launch(&mut lane, PPQ * 4, 99, TrackLaunch::Clip(2));
        run_all(&mut lane, 100, 101);
        assert_eq!(lane.active_clip(), Some(2), "no grid wait with None");
    }

    #[test]
    fn toggle_second_press_stops_and_trigger_restarts_from_the_top() {
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let voices = vec![dc_clip(1, 0.5).with_launch(
            ClipLaunch {
                mode: LaunchMode::Toggle,
                ..ClipLaunch::default()
            },
            0,
            1,
        )];
        let meters = voices[0].meter();
        let mut lane = SessionLane::new(clock, 0, voices, None);
        launch(&mut lane, PPQ / 4, 0, TrackLaunch::Clip(1));
        run_all(&mut lane, 0, 6_001);
        assert_eq!(lane.active_clip(), Some(1));
        assert!(meters.state().0);
        // A second press on the playing clip stops it on the next 1/16.
        launch(&mut lane, PPQ / 4, 6_001, TrackLaunch::Clip(1));
        let out = run_all(&mut lane, 6_001, 12_200);
        assert_eq!(out[11_999 - 6_001].0, 1.0, "gate holds until the grid");
        assert_eq!(out[12_000 - 6_001].0, 127.0 / 128.0, "gate closes at 12000");
        assert_eq!(lane.active_clip(), None);
        assert!(!meters.state().0);

        // Trigger: the same press restarts the clip from its top instead.
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let voices = vec![dc_clip(2, 0.5).with_launch(ClipLaunch::default(), 0, 1)];
        let mut lane = SessionLane::new(clock, 0, voices, None);
        launch(&mut lane, PPQ / 4, 0, TrackLaunch::Clip(2));
        run_all(&mut lane, 0, 6_001);
        assert_eq!(lane.active_clip(), Some(2));
        let starts = |voice: &SessionVoice| voice.meter.cycle_start.load(Ordering::Relaxed);
        assert_eq!(
            starts(&lane.voices[0]),
            6_000,
            "first pass starts on the grid"
        );
        launch(&mut lane, PPQ / 4, 6_001, TrackLaunch::Clip(2));
        run_all(&mut lane, 6_001, 12_001);
        assert_eq!(lane.active_clip(), Some(2));
        assert_eq!(
            starts(&lane.voices[0]),
            12_000,
            "retriggered from the grid frame"
        );
    }

    #[test]
    fn gate_release_stops_the_clip_only_at_the_grid_line() {
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let voices = vec![dc_clip(1, 0.5).with_launch(
            ClipLaunch {
                mode: LaunchMode::Gate,
                ..ClipLaunch::default()
            },
            0,
            1,
        )];
        let meters = voices[0].meter();
        let mut lane = SessionLane::new(clock, 0, voices, None);
        // The UI holds the key: launch, then release as a track stop.
        launch(&mut lane, PPQ / 4, 0, TrackLaunch::Clip(1));
        let held = run_all(&mut lane, 0, 6_001);
        assert!(held[..6_000].iter().all(|&(gate, _)| gate == 0.0));
        assert!(
            held[6_000..]
                .iter()
                .all(|&(gate, audio)| gate > 0.0 && audio > 0.0)
        );
        assert_eq!(lane.active_clip(), Some(1));
        launch(&mut lane, PPQ / 4, 6_001, TrackLaunch::Stop);
        let released = run_all(&mut lane, 6_001, 12_128);
        assert_eq!(released[11_999 - 6_001].0, 1.0);
        assert_eq!(released[12_000 - 6_001].0, 127.0 / 128.0);
        assert!(
            released[12_127 - 6_001..]
                .iter()
                .all(|&(gate, _)| gate == 0.0)
        );
        assert!(!meters.state().0);
    }

    #[test]
    fn repeat_mode_retriggers_the_clip_on_its_rate_step() {
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let voices = vec![dc_clip_bars(1, 0.5, 4).with_launch(
            ClipLaunch {
                mode: LaunchMode::Repeat,
                repeat: RepeatRate::Quarter,
                ..ClipLaunch::default()
            },
            0,
            1,
        )];
        let mut lane = SessionLane::new(clock, 0, voices, None);
        launch(&mut lane, 0, 0, TrackLaunch::Clip(1));
        let mut starts = Vec::new();
        for frame in 0..(3 * 24_000 + 1) {
            run_all(&mut lane, frame, frame + 1);
            let start = lane.voices[0].meter.cycle_start.load(Ordering::Relaxed);
            if start == frame && starts.last() != Some(&frame) {
                starts.push(frame);
            }
        }
        // 120 BPM at 48 kHz: a quarter note is 24000 frames.
        assert_eq!(starts, vec![0, 24_000, 48_000, 72_000]);
        assert_eq!(lane.active_clip(), Some(1));
    }

    #[test]
    fn legato_starts_the_next_clip_at_the_previous_clips_phase() {
        use daw_core::{MidiClip, MidiNote};
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let clip = |id: u64| Clip {
            id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(
                (0..4)
                    .map(|step| MidiNote {
                        expression: None,
                        step: Default::default(),
                        pitch: 60,
                        start: MusicalTime::from_ticks(step * PPQ),
                        duration: MusicalTime::from_ticks(PPQ / 8),
                        velocity: 100,
                        muted: false,
                    })
                    .collect(),
            )),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let voices = vec![
            SessionVoice::new(&clip(1)).with_launch(ClipLaunch::default(), 0, 1),
            SessionVoice::new(&clip(2)).with_launch(
                ClipLaunch {
                    legato: true,
                    quantize: LaunchQuantize::None,
                    ..ClipLaunch::default()
                },
                1,
                2,
            ),
        ];
        let mut lane = SessionLane::new(clock, 0, voices, Some((1, 0)));
        run_all(&mut lane, 0, 12_001);
        // Frame 12000 is tick 480: half a quarter into clip 1.
        launch(&mut lane, PPQ / 4, 12_000, TrackLaunch::Clip(2));
        run_all(&mut lane, 12_001, 12_002);
        assert_eq!(lane.active_clip(), Some(2));
        assert_eq!(lane.cycle_tick, 0, "clip 2 keeps clip 1's loop anchor");
        let next = lane.voices[1].events[lane.next_event].tick;
        assert_eq!(next, PPQ, "the note before the legato position is skipped");
    }

    fn follow_lane(
        seed: u64,
        follow: FollowAction,
        rows: u64,
    ) -> (SessionLane, Vec<Arc<SlotMeter>>) {
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let voices: Vec<_> = (1..=rows)
            .map(|id| {
                dc_clip_bars(id, 0.125 * id as f32, 1).with_launch(
                    ClipLaunch {
                        follow: Some(follow),
                        ..ClipLaunch::default()
                    },
                    id as u32 - 1,
                    id,
                )
            })
            .collect();
        let meters: Vec<_> = voices.iter().map(SessionVoice::meter).collect();
        let mut lane = SessionLane::new(clock, 0, voices, None).with_follow_seed(seed);
        // Immediate: the first clip starts on the block that carries it.
        launch(&mut lane, 0, 0, TrackLaunch::Clip(1));
        (lane, meters)
    }

    /// One followed step after one bar, with the tested step as `a`.
    fn follow_step(a: FollowStep) -> FollowAction {
        FollowAction {
            after: FollowAfter::Bars(1),
            chance: 100,
            a,
            b: FollowStep::Stop,
        }
    }

    /// A four-row lane whose first launch is `start`, overlaying the helper's
    /// row-1 launch before the first block runs.
    fn follow_lane_from(seed: u64, follow: FollowAction, start: u64) -> SessionLane {
        let (mut lane, _) = follow_lane(seed, follow, 4);
        if start != 1 {
            launch(&mut lane, 0, 0, TrackLaunch::Clip(start));
        }
        lane
    }

    /// The clip that is playing on each bar line, contiguously rendered.
    fn follow_sequence(mut lane: SessionLane, bars: u64) -> Vec<Option<u64>> {
        // One 4/4 bar at 120 BPM and 48 kHz is 96000 frames.
        let bar = 96_000_u64;
        let mut seen = Vec::new();
        for bar_index in 0..=bars {
            let from = bar_index * bar;
            run_all(&mut lane, from, from + 1);
            seen.push(lane.active_clip());
            if bar_index < bars {
                run_all(&mut lane, from + 1, from + bar + 1);
            }
        }
        seen
    }

    #[test]
    fn follow_next_walks_the_clip_rows_in_a_fixed_order() {
        let follow = FollowAction {
            after: FollowAfter::Bars(1),
            chance: 100,
            a: FollowStep::Next,
            b: FollowStep::Stop,
        };
        let (lane, meters) = follow_lane(0x00C0_FFEE, follow, 4);
        assert_eq!(
            follow_sequence(lane, 4),
            vec![Some(1), Some(2), Some(3), Some(4), Some(1)],
            "Next walks the rows and wraps"
        );
        assert_eq!(meters.len(), 4);
    }

    #[test]
    fn follow_previous_first_last_any_and_other_follow_their_row_contract() {
        assert_eq!(
            follow_sequence(
                follow_lane_from(0xF011, follow_step(FollowStep::Previous), 3),
                1
            ),
            vec![Some(3), Some(2)],
            "Previous: row 3 goes back to row 2"
        );
        assert_eq!(
            follow_sequence(
                follow_lane_from(0xF011, follow_step(FollowStep::Previous), 1),
                1
            ),
            vec![Some(1), Some(4)],
            "Previous at the first row wraps to the last row"
        );
        assert_eq!(
            follow_sequence(
                follow_lane_from(0xF011, follow_step(FollowStep::First), 3),
                1
            ),
            vec![Some(3), Some(1)],
            "First jumps to the first row of the grid"
        );
        assert_eq!(
            follow_sequence(
                follow_lane_from(0xF011, follow_step(FollowStep::Last), 2),
                1
            ),
            vec![Some(2), Some(4)],
            "Last jumps to the last row of the grid"
        );

        // Any picks from every row, so the clip that is already playing is a
        // candidate; Other never leaves the current row where it is.
        let (lane, _) = follow_lane(0xA11CE, follow_step(FollowStep::Any), 4);
        let first = follow_sequence(lane, 8);
        let (lane, _) = follow_lane(0xA11CE, follow_step(FollowStep::Any), 4);
        assert_eq!(
            follow_sequence(lane, 8),
            first,
            "Any repeats from the saved project seed"
        );
        let (lane, _) = follow_lane(0xB0B, follow_step(FollowStep::Other), 4);
        let other = follow_sequence(lane, 16);
        assert!(
            other.windows(2).all(|pair| pair[0] != pair[1]),
            "Other never picks the playing row: {other:?}"
        );
        assert!(
            other.iter().flatten().all(|clip| (1..=4).contains(clip)),
            "Other stays inside this track's rows: {other:?}"
        );
        let mut visited = other.iter().flatten().copied().collect::<Vec<_>>();
        visited.sort_unstable();
        visited.dedup();
        assert!(
            visited.len() >= 3,
            "Other walks the other rows instead of sticking to one: {other:?}"
        );
        let mut repeats_current = false;
        for seed in 1..=32 {
            let (lane, _) = follow_lane(seed, follow_step(FollowStep::Any), 4);
            let sequence = follow_sequence(lane, 8);
            repeats_current |= sequence.windows(2).any(|pair| pair[0] == pair[1]);
        }
        assert!(
            repeats_current,
            "Any includes the playing row among its choices"
        );
    }

    #[test]
    fn follow_chance_repeats_from_the_saved_project_seed() {
        // 50% Next, otherwise Stop, after one bar: a run that depends on the
        // seed and must repeat exactly for the same saved seed.
        let follow = FollowAction {
            after: FollowAfter::Bars(1),
            chance: 50,
            a: FollowStep::Next,
            b: FollowStep::Stop,
        };
        let (lane, _) = follow_lane(0x5EED, follow, 4);
        let first = follow_sequence(lane, 12);
        let (lane, _) = follow_lane(0x5EED, follow, 4);
        assert_eq!(follow_sequence(lane, 12), first, "same seed, same choices");
        assert!(
            first[1..].iter().any(Option::is_none),
            "50% Stop leaves the lane empty at least once: {first:?}"
        );
        let (lane, _) = follow_lane(0x1234, follow, 4);
        let other = follow_sequence(lane, 12);
        assert_ne!(other, first, "a different saved seed picks differently");
    }

    #[test]
    fn follow_again_and_linked_after_one_clip_length() {
        let follow = FollowAction {
            after: FollowAfter::Linked,
            chance: 100,
            a: FollowStep::Again,
            b: FollowStep::Stop,
        };
        let (mut lane, meters) = follow_lane(9, follow, 1);
        // One bar of 4/4 at 120 BPM is 96000 frames.
        run_all(&mut lane, 0, 96_001);
        assert_eq!(lane.active_clip(), Some(1));
        assert_eq!(
            lane.voices[0].meter.cycle_start.load(Ordering::Relaxed),
            96_000,
            "Again restarts the same clip at its loop boundary"
        );
        assert_eq!(meters.len(), 1);
    }

    #[test]
    fn clip_controller_envelope_restarts_with_each_loop() {
        use daw_core::{MidiClip, MidiNote};
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let mut midi = MidiClip::new(vec![MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ / 4),
            velocity: 100,
            muted: false,
        }]);
        // A filter envelope across the whole one-bar clip.
        midi.controller_mut(ControllerTarget::Cc(74))
            .set_point(0, 0.0, true);
        midi.controller_mut(ControllerTarget::Cc(74))
            .set_point(4 * PPQ, 1.0, true);
        let clip = Clip {
            id: 5,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(midi),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let voices = vec![SessionVoice::new(&clip).with_launch(ClipLaunch::default(), 0, 1)];
        let mut lane = SessionLane::new(clock, 0, voices, None);
        launch(&mut lane, 0, 0, TrackLaunch::Clip(5));
        // One bar at 120 BPM is 96000 frames: the pass ends and restarts there.
        run_all(&mut lane, 0, 96_001);
        assert_eq!(lane.cycle_tick, 4 * PPQ, "the second pass started");
        // The pass ended past tick 4*PPQ; the new one has already sent the
        // value at tick 0 and waits for the first densified step at 1/4 beat.
        let next = lane.voices[0].events[lane.next_event].tick;
        assert_eq!(
            next,
            PPQ / 4,
            "the envelope restarts from the clip top on every loop"
        );
        assert!(
            lane.voices[0].events.iter().any(|event| matches!(
                event.message,
                VoiceMessage::Midi(LiveMidiMessage::ControlChange(74, _))
            )),
            "the clip carries its controller envelope"
        );
    }

    #[test]
    fn follow_after_n_bars_fires_mid_pass_on_the_bar_line() {
        let follow = FollowAction {
            after: FollowAfter::Bars(1),
            chance: 100,
            a: FollowStep::Next,
            b: FollowStep::Stop,
        };
        // A four-bar clip: the follow still fires at the first bar line.
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let voices: Vec<_> = (1..=2)
            .map(|id| {
                dc_clip_bars(id, 0.125, 4).with_launch(
                    ClipLaunch {
                        follow: Some(follow),
                        ..ClipLaunch::default()
                    },
                    id as u32 - 1,
                    id,
                )
            })
            .collect();
        let mut lane = SessionLane::new(clock, 0, voices, None).with_follow_seed(11);
        launch(&mut lane, 0, 0, TrackLaunch::Clip(1));
        run_all(&mut lane, 0, 96_000);
        assert_eq!(lane.active_clip(), Some(1), "still the first bar");
        run_all(&mut lane, 96_000, 96_001);
        assert_eq!(
            lane.active_clip(),
            Some(2),
            "the follow action fires on the bar line inside the four-bar pass"
        );
    }

    #[test]
    fn follow_jump_to_scene_switches_to_that_rows_clip() {
        let follow = FollowAction {
            after: FollowAfter::Bars(1),
            chance: 100,
            a: FollowStep::JumpToScene(13),
            b: FollowStep::Stop,
        };
        // Rows 1..3, scene ids 11..13: jump to scene 13.
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let voices: Vec<_> = (1..=3)
            .map(|id| {
                dc_clip_bars(id, 0.125, 1).with_launch(
                    ClipLaunch {
                        follow: Some(follow),
                        ..ClipLaunch::default()
                    },
                    id as u32 - 1,
                    10 + id,
                )
            })
            .collect();
        let mut lane = SessionLane::new(clock, 0, voices, None).with_follow_seed(3);
        launch(&mut lane, 0, 0, TrackLaunch::Clip(1));
        run_all(&mut lane, 0, 96_001);
        assert_eq!(lane.active_clip(), Some(3), "scene 13 is clip 3");
    }
    #[test]
    fn member_sustain_lane_plays_and_resets_on_its_recorded_channel() {
        let mut lane = daw_core::ControllerLane::new(ControllerTarget::Cc(64));
        lane.midi_channel = Some(2);
        lane.set_point(0, 1.0, true);
        let mut midi = daw_core::MidiClip::new(Vec::new());
        midi.controllers.push(lane);
        let clip = Clip {
            id: 9,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(480),
            kind: ClipKind::Midi(midi),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let voice = SessionVoice::new(&clip);
        assert!(voice.events.iter().any(|event| matches!(
            (event.tick, event.message),
            (
                0,
                VoiceMessage::Member(2, LiveMidiMessage::ControlChange(64, 127))
            )
        )));
        assert!(
            !voice.events.iter().any(|event| matches!(
                event.message,
                VoiceMessage::Midi(LiveMidiMessage::ControlChange(64, _))
            )),
            "member sustain lane leaked onto master: {:?}",
            voice.events
        );
        assert!(
            voice
                .resets
                .contains(&(2, LiveMidiMessage::ControlChange(64, 0))),
            "member sustain reset missing: {:?}",
            voice.resets
        );
        assert!(
            !voice.resets.iter().any(|&(channel, message)| channel == 0
                && matches!(message, LiveMidiMessage::ControlChange(64, _))),
            "member reset leaked onto master: {:?}",
            voice.resets
        );
    }
    #[test]
    fn session_interrupted_clip_tracks_effective_expression_and_member_sustain_resets() {
        use crate::instruments::Instrument;
        use daw_core::controllers::{CC_SUSTAIN, ControllerLane, ControllerTarget};
        use daw_core::model::{NoteExpression, NoteExpressionPoint};
        use std::sync::{Arc, Mutex};
        type RecorderLog = Arc<Mutex<Vec<(u8, u8, u8, u8)>>>;
        #[derive(Debug, Default)]
        struct Recorder {
            log: RecorderLog,
        }
        impl Instrument for Recorder {
            fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
            fn note_on(&mut self, _note: u8, _velocity: u8) {}
            fn note_off(&mut self, _note: u8) {}
            fn pitch_bend(&mut self, _value: u16) {}
            fn control_change(&mut self, _controller: u8, _value: u8) {}
            fn program_change(&mut self, _program: u8) {}
            fn all_notes_off(&mut self) {}
            fn reset(&mut self) {}
            fn midi_message(&mut self, channel: u8, command: u8, data1: u8, data2: u8) {
                self.log
                    .lock()
                    .unwrap()
                    .push((channel, command, data1, data2));
            }
        }
        let mut midi = daw_core::MidiClip::new(vec![daw_core::MidiNote {
            expression: Some(NoteExpression {
                channel: Some(2),
                pitch: vec![
                    NoteExpressionPoint {
                        tick: 0,
                        value: 12_288,
                    },
                    NoteExpressionPoint {
                        tick: 480,
                        value: 8192,
                    },
                ],
                ..Default::default()
            }),
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(960),
            velocity: 100,
            muted: false,
        }]);
        let mut lane = ControllerLane::new(ControllerTarget::Cc(CC_SUSTAIN));
        lane.midi_channel = Some(1);
        lane.start_at_first = true;
        lane.set_point(480, ControllerTarget::Cc(CC_SUSTAIN).from_raw(127), true);
        lane.set_point(720, ControllerTarget::Cc(CC_SUSTAIN).from_raw(0), true);
        midi.controllers.push(lane);
        let clip = Clip {
            id: 1,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(960),
            kind: ClipKind::Midi(midi),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        let voice = SessionVoice::new(&clip);
        assert!(
            !voice.events.iter().any(|event| event.tick == 0
                && matches!(
                    event.message,
                    VoiceMessage::Member(1, LiveMidiMessage::ControlChange(64, 127))
                )),
            "late recorded sustain leaked to tick zero: {:?}",
            voice.events
        );
        assert!(voice.events.iter().any(|event| event.tick == 480
            && matches!(
                event.message,
                VoiceMessage::Member(1, LiveMidiMessage::ControlChange(64, 127))
            )));
        assert!(
            voice
                .resets
                .contains(&(1, LiveMidiMessage::ControlChange(64, 0))),
            "member sustain reset missing: {:?}",
            voice.resets
        );
        assert!(
            voice
                .resets
                .contains(&(2, LiveMidiMessage::PitchBend(8192))),
            "exclusive-end expression reset missing on interruption: {:?}",
            voice.resets
        );

        let log = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(SessionClock::new(&TempoMap::default(), 48_000).unwrap());
        let mut lane = SessionLane::new(clock, 0, vec![voice], None);
        let mut launch = SessionLaunch::new(0);
        launch.tracks[0] = TrackLaunch::Clip(1);
        lane.queue(&launch, 0);
        let mut source = Source::SoundFont {
            instrument: Box::new(Recorder {
                log: Arc::clone(&log),
            }),
        };
        let mut effects = crate::effects::EffectRack::default();
        let mut midi_fx = None;
        for frame in 0..=6_000 {
            lane.advance(frame, 48_000, &mut source, &mut effects, &mut midi_fx);
        }
        let mut stop = SessionLaunch::new(0);
        stop.tracks[0] = TrackLaunch::Stop;
        lane.queue(&stop, 6_001);
        lane.advance(6_001, 48_000, &mut source, &mut effects, &mut midi_fx);
        let messages = log.lock().unwrap().clone();
        assert!(
            messages.contains(&(2, 0xE0, 0, 64)),
            "interrupted clip must reset member bend before its later neutral point: {messages:?}"
        );
        assert!(
            messages.contains(&(1, 0xB0, 64, 0)),
            "interrupted clip must reset member sustain: {messages:?}"
        );
    }
}
