// SPDX-License-Identifier: GPL-3.0-or-later
//! Session intentions cross the control boundary as one fixed-size ring item.
//! The render thread chooses the grid line when it observes that item.
use crate::graph::{LaneClipPlacement, NodeSpec, Source, StereoFrame, deliver_live_midi};
use crate::live_plugin::LiveMidiMessage;
use crate::media::{MediaTransport, StreamedAsset};
use crate::midi_fx::{MidiFxChain, MidiFxEventBuffer};
use daw_core::{
    Clip, ClipKind, ControllerTarget, GroovePlan, PitchGrooves, TempoMap, clip_controller_events,
    groove_clip_notes, time::TempoTimeline,
};
use std::sync::{
    Arc,
    atomic::{AtomicU8, AtomicU64, Ordering},
};

mod streamed;
use streamed::StreamedLoop;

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
    pub grid_ticks: i64,
    pub tracks: [TrackLaunch; SESSION_TRACKS],
}

impl SessionLaunch {
    pub fn new(grid_ticks: i64) -> Self {
        Self {
            grid_ticks: grid_ticks.max(1),
            tracks: [TrackLaunch::Keep; SESSION_TRACKS],
        }
    }
}

#[derive(Debug)]
pub struct SessionClock(TempoTimeline);

impl SessionClock {
    pub fn new(map: &TempoMap, rate: u32) -> Result<Self, &'static str> {
        TempoTimeline::new(map, rate)
            .map(Self)
            .map_err(|_| "invalid Session clock")
    }
    pub fn frame(&self, tick: i64) -> u64 {
        self.0.frame_at_tick(tick)
    }
    fn tick(&self, frame: f64) -> f64 {
        self.0.position_at_frame(frame).0
    }
    fn next_grid(&self, frame: u64, step: i64) -> i64 {
        // A fractional inverse gives a fast estimate, but only the forward
        // conversion can decide which side of a rounded sample a tick is on.
        let last = i64::MAX / step;
        let estimate = ((self.tick(frame as f64 + 0.5) / step as f64).ceil() as i64).clamp(0, last);
        let is_future = |index| self.frame(index * step) > frame;
        let (mut low, mut high) = if is_future(estimate) {
            if estimate == 0 || !is_future(estimate - 1) {
                return estimate * step;
            }
            (0, estimate - 1)
        } else {
            if estimate < last && is_future(estimate + 1) {
                return (estimate + 1) * step;
            }
            (estimate.saturating_add(1).min(last), last)
        };
        while low < high {
            let mid = low + (high - low) / 2;
            if is_future(mid) {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        low * step
    }
}

#[derive(Debug, Default)]
pub struct SlotMeter {
    flags: AtomicU8,
    origin: AtomicU64,
    cycle_start: AtomicU64,
    cycle_end: AtomicU64,
}
impl SlotMeter {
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

/// One Session clip, prepared on the control thread: its sorted MIDI events,
/// controller rest values, loop length and, for audio, its looped source.
/// A [`SessionLane`] owns the voices and their playback state.
#[derive(Debug)]
pub struct SessionVoice {
    clip: u64,
    meter: Arc<SlotMeter>,
    events: Vec<NoteEvent>,
    scale_override: Option<daw_core::ScaleDefinition>,
    /// Rest values for the controllers this clip moves, sent when it stops.
    resets: Vec<LiveMidiMessage>,
    duration: i64,
    audio: Option<SessionAudio>,
}

#[derive(Debug)]
enum SessionAudio {
    Resident(Source),
    Streamed(Box<StreamedLoop>),
}

impl SessionAudio {
    fn sample(&mut self, frame: u64, rate: u32, block: u64) -> StereoFrame {
        match self {
            Self::Resident(source) => source.sample(frame, rate),
            Self::Streamed(source) => source.sample(frame, block),
        }
    }
}

impl SessionVoice {
    pub fn account_windows(&self, memory: &mut crate::media::MediaMemory) {
        if let Some(SessionAudio::Streamed(voice)) = &self.audio {
            voice.account_windows(memory);
        }
    }
    pub fn new(clip: &Clip) -> Self {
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
        let duration = clip.duration.ticks().max(1);
        let mut events = Vec::new();
        let mut resets = Vec::new();
        if let ClipKind::Midi(midi) = &clip.kind {
            for note in groove_clip_notes(&midi.notes, duration, 0, groove, pads, tempo) {
                events.push(NoteEvent {
                    tick: note.start,
                    message: VoiceMessage::NoteOn(note.pitch, note.velocity),
                });
                events.push(NoteEvent {
                    tick: note.end,
                    message: VoiceMessage::NoteOff(note.pitch),
                });
            }
            // Controller lanes are not swung. Each pass restarts from the
            // lane's value at tick 0, so a loop wrap restores the start.
            for event in clip_controller_events(&midi.controllers, duration, false) {
                events.push(NoteEvent {
                    tick: event.tick,
                    message: VoiceMessage::Midi(controller_message(event.target, event.raw)),
                });
            }
            for lane in &midi.controllers {
                if lane.target.resets_after_clip() && !lane.points.is_empty() {
                    let rest = lane.target.to_raw(lane.target.default_value());
                    resets.push(controller_message(lane.target, rest));
                }
            }
            events.sort_by_key(|e| (e.tick, e.order()));
        }
        Self {
            clip: clip.id,
            meter: Arc::new(SlotMeter::default()),
            events,
            scale_override: clip.scale_override,
            resets,
            duration,
            audio: None,
        }
    }

    /// Play this clip's audio through `source`, normally a
    /// [`Source::LoopedSamples`]; its anchor and loop length are set at
    /// every cycle start.
    pub fn with_audio(mut self, source: Source) -> Self {
        self.audio = Some(SessionAudio::Resident(source));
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
}

/// Length of every Session gain ramp.
pub const GATE_FRAMES: u8 = 128;

impl SessionLane {
    pub(crate) fn has_blocking_media(&self) -> bool {
        self.voices.iter().any(|voice| {
            matches!(&voice.audio, Some(SessionAudio::Resident(source)) if source.has_blocking_media())
        })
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
        for (i, voice) in voices.iter().enumerate() {
            let on = Some(i) == index;
            voice.meter.flags.store(u8::from(on), Ordering::Relaxed);
            voice
                .meter
                .origin
                .store(if on { origin } else { 0 }, Ordering::Relaxed);
        }
        let cycle_tick = clock.tick(origin as f64).round() as i64;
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
        }
    }

    /// Structural identity of this lane for state-preserving live swaps:
    /// track position, tempo clock and every clip's prepared content. Two
    /// lanes with the same key play identically from the same state.
    pub fn content_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.track.hash(&mut h);
        self.clock.0.hash(&mut h);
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
        for (new, old) in self.voices.iter_mut().zip(&mut old.voices) {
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

    pub(crate) fn queue(&mut self, launch: &SessionLaunch, now: u64) {
        let Some(action) = launch.tracks.get(self.track) else {
            return;
        };
        let target = match *action {
            TrackLaunch::Keep => return,
            TrackLaunch::Stop => Some(None),
            // An id this lane does not hold addresses no clip: stop.
            TrackLaunch::Clip(id) => Some(self.voices.binary_search_by_key(&id, |v| v.clip).ok()),
            TrackLaunch::Cancel => None,
        };
        let previous = self.pending.and_then(|(_, _, target)| target);
        self.pending = target
            .filter(|&target| target != self.active)
            .map(|target| {
                let tick = self.clock.next_grid(now, launch.grid_ticks.max(1));
                (self.clock.frame(tick), tick, target)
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
        let voice = &mut self.voices[index];
        self.cycle_end = self
            .clock
            .frame(self.cycle_tick.saturating_add(voice.duration))
            .max(frame.saturating_add(1));
        match &mut voice.audio {
            Some(SessionAudio::Resident(Source::LoopedSamples {
                start_frame,
                loop_frames,
                ..
            })) => {
                *start_frame = frame;
                *loop_frames = self.cycle_end - frame;
            }
            Some(SessionAudio::Streamed(source)) => {
                source.begin_cycle(frame, self.cycle_end - frame);
            }
            _ => {}
        }
        voice
            .meter
            .cycle_end
            .store(self.cycle_end, Ordering::Relaxed);
        voice.meter.cycle_start.store(frame, Ordering::Release);
        self.next_event = 0;
        self.update_next_event(index);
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
            match event.message {
                VoiceMessage::NoteOn(pitch, velocity) => {
                    emit_midi_scaled(
                        midi_fx,
                        frame,
                        LiveMidiMessage::NoteOn(pitch, velocity),
                        source,
                        effects,
                        rate,
                        self.voices[index].scale_override,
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
            }
            self.next_event += 1;
            self.update_next_event(index);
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
        for &message in &self.voices[index].resets {
            emit_midi(midi_fx, frame, message, source, effects, rate);
        }
    }

    /// Advance one frame: apply a due launch, emit the active clip's MIDI and
    /// mix its audio. Returns the track gate (applied after the effects) and
    /// the lane's audio for this frame (added to the node's source).
    pub(crate) fn advance(
        &mut self,
        frame: u64,
        rate: u32,
        source: &mut Source,
        effects: &mut crate::effects::EffectRack,
        midi_fx: &mut Option<Box<MidiFxChain>>,
    ) -> (f32, StereoFrame) {
        if let Some((at, tick, target)) = self.pending
            && frame >= at
        {
            self.pending = None;
            let previous = self.active;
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
                self.cycle_tick = tick;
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
            }
            self.publish(previous);
            self.publish(target);
        }
        let mut audio = StereoFrame::ZERO;
        if let Some(index) = self.active {
            if self.cycle_end == 0 {
                self.begin_cycle(index, frame);
            }
            self.emit_due(index, frame, rate, source, effects, midi_fx);
            if frame >= self.cycle_end {
                self.cycle_tick = self.cycle_tick.saturating_add(self.voices[index].duration);
                self.begin_cycle(index, frame);
                self.emit_due(index, frame, rate, source, effects, midi_fx);
            }
            self.envelope = self.envelope.saturating_add(1).min(GATE_FRAMES);
            if let Some(looped) = &mut self.voices[index].audio {
                self.fade_in = self.fade_in.saturating_add(1).min(GATE_FRAMES);
                audio = looped
                    .sample(frame, rate, self.block)
                    .scaled(f32::from(self.fade_in) / f32::from(GATE_FRAMES));
            }
        } else {
            self.envelope = self.envelope.saturating_sub(1);
        }
        if let Some((index, gain, falling)) = &mut self.outgoing {
            if *falling {
                *gain = gain.saturating_sub(1);
            }
            if let Some(looped) = &mut self.voices[*index].audio {
                audio.add(
                    looped
                        .sample(frame, rate, self.block)
                        .scaled(f32::from(*gain) / f32::from(GATE_FRAMES)),
                );
            }
            if *gain == 0 || self.envelope == 0 {
                self.outgoing = None;
            }
        }
        (f32::from(self.envelope) / f32::from(GATE_FRAMES), audio)
    }

    pub(crate) fn begin_block(&mut self) {
        self.block = self.block.wrapping_add(1);
    }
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
    emit_midi_scaled(midi_fx, frame, message, source, effects, rate, None);
}

fn emit_midi_scaled(
    midi_fx: &mut Option<Box<MidiFxChain>>,
    frame: u64,
    message: LiveMidiMessage,
    source: &mut Source,
    effects: &mut crate::effects::EffectRack,
    rate: u32,
    scale: Option<daw_core::ScaleDefinition>,
) {
    let Some(chain) = midi_fx else {
        deliver_live_midi(source, effects, 0, message, rate);
        return;
    };
    let mut output = MidiFxEventBuffer::default();
    chain.input_with_scale(frame, 0, message, scale, &mut output);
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
    fn grooved_session_voice_swings_off_beats_and_keeps_every_note() {
        use daw_core::{GrooveGrid, MidiClip, MidiNote};
        let map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let notes = (0..16)
            .map(|i| MidiNote {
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

    #[test]
    fn session_controllers_are_not_swung_and_reset_when_the_clip_stops() {
        use daw_core::{GrooveGrid, MidiClip, MidiNote};
        let map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let mut midi = MidiClip::new(vec![MidiNote {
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
        assert!(voice.resets.contains(&LiveMidiMessage::PitchBend(8192)));
        assert!(
            voice
                .resets
                .contains(&LiveMidiMessage::ControlChange(64, 0))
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
}
