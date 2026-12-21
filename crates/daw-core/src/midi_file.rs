// SPDX-License-Identifier: GPL-3.0-or-later
//! Standard MIDI File import and export (via the Unlicense `midly` crate).
//!
//! Import turns every (track, channel) pair that carries notes or controller
//! data into one [`ImportedMidiTrack`] with notes, CC, pitch-bend and channel
//! pressure lanes, rescaled to Rusty's PPQ. Export writes a Type 1 file at PPQ
//! 960 with a conductor track (tempo and time signature) and one track per
//! Rusty MIDI track.

use std::collections::BTreeMap;

use midly::num::{u4, u7, u14, u15, u24, u28};
use midly::{
    Format, Header, MetaMessage, MidiMessage, PitchBend, Smf, Timing, TrackEvent, TrackEventKind,
};

use crate::controllers::{
    ControllerLane, ControllerTarget, DEFAULT_PITCH_BEND_RANGE, clip_controller_events,
    clip_reset_events_for_notes, effective_clip_reset_notes, pitch_bend_range_rpn,
};
use crate::model::{MidiClip, MidiNote, push_note_expression_point};
use crate::time::{MusicalTime, PPQ};

/// General MIDI percussion channel (channel 10, zero based 9).
pub const GM_DRUM_CHANNEL: u8 = 9;

#[derive(Clone, Debug, PartialEq)]
pub struct ImportedMidiTrack {
    pub name: String,
    /// Zero-based MIDI channel.
    pub channel: u8,
    pub program: Option<u8>,
    /// Bend range found in an RPN 0 message, if the file sets one.
    pub pitch_bend_range: Option<u8>,
    pub clip: MidiClip,
    /// Clip-relative end of the last event, in Rusty ticks.
    pub length_ticks: i64,
}

impl ImportedMidiTrack {
    pub fn is_drums(&self) -> bool {
        self.channel == GM_DRUM_CHANNEL
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImportedMidi {
    /// First tempo in the file (120 BPM when it has none).
    pub bpm: f64,
    /// First time signature, `(numerator, denominator)`.
    pub time_signature: Option<(u8, u8)>,
    pub tracks: Vec<ImportedMidiTrack>,
}

/// Controllers that configure the synth rather than perform: RPN/NRPN and
/// data entry, bank select and channel-mode messages. They are not lanes.
fn is_setup_controller(cc: u8) -> bool {
    matches!(cc, 0 | 6 | 32 | 38 | 96..=101 | 120..=127)
}

/// What one (track, channel) yields: name, program, bend range, clip, length.
type Finished = (Option<String>, Option<u8>, Option<u8>, MidiClip, i64);

/// Append one discrete MIDI-derived gesture while anchoring the prior value
/// one tick earlier, so linear playback/export interpolation cannot invent
/// intermediate gestures before the actual MIDI timestamp.
fn push_discrete_note_point(
    points: &mut Vec<crate::model::NoteExpressionPoint>,
    tick: i64,
    value: u16,
) {
    if let Some((last_tick, last_value)) = points.last().map(|p| (p.tick, p.value)) {
        if tick <= last_tick {
            push_note_expression_point(points, tick, value);
            return;
        }
        if last_value == value {
            return;
        }
        if tick > 0 {
            push_note_expression_point(points, tick - 1, last_value);
        }
    }
    push_note_expression_point(points, tick, value);
}

struct HeldNote {
    start: i64,
    velocity: u8,
    expression: Option<crate::model::NoteExpression>,
}

#[derive(Default)]
struct Builder {
    name: Option<String>,
    program: Option<u8>,
    notes: Vec<MidiNote>,
    channel: u8,
    held: BTreeMap<u8, Vec<HeldNote>>,
    lanes: BTreeMap<ControllerTarget, ControllerLane>,
    rpn: (u8, u8),
    bend_range: Option<u8>,
    channel_bend: u16,
    channel_timbre: u8,
    channel_pressure: u8,
    bend_seen: bool,
    timbre_seen: bool,
    pressure_seen: bool,
    /// Which note-expression targets (pitch, pressure, timbre) have at least
    /// one gesture attached to a held member note. Nonzero-channel gestures
    /// with no held note stay ordinary channel automation lanes.
    note_expression_used: [bool; 3],
    last_tick: i64,
    /// Last instantaneous controller/pressure event tick, so a final event
    /// at the MIDI file's end remains inside the half-open clip window.
    last_instant_tick: Option<i64>,
}

impl Builder {
    fn expression_channel(&self) -> Option<u8> {
        (self.channel > 0).then_some(self.channel)
    }

    fn append_held_curve(&mut self, key: Option<u8>, curve: u8, tick: i64, value: u16) -> bool {
        let channel = self.expression_channel();
        let mut used = false;
        for (&pitch, notes) in &mut self.held {
            if key.is_some_and(|wanted| wanted != pitch) {
                continue;
            }
            for held in notes {
                let point_tick = tick.saturating_sub(held.start);
                let expression =
                    held.expression
                        .get_or_insert_with(|| crate::model::NoteExpression {
                            channel,
                            ..Default::default()
                        });
                let points = match curve {
                    0 => &mut expression.pitch,
                    1 => &mut expression.pressure,
                    _ => &mut expression.timbre,
                };
                push_discrete_note_point(points, point_tick, value);
                used = true;
            }
        }
        if used && channel.is_some() {
            let index = match curve {
                0 => 0,
                1 => 1,
                _ => 2,
            };
            self.note_expression_used[index] = true;
        }
        used
    }

    fn close(&mut self, key: u8, tick: i64) {
        if let Some(stack) = self.held.get_mut(&key)
            && !stack.is_empty()
        {
            // First in, first out: overlapping same-pitch notes end in order.
            let held = stack.remove(0);
            let duration = (tick - held.start).max(1);
            let expression = held
                .expression
                .map(|expression| expression.cropped(0, duration));
            self.notes.push(MidiNote {
                expression,
                step: Default::default(),
                pitch: key,
                start: MusicalTime::from_ticks(held.start),
                duration: MusicalTime::from_ticks(duration),
                velocity: held.velocity.clamp(1, 127),
                muted: false,
            });
        }
    }

    fn controller(&mut self, target: ControllerTarget, tick: i64, raw: u16) {
        let lane = self.lanes.entry(target).or_insert_with(|| {
            let mut lane = ControllerLane::new(target);
            lane.start_at_first = true;
            lane
        });
        let value = target.from_raw(raw);
        lane.set_point(tick, value, true);
    }

    fn reset_held_expression(&mut self, tick: i64) {
        for notes in self.held.values_mut() {
            for held in notes {
                let Some(expression) = &mut held.expression else {
                    continue;
                };
                let local = tick.saturating_sub(held.start);
                let reset = |points: &mut Vec<crate::model::NoteExpressionPoint>, neutral| {
                    if !points.is_empty() {
                        push_discrete_note_point(points, local, neutral);
                    }
                };
                reset(&mut expression.pitch, 8192);
                reset(&mut expression.pressure, 0);
                reset(&mut expression.timbre, 64);
            }
        }
    }

    fn reset_lane(&mut self, target: ControllerTarget, raw: u16, tick: i64) {
        let Some(lane) = self.lanes.get_mut(&target) else {
            return;
        };
        if lane
            .points
            .last()
            .is_some_and(|point| target.to_raw(point.value) != raw)
        {
            lane.set_point(tick, target.from_raw(raw), true);
        }
    }

    fn finish(mut self, end: i64) -> Option<Finished> {
        let keys: Vec<u8> = self.held.keys().copied().collect();
        for key in keys {
            while self.held.get(&key).is_some_and(|s| !s.is_empty()) {
                self.close(key, end.max(self.last_tick));
            }
        }
        if self.channel > 0 && !self.note_expression_used.iter().any(|used| *used) {
            // No gesture was ever attached to a held member note: keep the
            // ordinary channel automation lanes and drop the pre-note
            // expression snapshots seeded onto notes.
            for note in &mut self.notes {
                note.expression = None;
            }
        }
        if self.notes.is_empty() && self.lanes.is_empty() {
            return None;
        }
        self.notes.sort_by_key(|n| (n.start.ticks(), n.pitch));
        let instant_end = self
            .last_instant_tick
            .map_or(0, |tick| tick.saturating_add(1));
        let length = self
            .notes
            .iter()
            .map(|n| n.start.ticks() + n.duration.ticks())
            .max()
            .unwrap_or(0)
            .max(self.last_tick)
            .max(instant_end);
        let clip = MidiClip {
            notes: self.notes,
            controllers: self.lanes.into_values().collect(),
            midi_channel: Some(self.channel),
            step_view: None,
        };
        Some((self.name, self.program, self.bend_range, clip, length))
    }
}

fn text(bytes: &[u8]) -> Option<String> {
    let name = String::from_utf8_lossy(bytes).trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// Parse a .mid/.midi file.
pub fn import_midi(bytes: &[u8]) -> Result<ImportedMidi, String> {
    let smf = Smf::parse(bytes).map_err(|e| format!("Not a readable MIDI file: {e}"))?;
    let mut bpm = None;
    let mut time_signature = None;
    // Ticks per second for SMPTE-timed files, converted through 120 BPM.
    let scale: Box<dyn Fn(u64) -> i64> = match smf.header.timing {
        Timing::Metrical(ppq) => {
            let ppq = u64::from(ppq.as_int().max(1));
            Box::new(move |t: u64| {
                ((t as u128 * PPQ as u128 + ppq as u128 / 2) / ppq as u128) as i64
            })
        }
        Timing::Timecode(fps, sub) => {
            let per_second = f64::from(fps.as_f32()) * f64::from(sub.max(1));
            Box::new(move |t: u64| (t as f64 / per_second * 2.0 * PPQ as f64).round() as i64)
        }
    };
    let mut out = Vec::new();
    for (index, track) in smf.tracks.iter().enumerate() {
        let mut channels: BTreeMap<u8, Builder> = BTreeMap::new();
        let mut track_name = None;
        let mut raw_tick = 0_u64;
        let mut end = 0_i64;
        for event in track {
            raw_tick += u64::from(event.delta.as_int());
            let tick = scale(raw_tick);
            end = tick;
            match event.kind {
                TrackEventKind::Meta(MetaMessage::Tempo(us)) => {
                    if bpm.is_none() && us.as_int() > 0 {
                        bpm = Some(60_000_000.0 / f64::from(us.as_int()));
                    }
                }
                TrackEventKind::Meta(MetaMessage::TimeSignature(num, den, _, _)) => {
                    if time_signature.is_none() && num > 0 && den < 8 {
                        time_signature = Some((num, 1_u8 << den));
                    }
                }
                TrackEventKind::Meta(MetaMessage::TrackName(name)) => {
                    if track_name.is_none() {
                        track_name = text(name);
                    }
                }
                TrackEventKind::Midi { channel, message } => {
                    let b = channels.entry(channel.as_int()).or_default();
                    b.channel = channel.as_int();
                    b.last_tick = b.last_tick.max(tick);
                    match message {
                        MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                            let expression = (b.channel > 0
                                && (b.bend_seen || b.timbre_seen || b.pressure_seen))
                                .then(|| {
                                    use crate::model::{NoteExpression, NoteExpressionPoint};
                                    NoteExpression {
                                        channel: b.expression_channel(),
                                        pitch: if b.bend_seen {
                                            vec![NoteExpressionPoint {
                                                tick: 0,
                                                value: b.channel_bend,
                                            }]
                                        } else {
                                            Vec::new()
                                        },
                                        pressure: if b.pressure_seen {
                                            vec![NoteExpressionPoint {
                                                tick: 0,
                                                value: u16::from(b.channel_pressure),
                                            }]
                                        } else {
                                            Vec::new()
                                        },
                                        timbre: if b.timbre_seen {
                                            vec![NoteExpressionPoint {
                                                tick: 0,
                                                value: u16::from(b.channel_timbre),
                                            }]
                                        } else {
                                            Vec::new()
                                        },
                                    }
                                });
                            b.held.entry(key.as_int()).or_default().push(HeldNote {
                                start: tick,
                                velocity: vel.as_int(),
                                expression,
                            });
                        }
                        MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => {
                            b.close(key.as_int(), tick);
                        }
                        MidiMessage::Controller { controller, value } => {
                            let (cc, value) = (controller.as_int(), value.as_int());
                            b.last_instant_tick =
                                Some(b.last_instant_tick.map_or(tick, |last| last.max(tick)));
                            match cc {
                                101 => b.rpn.0 = value,
                                100 => b.rpn.1 = value,
                                6 if b.rpn == (0, 0) => b.bend_range = Some(value.clamp(1, 48)),
                                121 => {
                                    // Reset All Controllers: held curves and
                                    // future snapshots return to neutral while
                                    // configured bend sensitivity survives.
                                    b.reset_held_expression(tick);
                                    b.channel_bend = 8192;
                                    b.channel_pressure = 0;
                                    b.channel_timbre = 64;
                                    b.rpn = (127, 127);
                                    for (target, raw) in [
                                        (ControllerTarget::PitchBend, 8192),
                                        (ControllerTarget::ChannelPressure, 0),
                                        (ControllerTarget::Cc(1), 0),
                                        (ControllerTarget::Cc(11), 127),
                                        (ControllerTarget::Cc(64), 0),
                                    ] {
                                        b.reset_lane(target, raw, tick);
                                    }
                                    if b.channel > 0 {
                                        b.reset_lane(ControllerTarget::Cc(74), 64, tick);
                                    }
                                }
                                _ if is_setup_controller(cc) => {}
                                74 if b.channel > 0 => {
                                    b.channel_timbre = value;
                                    b.timbre_seen = true;
                                    if !b.append_held_curve(None, 2, tick, u16::from(value)) {
                                        b.controller(
                                            ControllerTarget::Cc(74),
                                            tick,
                                            u16::from(value),
                                        );
                                    }
                                }
                                _ => b.controller(ControllerTarget::Cc(cc), tick, u16::from(value)),
                            }
                        }
                        MidiMessage::PitchBend { bend } => {
                            b.last_instant_tick =
                                Some(b.last_instant_tick.map_or(tick, |last| last.max(tick)));
                            let value = bend.0.as_int();
                            if b.channel > 0 {
                                b.channel_bend = value;
                                b.bend_seen = true;
                                if !b.append_held_curve(None, 0, tick, value) {
                                    b.controller(ControllerTarget::PitchBend, tick, value);
                                }
                            } else {
                                b.controller(ControllerTarget::PitchBend, tick, value);
                            }
                        }
                        MidiMessage::ChannelAftertouch { vel } => {
                            b.last_instant_tick =
                                Some(b.last_instant_tick.map_or(tick, |last| last.max(tick)));
                            let value = vel.as_int();
                            if b.channel > 0 {
                                b.channel_pressure = value;
                                b.pressure_seen = true;
                                if !b.append_held_curve(None, 1, tick, u16::from(value)) {
                                    b.controller(
                                        ControllerTarget::ChannelPressure,
                                        tick,
                                        u16::from(value),
                                    );
                                }
                            } else {
                                b.controller(
                                    ControllerTarget::ChannelPressure,
                                    tick,
                                    u16::from(value),
                                );
                            }
                        }
                        MidiMessage::ProgramChange { program } => {
                            b.program.get_or_insert(program.as_int());
                        }
                        MidiMessage::Aftertouch { key, vel } => {
                            b.last_instant_tick =
                                Some(b.last_instant_tick.map_or(tick, |last| last.max(tick)));
                            let _ = b.append_held_curve(
                                Some(key.as_int()),
                                1,
                                tick,
                                u16::from(vel.as_int()),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        let several = channels.len() > 1;
        for (channel, builder) in channels {
            let Some((name, program, bend_range, clip, length)) = builder.finish(end) else {
                continue;
            };
            let base = name.or_else(|| track_name.clone()).unwrap_or_else(|| {
                if channel == GM_DRUM_CHANNEL {
                    "Drums".into()
                } else {
                    format!("MIDI {}", index + 1)
                }
            });
            let name = if several {
                format!("{base} ch{}", channel + 1)
            } else {
                base
            };
            out.push(ImportedMidiTrack {
                name,
                channel,
                program,
                pitch_bend_range: bend_range,
                clip,
                length_ticks: length,
            });
        }
    }
    if out.is_empty() {
        return Err("The MIDI file has no notes or controller data".into());
    }
    Ok(ImportedMidi {
        bpm: bpm.unwrap_or(120.0),
        time_signature,
        tracks: out,
    })
}

/// One Rusty track to write: its clips placed at absolute song ticks.
pub struct ExportMidiTrack<'a> {
    pub name: &'a str,
    /// Zero-based MIDI channel.
    pub channel: u8,
    pub pitch_bend_range: u8,
    /// `(clip start tick, clip length ticks, clip)`.
    pub clips: Vec<(i64, i64, &'a MidiClip)>,
}

/// Note-on precedes key pressure so a receiver can address the new note.
fn order(message: &MidiMessage) -> u8 {
    match message {
        MidiMessage::NoteOff { .. } => 0,
        MidiMessage::NoteOn { .. } => 2,
        MidiMessage::Aftertouch { .. } => 3,
        _ => 1,
    }
}

fn u7c(value: u16) -> u7 {
    u7::new(value.min(127) as u8)
}

/// Write a Type 1 Standard MIDI File at PPQ 960. Muted notes and notes
/// beyond a clip's end are left out, as in playback.
pub fn export_midi(
    bpm: f64,
    time_signature: (u8, u8),
    tracks: &[ExportMidiTrack<'_>],
) -> Result<Vec<u8>, String> {
    let mut smf = Smf::new(Header::new(
        Format::Parallel,
        Timing::Metrical(u15::new(PPQ as u16)),
    ));
    let tempo = (60_000_000.0 / bpm.clamp(10.0, 999.0)).round() as u32;
    let den_pow = time_signature.1.max(1).trailing_zeros() as u8;
    smf.tracks.push(vec![
        TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::Tempo(u24::new(tempo))),
        },
        TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::TimeSignature(
                time_signature.0.max(1),
                den_pow,
                24,
                8,
            )),
        },
        TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        },
    ]);
    for track in tracks {
        let channel = u4::new(track.channel.min(15));
        let mut timed: Vec<(i64, u4, MidiMessage)> = Vec::new();
        let mut range_channels = [false; 16];
        if track.pitch_bend_range != DEFAULT_PITCH_BEND_RANGE {
            range_channels[usize::from(channel.as_int())] = true;
        }
        for &(_, _, clip) in &track.clips {
            if track.pitch_bend_range != DEFAULT_PITCH_BEND_RANGE
                && let Some(midi_channel) = clip.midi_channel
            {
                range_channels[usize::from(midi_channel.min(15))] = true;
            }
            for note in &clip.notes {
                if let Some(expression) = &note.expression {
                    // Playback treats an expression without a member channel
                    // as master channel 0; keep SMF export on that channel
                    // even when the enclosing track is exported on another.
                    let channel = expression.channel.unwrap_or(0).min(15);
                    range_channels[usize::from(channel)] = true;
                }
            }
        }
        for (index, enabled) in range_channels.into_iter().enumerate() {
            if !enabled {
                continue;
            }
            for (cc, value) in pitch_bend_range_rpn(track.pitch_bend_range) {
                timed.push((
                    0,
                    u4::new(index as u8),
                    MidiMessage::Controller {
                        controller: u7::new(cc),
                        value: u7::new(value),
                    },
                ));
            }
        }
        let mut clips = track.clips.clone();
        clips.sort_by_key(|&(start, _, _)| start);
        for &(start, len, clip) in &clips {
            let len = len.max(1);
            let clip_channel = clip
                .midi_channel
                .map(|midi_channel| u4::new(midi_channel.min(15)));
            let default_channel = track.channel.min(15);
            let effective_notes = effective_clip_reset_notes(clip, len);
            // Unowned lane controllers precede note-owned expression on a
            // shared tick so Arrangement, Session and SMF export converge on
            // the same effective controller state. Shared resets derive from
            // the notes and lanes this export path actually emits.
            for event in clip_controller_events(&clip.controllers, len, false)
                .into_iter()
                .chain(clip_reset_events_for_notes(
                    clip,
                    len,
                    &effective_notes,
                    default_channel,
                ))
            {
                let message = match event.target {
                    ControllerTarget::Cc(cc) => MidiMessage::Controller {
                        controller: u7c(u16::from(cc)),
                        value: u7c(event.raw),
                    },
                    ControllerTarget::PitchBend => MidiMessage::PitchBend {
                        bend: PitchBend(u14::new(event.raw.min(16_383))),
                    },
                    ControllerTarget::ChannelPressure => MidiMessage::ChannelAftertouch {
                        vel: u7c(event.raw),
                    },
                };
                let event_channel = match event.midi_channel {
                    Some(midi_channel) => u4::new(midi_channel.min(15)),
                    None => clip_channel.unwrap_or(channel),
                };
                timed.push((start + event.tick, event_channel, message));
            }
            for &(index, on, off) in &effective_notes {
                let note = &clip.notes[index];
                let expression = note.expression.as_ref();
                let note_channel = match expression {
                    Some(expression) => u4::new(expression.channel.unwrap_or(0).min(15)),
                    None => clip_channel.unwrap_or(channel),
                };
                timed.push((
                    start + on,
                    note_channel,
                    MidiMessage::NoteOn {
                        key: u7c(u16::from(note.pitch)),
                        vel: u7c(u16::from(note.velocity.max(1))),
                    },
                ));
                timed.push((
                    start + off,
                    note_channel,
                    MidiMessage::NoteOff {
                        key: u7c(u16::from(note.pitch)),
                        vel: u7::new(0),
                    },
                ));
                if let Some(expression) = expression {
                    for (offset, value) in expression.events(off.saturating_sub(on)) {
                        use crate::model::NoteExpressionKind;
                        let message = match value {
                            NoteExpressionKind::Pitch(value) => MidiMessage::PitchBend {
                                bend: PitchBend(u14::new(value.min(16_383))),
                            },
                            NoteExpressionKind::Pressure(value) => MidiMessage::Aftertouch {
                                key: u7c(u16::from(note.pitch)),
                                vel: u7::new(value),
                            },
                            NoteExpressionKind::Timbre(value) => MidiMessage::Controller {
                                controller: u7::new(74),
                                value: u7::new(value),
                            },
                        };
                        timed.push((start + on + offset, note_channel, message));
                    }
                }
            }
        }
        timed.sort_by_key(|(tick, _, message)| (*tick, order(message)));
        let mut events = vec![TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::TrackName(track.name.as_bytes())),
        }];
        let mut previous = 0_i64;
        for (tick, channel, message) in timed {
            let tick = tick.max(0);
            let delta = u32::try_from(tick - previous)
                .ok()
                .filter(|d| *d < 1 << 28)
                .ok_or("A MIDI event is too far from the previous one")?;
            previous = tick;
            events.push(TrackEvent {
                delta: u28::new(delta),
                kind: TrackEventKind::Midi { channel, message },
            });
        }
        events.push(TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        });
        smf.tracks.push(events);
    }
    let mut bytes = Vec::new();
    smf.write_std(&mut bytes)
        .map_err(|e| format!("Could not encode the MIDI file: {e}"))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(pitch: u8, start: i64, duration: i64, velocity: u8) -> MidiNote {
        MidiNote {
            expression: None,
            step: Default::default(),
            pitch,
            start: MusicalTime::from_ticks(start),
            duration: MusicalTime::from_ticks(duration),
            velocity,
            muted: false,
        }
    }

    #[test]
    fn export_preserves_member_channels_and_poly_pressure() {
        use crate::model::{NoteExpression, NoteExpressionPoint};
        let make_note = |channel, pressure| {
            let mut note = note(60, 0, PPQ, 100);
            note.expression = Some(NoteExpression {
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
            });
            note
        };
        let clip = MidiClip::new(vec![make_note(1, 50), make_note(2, 70)]);
        let tracks = [ExportMidiTrack {
            name: "Keys",
            channel: 0,
            pitch_bend_range: DEFAULT_PITCH_BEND_RANGE,
            clips: vec![(0, PPQ * 2, &clip)],
        }];
        let bytes = export_midi(120.0, (4, 4), &tracks).unwrap();
        let smf = Smf::parse(&bytes).unwrap();
        let messages: Vec<_> = smf.tracks[1]
            .iter()
            .filter_map(|event| match event.kind {
                TrackEventKind::Midi {
                    message: MidiMessage::Controller { controller, .. },
                    ..
                } if is_setup_controller(controller.as_int()) => None,
                TrackEventKind::Midi { channel, message } => Some((channel.as_int(), message)),
                _ => None,
            })
            .collect();
        assert_eq!(
            messages,
            vec![
                (
                    1,
                    MidiMessage::PitchBend {
                        bend: PitchBend(u14::new(8192))
                    }
                ),
                (
                    1,
                    MidiMessage::Controller {
                        controller: u7::new(74),
                        value: u7::new(64)
                    }
                ),
                (
                    2,
                    MidiMessage::PitchBend {
                        bend: PitchBend(u14::new(8192))
                    }
                ),
                (
                    2,
                    MidiMessage::Controller {
                        controller: u7::new(74),
                        value: u7::new(64)
                    }
                ),
                (
                    1,
                    MidiMessage::NoteOn {
                        key: u7::new(60),
                        vel: u7::new(100)
                    }
                ),
                (
                    2,
                    MidiMessage::NoteOn {
                        key: u7::new(60),
                        vel: u7::new(100)
                    }
                ),
                (
                    1,
                    MidiMessage::Aftertouch {
                        key: u7::new(60),
                        vel: u7::new(50)
                    }
                ),
                (
                    2,
                    MidiMessage::Aftertouch {
                        key: u7::new(60),
                        vel: u7::new(70)
                    }
                ),
                (
                    1,
                    MidiMessage::Aftertouch {
                        key: u7::new(60),
                        vel: u7::new(51)
                    }
                ),
                (
                    2,
                    MidiMessage::Aftertouch {
                        key: u7::new(60),
                        vel: u7::new(71)
                    }
                ),
                (
                    1,
                    MidiMessage::NoteOff {
                        key: u7::new(60),
                        vel: u7::new(0)
                    }
                ),
                (
                    2,
                    MidiMessage::NoteOff {
                        key: u7::new(60),
                        vel: u7::new(0)
                    }
                ),
            ]
        );
        let imported = import_midi(&bytes).unwrap();
        assert_eq!(imported.tracks.len(), 2);
        for (channel, pressure) in [(1, 50), (2, 70)] {
            let track = imported
                .tracks
                .iter()
                .find(|track| track.channel == channel)
                .unwrap();
            let expression = track.clip.notes[0].expression.as_ref().unwrap();
            assert_eq!(expression.channel, Some(channel));
            assert_eq!(
                expression
                    .pressure
                    .iter()
                    .map(|point| point.value)
                    .collect::<Vec<_>>(),
                [pressure, pressure, pressure + 1],
                "discrete import keeps the pre-gesture hold anchor"
            );
            assert_eq!(
                expression
                    .pressure
                    .iter()
                    .map(|point| point.tick)
                    .collect::<Vec<_>>(),
                [0, PPQ / 2 - 1, PPQ / 2]
            );
        }
    }

    #[test]
    fn export_preserves_member_pitch_pressure_and_timbre_round_trip() {
        use crate::model::{NoteExpression, NoteExpressionPoint};
        let make_note = |channel, bend, pressure, timbre| {
            let mut note = note(60, 0, PPQ, 100);
            note.expression = Some(NoteExpression {
                channel: Some(channel),
                pitch: vec![
                    NoteExpressionPoint {
                        tick: 0,
                        value: bend,
                    },
                    NoteExpressionPoint {
                        tick: PPQ / 2,
                        value: bend.saturating_add(100),
                    },
                ],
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
                timbre: vec![
                    NoteExpressionPoint {
                        tick: 0,
                        value: timbre,
                    },
                    NoteExpressionPoint {
                        tick: PPQ / 2,
                        value: timbre + 1,
                    },
                ],
            });
            note
        };
        let clip = MidiClip::new(vec![make_note(1, 8000, 50, 40), make_note(2, 9000, 70, 90)]);
        let tracks = [ExportMidiTrack {
            name: "Keys",
            channel: 0,
            pitch_bend_range: 12,
            clips: vec![(0, 2 * PPQ, &clip)],
        }];
        let bytes = export_midi(120.0, (4, 4), &tracks).unwrap();
        let imported = import_midi(&bytes).unwrap();
        assert_eq!(imported.tracks.len(), 2);
        for (channel, bend, pressure, timbre) in [(1, 8000, 50, 40), (2, 9000, 70, 90)] {
            let track = imported
                .tracks
                .iter()
                .find(|track| track.channel == channel)
                .unwrap();
            assert_eq!(track.pitch_bend_range, Some(12));
            let expression = track.clip.notes[0].expression.as_ref().unwrap();
            assert_eq!(expression.channel, Some(channel));
            let pitch = &expression.pitch;
            assert_eq!(pitch.first().unwrap().value, bend);
            assert_eq!(pitch.last().unwrap().value, bend + 100);
            assert_eq!(pitch.last().unwrap().tick, PPQ / 2);
            assert!(
                pitch.windows(2).all(|pair| {
                    pair[0].tick < pair[1].tick
                        && pair[0].value <= pair[1].value
                        && pair[1].value <= bend + 100
                }),
                "pitch ramp stays ordered and bounded"
            );
            assert_eq!(
                expression
                    .pressure
                    .iter()
                    .map(|point| point.value)
                    .collect::<Vec<_>>(),
                [pressure, pressure, pressure + 1]
            );
            assert_eq!(
                expression
                    .timbre
                    .iter()
                    .map(|point| point.value)
                    .collect::<Vec<_>>(),
                [timbre, timbre, timbre + 1]
            );
            assert_eq!(
                expression
                    .pressure
                    .iter()
                    .map(|point| point.tick)
                    .collect::<Vec<_>>(),
                [0, PPQ / 2 - 1, PPQ / 2]
            );
            assert_eq!(
                expression
                    .timbre
                    .iter()
                    .map(|point| point.tick)
                    .collect::<Vec<_>>(),
                [0, PPQ / 2 - 1, PPQ / 2]
            );
        }
    }

    #[test]
    fn export_import_round_trip_keeps_notes_cc_bend_and_tempo() {
        let mut clip = MidiClip::new(vec![
            note(60, 0, PPQ, 100),
            note(64, 0, PPQ, 70),
            note(67, PPQ, PPQ / 2, 127),
        ]);
        let mut bend = ControllerLane::new(ControllerTarget::PitchBend);
        bend.set_point(0, 0.5, false);
        bend.set_point(PPQ, 1.0, false);
        clip.controllers.push(bend.clone());
        clip.controller_mut(ControllerTarget::Cc(1))
            .set_point(PPQ / 2, 0.75, true);
        let tracks = [ExportMidiTrack {
            name: "Keys",
            channel: 0,
            pitch_bend_range: 12,
            clips: vec![(4 * PPQ, 2 * PPQ, &clip)],
        }];
        let bytes = export_midi(97.0, (3, 4), &tracks).unwrap();
        let imported = import_midi(&bytes).unwrap();
        assert!((imported.bpm - 97.0).abs() < 0.01);
        assert_eq!(imported.time_signature, Some((3, 4)));
        assert_eq!(imported.tracks.len(), 1);
        let track = &imported.tracks[0];
        assert_eq!(track.name, "Keys");
        assert_eq!(track.pitch_bend_range, Some(12));
        // Exported at absolute song time: shift back by the clip start.
        let notes: Vec<_> = track
            .clip
            .notes
            .iter()
            .map(|n| {
                (
                    n.pitch,
                    n.start.ticks() - 4 * PPQ,
                    n.duration.ticks(),
                    n.velocity,
                )
            })
            .collect();
        assert_eq!(
            notes,
            vec![(60, 0, PPQ, 100), (64, 0, PPQ, 70), (67, PPQ, PPQ / 2, 127)]
        );
        let bend_in = track.clip.controller(ControllerTarget::PitchBend).unwrap();
        for tick in [0, PPQ / 4, PPQ / 2, PPQ - 30] {
            let want = ControllerTarget::PitchBend.to_raw(bend.value_at(tick).unwrap());
            let got = ControllerTarget::PitchBend.to_raw(bend_in.value_at(tick + 4 * PPQ).unwrap());
            assert!(want.abs_diff(got) <= 300, "tick {tick}: {want} vs {got}");
        }
        // The bend returns to centre at the clip end.
        assert_eq!(
            ControllerTarget::PitchBend.to_raw(bend_in.value_at(6 * PPQ).unwrap()),
            8192
        );
        let modw = track.clip.controller(ControllerTarget::Cc(1)).unwrap();
        assert_eq!(
            ControllerTarget::Cc(1).to_raw(modw.value_at(5 * PPQ).unwrap()),
            95
        );
    }

    #[test]
    fn import_bounds_expression_curve_to_schema_limit() {
        use crate::model::MAX_NOTE_EXPRESSION_POINTS;
        let mut smf = Smf::new(Header::new(
            Format::SingleTrack,
            Timing::Metrical(u15::new(PPQ as u16)),
        ));
        let mut events = vec![TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Midi {
                channel: u4::new(1),
                message: MidiMessage::NoteOn {
                    key: u7::new(60),
                    vel: u7::new(100),
                },
            },
        }];
        for index in 0..=MAX_NOTE_EXPRESSION_POINTS {
            let value = if index % 2 == 0 { 0 } else { 16_383 };
            events.push(TrackEvent {
                delta: u28::new(1),
                kind: TrackEventKind::Midi {
                    channel: u4::new(1),
                    message: MidiMessage::PitchBend {
                        bend: PitchBend(u14::new(value)),
                    },
                },
            });
        }
        events.push(TrackEvent {
            delta: u28::new(1),
            kind: TrackEventKind::Midi {
                channel: u4::new(1),
                message: MidiMessage::NoteOff {
                    key: u7::new(60),
                    vel: u7::new(0),
                },
            },
        });
        events.push(TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        });
        smf.tracks.push(events);
        let mut bytes = Vec::new();
        smf.write_std(&mut bytes).unwrap();
        let imported = import_midi(&bytes).unwrap();
        let track = &imported.tracks[0];
        let note = &track.clip.notes[0];
        let expression = note.expression.as_ref().unwrap();
        assert_eq!(expression.pitch.len(), MAX_NOTE_EXPRESSION_POINTS);
        assert!(
            expression
                .pitch
                .windows(2)
                .all(|pair| pair[0].tick < pair[1].tick)
        );
        assert!(
            expression
                .pitch
                .iter()
                .all(|point| point.tick <= note.duration.ticks())
        );
        let mut project_track = crate::Track::new(1, "SMF", crate::TrackKind::Midi);
        project_track.clips.push(crate::Clip {
            id: 1,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(track.length_ticks.max(1)),
            kind: crate::ClipKind::Midi(track.clip.clone()),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        assert!(project_track.validate_note_expression().is_ok());
    }

    #[test]
    fn export_keeps_channel_less_expression_on_master_channel() {
        use crate::model::{NoteExpression, NoteExpressionPoint};
        let mut note = note(60, 0, PPQ, 100);
        note.expression = Some(NoteExpression {
            channel: None,
            pressure: vec![NoteExpressionPoint { tick: 0, value: 50 }],
            ..Default::default()
        });
        let clip = MidiClip::new(vec![note]);
        let tracks = [ExportMidiTrack {
            name: "Track 2",
            channel: 1,
            pitch_bend_range: DEFAULT_PITCH_BEND_RANGE,
            clips: vec![(0, PPQ, &clip)],
        }];
        let bytes = export_midi(120.0, (4, 4), &tracks).unwrap();
        let smf = Smf::parse(&bytes).unwrap();
        let messages: Vec<_> = smf.tracks[1]
            .iter()
            .filter_map(|event| match event.kind {
                TrackEventKind::Midi { channel, message } => Some((channel.as_int(), message)),
                _ => None,
            })
            .collect();
        assert!(messages.iter().any(|(channel, message)| {
            *channel == 0 && matches!(message, MidiMessage::NoteOn { .. })
        }));
        assert!(messages.iter().any(|(channel, message)| {
            *channel == 0 && matches!(message, MidiMessage::Aftertouch { .. })
        }));
        assert!(messages.iter().all(|(channel, _)| *channel == 0));
        let imported = import_midi(&bytes).unwrap();
        let track = imported
            .tracks
            .iter()
            .find(|track| track.channel == 0)
            .unwrap();
        let expression = track.clip.notes[0].expression.as_ref().unwrap();
        assert_eq!(expression.channel, None);
        assert_eq!(expression.pressure[0].value, 50);
    }

    #[test]
    fn format_0_drum_and_piano_split_by_channel_and_rescale_ppq() {
        // Hand-built Type 0 file at PPQ 96: piano on ch1, kick on ch10.
        let mut smf = Smf::new(Header::new(
            Format::SingleTrack,
            Timing::Metrical(u15::new(96)),
        ));
        let ev = |delta: u32, channel: u8, message| TrackEvent {
            delta: u28::new(delta),
            kind: TrackEventKind::Midi {
                channel: u4::new(channel),
                message,
            },
        };
        smf.tracks.push(vec![
            TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Meta(MetaMessage::Tempo(u24::new(500_000))),
            },
            ev(
                0,
                0,
                MidiMessage::NoteOn {
                    key: u7::new(60),
                    vel: u7::new(90),
                },
            ),
            ev(
                0,
                9,
                MidiMessage::NoteOn {
                    key: u7::new(36),
                    vel: u7::new(120),
                },
            ),
            ev(
                24,
                9,
                MidiMessage::NoteOn {
                    key: u7::new(36),
                    vel: u7::new(0),
                },
            ),
            ev(
                72,
                0,
                MidiMessage::NoteOff {
                    key: u7::new(60),
                    vel: u7::new(0),
                },
            ),
            ev(
                0,
                0,
                MidiMessage::Controller {
                    controller: u7::new(64),
                    value: u7::new(127),
                },
            ),
            ev(
                0,
                0,
                MidiMessage::Controller {
                    controller: u7::new(7),
                    value: u7::new(100),
                },
            ),
            TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
            },
        ]);
        let mut bytes = Vec::new();
        smf.write_std(&mut bytes).unwrap();
        let imported = import_midi(&bytes).unwrap();
        assert_eq!(imported.bpm, 120.0);
        assert_eq!(imported.tracks.len(), 2);
        let piano = &imported.tracks[0];
        let drums = &imported.tracks[1];
        assert_eq!(piano.channel, 0);
        assert!(drums.is_drums());
        assert_eq!(piano.clip.notes[0].duration.ticks(), PPQ);
        assert_eq!(drums.clip.notes[0].duration.ticks(), PPQ / 4);
        assert!(piano.clip.controller(ControllerTarget::Cc(64)).is_some());
        assert!(piano.name.ends_with("ch1"));
    }

    #[test]
    fn import_keeps_ordinary_nonzero_channel_controller_data() {
        let mut smf = Smf::new(Header::new(
            Format::SingleTrack,
            Timing::Metrical(u15::new(PPQ as u16)),
        ));
        let midi = |delta: u32, message| TrackEvent {
            delta: u28::new(delta),
            kind: TrackEventKind::Midi {
                channel: u4::new(2),
                message,
            },
        };
        smf.tracks.push(vec![
            midi(
                10,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(10_000)),
                },
            ),
            midi(10, MidiMessage::ChannelAftertouch { vel: u7::new(55) }),
            midi(
                10,
                MidiMessage::Controller {
                    controller: u7::new(74),
                    value: u7::new(90),
                },
            ),
            TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
            },
        ]);
        let mut bytes = Vec::new();
        smf.write_std(&mut bytes).unwrap();
        let imported = import_midi(&bytes).unwrap();
        assert_eq!(
            imported.tracks.len(),
            1,
            "controller-only track was discarded"
        );
        let track = &imported.tracks[0];
        assert_eq!(track.channel, 2);
        assert!(track.clip.notes.is_empty());
        let bend = track.clip.controller(ControllerTarget::PitchBend).unwrap();
        assert_eq!(
            ControllerTarget::PitchBend.to_raw(bend.value_at(10).unwrap()),
            10_000
        );
        let pressure = track
            .clip
            .controller(ControllerTarget::ChannelPressure)
            .unwrap();
        assert_eq!(
            ControllerTarget::ChannelPressure.to_raw(pressure.value_at(20).unwrap()),
            55
        );
        let timbre = track.clip.controller(ControllerTarget::Cc(74)).unwrap();
        assert_eq!(
            ControllerTarget::Cc(74).to_raw(timbre.value_at(30).unwrap()),
            90
        );
    }

    #[test]
    fn import_keeps_ordinary_pre_note_controller_lanes_without_expression() {
        let mut smf = Smf::new(Header::new(
            Format::SingleTrack,
            Timing::Metrical(u15::new(PPQ as u16)),
        ));
        let midi = |delta: u32, channel: u8, message| TrackEvent {
            delta: u28::new(delta),
            kind: TrackEventKind::Midi {
                channel: u4::new(channel),
                message,
            },
        };
        smf.tracks.push(vec![
            midi(
                0,
                2,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(9_000)),
                },
            ),
            midi(
                0,
                2,
                MidiMessage::NoteOn {
                    key: u7::new(60),
                    vel: u7::new(100),
                },
            ),
            midi(
                10,
                2,
                MidiMessage::NoteOff {
                    key: u7::new(60),
                    vel: u7::new(0),
                },
            ),
            TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
            },
        ]);
        let mut bytes = Vec::new();
        smf.write_std(&mut bytes).unwrap();
        let imported = import_midi(&bytes).unwrap();
        let track = &imported.tracks[0];
        assert_eq!(track.channel, 2);
        assert!(track.clip.notes[0].expression.is_none());
        let bend = track.clip.controller(ControllerTarget::PitchBend).unwrap();
        assert_eq!(
            ControllerTarget::PitchBend.to_raw(bend.value_at(0).unwrap()),
            9_000
        );
    }

    #[test]
    fn import_preserves_discrete_expression_gesture_timing_without_ramps() {
        let mut smf = Smf::new(Header::new(
            Format::SingleTrack,
            Timing::Metrical(u15::new(PPQ as u16)),
        ));
        let midi = |delta: u32, message| TrackEvent {
            delta: u28::new(delta),
            kind: TrackEventKind::Midi {
                channel: u4::new(2),
                message,
            },
        };
        smf.tracks.push(vec![
            midi(
                0,
                MidiMessage::Controller {
                    controller: u7::new(74),
                    value: u7::new(20),
                },
            ),
            midi(
                0,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(10_000)),
                },
            ),
            midi(
                300,
                MidiMessage::NoteOn {
                    key: u7::new(60),
                    vel: u7::new(100),
                },
            ),
            midi(
                60,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(11_000)),
                },
            ),
            midi(
                10,
                MidiMessage::Controller {
                    controller: u7::new(74),
                    value: u7::new(110),
                },
            ),
            midi(
                50,
                MidiMessage::NoteOff {
                    key: u7::new(60),
                    vel: u7::new(0),
                },
            ),
            TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
            },
        ]);
        let mut bytes = Vec::new();
        smf.write_std(&mut bytes).unwrap();
        let imported = import_midi(&bytes).unwrap();
        let track = &imported.tracks[0];
        let note = &track.clip.notes[0];
        let expression = note.expression.as_ref().unwrap();
        let events = expression.events(note.duration.ticks());
        let pitch: Vec<_> = events
            .iter()
            .filter_map(|(tick, kind)| match kind {
                crate::model::NoteExpressionKind::Pitch(value) if *tick < 60 => {
                    Some((*tick, *value))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            pitch,
            vec![(0, 10_000)],
            "inherited bend must hold until the delayed gesture tick"
        );
        assert!(events.contains(&(60, crate::model::NoteExpressionKind::Pitch(11_000))));
        let timbre: Vec<_> = events
            .iter()
            .filter_map(|(tick, kind)| match kind {
                crate::model::NoteExpressionKind::Timbre(value) if *tick < 70 => {
                    Some((*tick, *value))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            timbre,
            vec![(0, 20)],
            "inherited timbre must hold until the delayed gesture tick"
        );
        assert!(events.contains(&(70, crate::model::NoteExpressionKind::Timbre(110))));
        let exported = export_midi(
            120.0,
            (4, 4),
            &[ExportMidiTrack {
                name: "Discrete",
                channel: 2,
                pitch_bend_range: 12,
                clips: vec![(0, track.length_ticks.max(1), &track.clip)],
            }],
        )
        .unwrap();
        let smf = Smf::parse(&exported).unwrap();
        let mut output = Vec::new();
        let mut tick = 0_i64;
        for event in &smf.tracks[1] {
            tick += i64::from(event.delta.as_int());
            if let TrackEventKind::Midi { message, .. } = event.kind {
                output.push((tick, message));
            }
        }
        for (tick, message) in &output {
            match message {
                MidiMessage::PitchBend { bend } => assert!(
                    matches!(bend.0.as_int(), 8192 | 10_000 | 11_000),
                    "unexpected interpolated bend {} at tick {tick}",
                    bend.0.as_int()
                ),
                MidiMessage::Controller { controller, value } => {
                    // 20/110 are the authored gestures; 64 is the explicit
                    // clip-end neutral timbre reset.
                    assert!(
                        controller.as_int() != 74 || matches!(value.as_int(), 20 | 64 | 110),
                        "unexpected interpolated timbre {} at tick {tick}",
                        value.as_int()
                    );
                }
                _ => {}
            }
        }
    }

    #[test]
    fn import_preserves_repeated_unowned_values_across_note_gestures() {
        let mut smf = Smf::new(Header::new(
            Format::SingleTrack,
            Timing::Metrical(u15::new(PPQ as u16)),
        ));
        let midi = |delta: u32, message| TrackEvent {
            delta: u28::new(delta),
            kind: TrackEventKind::Midi {
                channel: u4::new(2),
                message,
            },
        };
        smf.tracks.push(vec![
            midi(
                0,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(8192)),
                },
            ),
            midi(
                10,
                MidiMessage::NoteOn {
                    key: u7::new(60),
                    vel: u7::new(100),
                },
            ),
            midi(
                50,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(12_288)),
                },
            ),
            midi(
                60,
                MidiMessage::NoteOff {
                    key: u7::new(60),
                    vel: u7::new(0),
                },
            ),
            midi(
                10,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(8192)),
                },
            ),
            TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
            },
        ]);
        let mut bytes = Vec::new();
        smf.write_std(&mut bytes).unwrap();
        let imported = import_midi(&bytes).unwrap();
        let track = &imported.tracks[0];
        let lane = track.clip.controller(ControllerTarget::PitchBend).unwrap();
        let lane_points: Vec<_> = lane
            .points
            .iter()
            .map(|point| (point.time.ticks(), point.value))
            .collect();
        assert_eq!(
            lane_points,
            vec![
                (0, ControllerTarget::PitchBend.from_raw(8192)),
                (130, ControllerTarget::PitchBend.from_raw(8192)),
            ],
            "final unowned neutral bend must survive note-owned gesture"
        );
        assert!(
            track.clip.notes[0]
                .expression
                .as_ref()
                .unwrap()
                .pitch
                .iter()
                .any(|point| point.value == 12_288)
        );
        let controller_events =
            clip_controller_events(&track.clip.controllers, track.length_ticks.max(1), true);
        let bends: Vec<_> = controller_events
            .iter()
            .filter(|event| event.target == ControllerTarget::PitchBend)
            .map(|event| (event.tick, event.raw))
            .collect();
        assert_eq!(
            bends,
            vec![(0, 8192), (130, 8192)],
            "both authored lane events must emit"
        );
    }

    #[test]
    fn import_preserves_mixed_owned_and_unowned_controller_events() {
        let mut smf = Smf::new(Header::new(
            Format::SingleTrack,
            Timing::Metrical(u15::new(PPQ as u16)),
        ));
        let midi = |delta: u32, message| TrackEvent {
            delta: u28::new(delta),
            kind: TrackEventKind::Midi {
                channel: u4::new(2),
                message,
            },
        };
        smf.tracks.push(vec![
            midi(
                0,
                MidiMessage::Controller {
                    controller: u7::new(74),
                    value: u7::new(40),
                },
            ),
            midi(
                10,
                MidiMessage::NoteOn {
                    key: u7::new(60),
                    vel: u7::new(100),
                },
            ),
            midi(
                50,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(9_000)),
                },
            ),
            midi(
                60,
                MidiMessage::Controller {
                    controller: u7::new(74),
                    value: u7::new(100),
                },
            ),
            midi(
                60,
                MidiMessage::Aftertouch {
                    key: u7::new(60),
                    vel: u7::new(60),
                },
            ),
            midi(
                60,
                MidiMessage::NoteOff {
                    key: u7::new(60),
                    vel: u7::new(0),
                },
            ),
            midi(
                30,
                MidiMessage::Controller {
                    controller: u7::new(74),
                    value: u7::new(20),
                },
            ),
            midi(10, MidiMessage::ChannelAftertouch { vel: u7::new(30) }),
            midi(
                10,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(10_000)),
                },
            ),
            midi(
                10,
                MidiMessage::NoteOn {
                    key: u7::new(64),
                    vel: u7::new(100),
                },
            ),
            midi(
                60,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(11_000)),
                },
            ),
            midi(
                10,
                MidiMessage::Controller {
                    controller: u7::new(74),
                    value: u7::new(110),
                },
            ),
            midi(
                10,
                MidiMessage::Aftertouch {
                    key: u7::new(64),
                    vel: u7::new(80),
                },
            ),
            midi(
                40,
                MidiMessage::NoteOff {
                    key: u7::new(64),
                    vel: u7::new(0),
                },
            ),
            midi(
                30,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(12_000)),
                },
            ),
            midi(
                10,
                MidiMessage::Controller {
                    controller: u7::new(74),
                    value: u7::new(30),
                },
            ),
            midi(10, MidiMessage::ChannelAftertouch { vel: u7::new(40) }),
            TrackEvent {
                delta: u28::new(0),
                kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
            },
        ]);
        let mut bytes = Vec::new();
        smf.write_std(&mut bytes).unwrap();
        let imported = import_midi(&bytes).unwrap();
        let track = &imported.tracks[0];
        assert_eq!(track.channel, 2);
        assert_eq!(
            track.length_ticks, 471,
            "final controller at tick 470 must remain inside the clip"
        );
        assert_eq!(track.clip.notes.len(), 2);
        let lane_pairs = |target: ControllerTarget| {
            track
                .clip
                .controller(target)
                .unwrap()
                .points
                .iter()
                .map(|point| (point.time.ticks(), target.to_raw(point.value)))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            lane_pairs(ControllerTarget::PitchBend),
            vec![(290, 10_000), (450, 12_000)],
            "unowned pitch bends before/between/after notes must stay in the lane"
        );
        assert_eq!(
            lane_pairs(ControllerTarget::Cc(74)),
            vec![(0, 40), (270, 20), (460, 30)],
            "unowned CC74 events before/between/after notes must stay in the lane"
        );
        assert_eq!(
            lane_pairs(ControllerTarget::ChannelPressure),
            vec![(280, 30), (470, 40)],
            "unowned channel pressure must stay in the lane"
        );
        let note60 = track.clip.notes.iter().find(|n| n.pitch == 60).unwrap();
        let note64 = track.clip.notes.iter().find(|n| n.pitch == 64).unwrap();
        let a = note60.expression.as_ref().unwrap();
        let b = note64.expression.as_ref().unwrap();
        assert_eq!(a.channel, Some(2));
        assert!(a.pitch.iter().any(|point| point.value == 9_000));
        assert!(a.timbre.iter().any(|point| point.value == 100));
        assert!(a.pressure.iter().any(|point| point.value == 60));
        assert_eq!(b.channel, Some(2));
        assert!(b.pitch.iter().any(|point| point.value == 11_000));
        assert!(b.timbre.iter().any(|point| point.value == 110));
        assert!(b.pressure.iter().any(|point| point.value == 80));

        let exported = export_midi(
            120.0,
            (4, 4),
            &[ExportMidiTrack {
                name: "Mixed",
                channel: 2,
                pitch_bend_range: DEFAULT_PITCH_BEND_RANGE,
                clips: vec![(0, track.length_ticks.max(1), &track.clip)],
            }],
        )
        .unwrap();
        let smf = Smf::parse(&exported).unwrap();
        let mut tick = 0_i64;
        let mut messages = Vec::new();
        for event in &smf.tracks[1] {
            tick += i64::from(event.delta.as_int());
            if let TrackEventKind::Midi { channel, message } = event.kind {
                messages.push((tick, channel.as_int(), message));
            }
        }
        // Imported event times and the member channel survive re-export;
        // owned gestures stay note-relative and are not duplicated into lanes.
        let has = |wanted_tick: i64, wanted_channel: u8, wanted: MidiMessage| {
            messages.iter().any(|(at, channel, message)| {
                *at == wanted_tick && *channel == wanted_channel && *message == wanted
            })
        };
        for (tick, message) in [
            (
                290,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(10_000)),
                },
            ),
            (
                0,
                MidiMessage::Controller {
                    controller: u7::new(74),
                    value: u7::new(40),
                },
            ),
            (
                270,
                MidiMessage::Controller {
                    controller: u7::new(74),
                    value: u7::new(20),
                },
            ),
            (
                450,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(12_000)),
                },
            ),
            (
                460,
                MidiMessage::Controller {
                    controller: u7::new(74),
                    value: u7::new(30),
                },
            ),
            (280, MidiMessage::ChannelAftertouch { vel: u7::new(30) }),
            (470, MidiMessage::ChannelAftertouch { vel: u7::new(40) }),
        ] {
            assert!(
                has(tick, 2, message),
                "missing exported event at tick {tick}"
            );
        }
        assert!(
            !messages.iter().any(|(at, _, message)| {
                *at == 0
                    && matches!(
                        message,
                        MidiMessage::PitchBend { bend } if bend.0.as_int() == 10_000
                    )
            }),
            "unowned tick-290 bend was moved to tick 0"
        );
        assert!(
            !messages
                .iter()
                .any(|(_, _, message)| matches!(message, MidiMessage::ProgramChange { .. })),
            "unsigned export must not contain a padding ProgramChange"
        );
        assert!(
            messages.iter().all(|(_, channel, _)| *channel == 2),
            "all member events must remain on channel 2"
        );
        let owned = |wanted_tick: i64, wanted: MidiMessage| {
            assert!(has(wanted_tick, 2, wanted), "missing owned event");
            messages
                .iter()
                .filter(|(_, _, message)| *message == wanted)
                .count()
        };
        assert_eq!(
            owned(
                60,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(9_000)),
                }
            ),
            1,
            "owned pitch bend must not be duplicated into a lane"
        );
        assert_eq!(
            owned(
                120,
                MidiMessage::Controller {
                    controller: u7::new(74),
                    value: u7::new(100),
                }
            ),
            1,
            "owned CC74 must not be duplicated into a lane"
        );
        assert_eq!(
            owned(
                180,
                MidiMessage::Aftertouch {
                    key: u7::new(60),
                    vel: u7::new(60),
                }
            ),
            1,
            "owned poly pressure must not be duplicated into a lane"
        );
        assert_eq!(
            owned(
                360,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(11_000)),
                }
            ),
            1,
            "second note's owned pitch bend must not be duplicated"
        );
        assert_eq!(
            owned(
                370,
                MidiMessage::Controller {
                    controller: u7::new(74),
                    value: u7::new(110),
                }
            ),
            1,
            "second note's owned CC74 must not be duplicated"
        );
        assert_eq!(
            owned(
                380,
                MidiMessage::Aftertouch {
                    key: u7::new(64),
                    vel: u7::new(80),
                }
            ),
            1,
            "second note's owned poly pressure must not be duplicated"
        );
    }

    fn smf_with_events(events: Vec<(u32, u4, MidiMessage)>) -> Vec<u8> {
        let mut smf = Smf::new(Header::new(
            Format::SingleTrack,
            Timing::Metrical(u15::new(PPQ as u16)),
        ));
        let mut track: Vec<TrackEvent> = events
            .into_iter()
            .map(|(delta, channel, message)| TrackEvent {
                delta: u28::new(delta),
                kind: TrackEventKind::Midi { channel, message },
            })
            .collect();
        track.push(TrackEvent {
            delta: u28::new(0),
            kind: TrackEventKind::Meta(MetaMessage::EndOfTrack),
        });
        smf.tracks.push(track);
        let mut bytes = Vec::new();
        smf.write_std(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn import_cc121_resets_held_and_subsequent_member_expression() {
        use crate::model::NoteExpressionKind;
        let channel = u4::new(2);
        let bytes = smf_with_events(vec![
            (
                0,
                channel,
                MidiMessage::Controller {
                    controller: u7::new(101),
                    value: u7::new(0),
                },
            ),
            (
                0,
                channel,
                MidiMessage::Controller {
                    controller: u7::new(100),
                    value: u7::new(0),
                },
            ),
            (
                0,
                channel,
                MidiMessage::Controller {
                    controller: u7::new(6),
                    value: u7::new(12),
                },
            ),
            (
                0,
                channel,
                MidiMessage::Controller {
                    controller: u7::new(101),
                    value: u7::new(127),
                },
            ),
            (
                0,
                channel,
                MidiMessage::Controller {
                    controller: u7::new(100),
                    value: u7::new(127),
                },
            ),
            (
                0,
                channel,
                MidiMessage::NoteOn {
                    key: u7::new(60),
                    vel: u7::new(100),
                },
            ),
            (
                60,
                channel,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(12_288)),
                },
            ),
            (
                30,
                channel,
                MidiMessage::Aftertouch {
                    key: u7::new(60),
                    vel: u7::new(90),
                },
            ),
            (
                30,
                channel,
                MidiMessage::Controller {
                    controller: u7::new(121),
                    value: u7::new(0),
                },
            ),
            (
                120,
                channel,
                MidiMessage::NoteOff {
                    key: u7::new(60),
                    vel: u7::new(0),
                },
            ),
            (
                60,
                channel,
                MidiMessage::NoteOn {
                    key: u7::new(64),
                    vel: u7::new(100),
                },
            ),
            (
                120,
                channel,
                MidiMessage::NoteOff {
                    key: u7::new(64),
                    vel: u7::new(0),
                },
            ),
        ]);
        let imported = import_midi(&bytes).unwrap();
        let track = imported
            .tracks
            .iter()
            .find(|track| track.channel == 2)
            .unwrap();
        assert_eq!(
            track.pitch_bend_range,
            Some(12),
            "CC121 keeps configured bend sensitivity"
        );
        let held_note = track
            .clip
            .notes
            .iter()
            .find(|note| note.pitch == 60)
            .unwrap();
        let next = track
            .clip
            .notes
            .iter()
            .find(|note| note.pitch == 64)
            .unwrap();
        let held = held_note
            .expression
            .as_ref()
            .expect("held gesture expression");
        let pitch_values: Vec<u16> = held.pitch.iter().map(|point| point.value).collect();
        let pressure_values: Vec<u16> = held.pressure.iter().map(|point| point.value).collect();
        assert!(
            pitch_values.contains(&12_288),
            "bend before reset survives: {pitch_values:?}"
        );
        assert_eq!(
            pitch_values.last().copied(),
            Some(8192),
            "CC121 resets held bend"
        );
        assert!(
            pressure_values.contains(&90),
            "pressure before reset survives: {pressure_values:?}"
        );
        assert_eq!(
            pressure_values.last().copied(),
            Some(0),
            "CC121 resets held pressure"
        );
        for (_, kind) in held
            .events(held_note.duration.ticks())
            .into_iter()
            .filter(|(tick, _)| *tick >= 120)
        {
            match kind {
                NoteExpressionKind::Pitch(value) => {
                    assert_eq!(value, 8192, "neutral pitch after CC121")
                }
                NoteExpressionKind::Pressure(value) => {
                    assert_eq!(value, 0, "neutral pressure after CC121")
                }
                NoteExpressionKind::Timbre(value) => {
                    assert_eq!(value, 64, "neutral timbre after CC121")
                }
            }
        }
        let next = next
            .expression
            .as_ref()
            .expect("subsequent note keeps neutral snapshots");
        assert_eq!(
            next.pitch.first().map(|point| (point.tick, point.value)),
            Some((0, 8192)),
            "note after CC121 must not inherit the pre-reset bend"
        );
        assert!(
            next.pressure
                .first()
                .is_none_or(|point| point.tick == 0 && point.value == 0),
            "note after CC121 must not inherit the pre-reset pressure"
        );
        assert!(!next.pitch.iter().any(|point| point.value == 12_288));
        assert!(!next.pressure.iter().any(|point| point.value == 90));
    }

    #[test]
    fn export_orders_same_tick_imported_lane_before_note_expression() {
        let channel = u4::new(2);
        let bytes = smf_with_events(vec![
            (
                0,
                channel,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(8192)),
                },
            ),
            (
                0,
                channel,
                MidiMessage::NoteOn {
                    key: u7::new(60),
                    vel: u7::new(100),
                },
            ),
            (
                0,
                channel,
                MidiMessage::PitchBend {
                    bend: PitchBend(u14::new(12_288)),
                },
            ),
            (
                100,
                channel,
                MidiMessage::NoteOff {
                    key: u7::new(60),
                    vel: u7::new(0),
                },
            ),
        ]);
        let imported = import_midi(&bytes).unwrap();
        let track = &imported.tracks[0];
        let lane = track
            .clip
            .controller(ControllerTarget::PitchBend)
            .expect("unowned lane");
        assert_eq!(
            lane.points
                .iter()
                .map(|point| ControllerTarget::PitchBend.to_raw(point.value))
                .collect::<Vec<_>>(),
            vec![8192],
            "pre-note bend stays on the lane"
        );
        let note = &track.clip.notes[0];
        assert!(
            note.expression
                .as_ref()
                .unwrap()
                .pitch
                .iter()
                .any(|point| point.value == 12_288)
        );
        let exported = export_midi(
            120.0,
            (4, 4),
            &[ExportMidiTrack {
                name: "Same tick",
                channel: 2,
                pitch_bend_range: DEFAULT_PITCH_BEND_RANGE,
                clips: vec![(0, track.length_ticks.max(1), &track.clip)],
            }],
        )
        .unwrap();
        let smf = Smf::parse(&exported).unwrap();
        let mut tick = 0_i64;
        let mut bends_at_zero = Vec::new();
        for event in &smf.tracks[1] {
            tick += i64::from(event.delta.as_int());
            if let TrackEventKind::Midi { channel, message } = event.kind
                && channel.as_int() == 2
                && tick == 0
                && let MidiMessage::PitchBend { bend } = message
            {
                bends_at_zero.push(bend.0.as_int());
            }
        }
        assert_eq!(
            bends_at_zero.last().copied(),
            Some(12_288),
            "held-note expression must override the earlier lane value at the same tick: {bends_at_zero:?}"
        );
        let first = bends_at_zero.iter().position(|value| *value == 8192);
        let last = bends_at_zero.iter().rposition(|value| *value == 12_288);
        assert!(
            first.is_some_and(|first| last.is_some_and(|last| first < last)),
            "lane bend must be exported before note expression: {bends_at_zero:?}"
        );
    }

    #[test]
    fn export_resets_inherited_lanes_on_the_assigned_track_or_member_channel() {
        for track_channel in [1u8, 9u8] {
            let mut clip = MidiClip::new(vec![note(60, 0, PPQ / 2, 100)]);
            let mut bend = ControllerLane::new(ControllerTarget::PitchBend);
            bend.start_at_first = true;
            bend.set_point(0, ControllerTarget::PitchBend.from_raw(12_288), true);
            clip.controllers.push(bend);
            let mut pressure = ControllerLane::new(ControllerTarget::ChannelPressure);
            pressure.midi_channel = Some(3);
            pressure.start_at_first = true;
            pressure.set_point(0, ControllerTarget::ChannelPressure.from_raw(100), true);
            clip.controllers.push(pressure);
            let bytes = export_midi(
                120.0,
                (4, 4),
                &[ExportMidiTrack {
                    name: "Assigned",
                    channel: track_channel,
                    pitch_bend_range: DEFAULT_PITCH_BEND_RANGE,
                    clips: vec![(0, PPQ / 2, &clip)],
                }],
            )
            .unwrap();
            let smf = Smf::parse(&bytes).unwrap();
            let mut tick = 0_i64;
            let mut bends = Vec::new();
            let mut pressures = Vec::new();
            for event in &smf.tracks[1] {
                tick += i64::from(event.delta.as_int());
                if let TrackEventKind::Midi { channel, message } = event.kind {
                    match message {
                        MidiMessage::PitchBend { bend } => {
                            bends.push((tick, channel.as_int(), bend.0.as_int()));
                        }
                        MidiMessage::ChannelAftertouch { vel } => {
                            pressures.push((tick, channel.as_int(), vel.as_int()));
                        }
                        _ => {}
                    }
                }
            }
            assert!(
                bends.contains(&(0, track_channel, 12_288))
                    && bends.contains(&(PPQ / 2, track_channel, 8192)),
                "inherited bend reset lost on track channel {track_channel}: {bends:?}"
            );
            assert!(
                bends
                    .iter()
                    .all(|&(_, channel, _)| channel == track_channel),
                "inherited bend leaked to another channel: {bends:?}"
            );
            assert!(
                pressures.contains(&(0, 3, 100)) && pressures.contains(&(PPQ / 2, 3, 0)),
                "explicit member pressure reset lost: {pressures:?}"
            );
            assert!(
                pressures.iter().all(|&(_, channel, _)| channel == 3),
                "explicit member pressure moved channels: {pressures:?}"
            );
        }
    }

    #[test]
    fn export_resets_an_inherited_lane_even_when_an_explicit_channel_zero_lane_is_neutral() {
        let mut clip = MidiClip::new(Vec::new());
        let mut inherited = ControllerLane::new(ControllerTarget::PitchBend);
        inherited.start_at_first = true;
        inherited.set_point(0, ControllerTarget::PitchBend.from_raw(12_288), true);
        clip.controllers.push(inherited);
        let mut explicit_zero = ControllerLane::new(ControllerTarget::PitchBend);
        explicit_zero.midi_channel = Some(0);
        explicit_zero.start_at_first = true;
        explicit_zero.set_point(240, ControllerTarget::PitchBend.from_raw(8192), true);
        clip.controllers.push(explicit_zero);
        let bytes = export_midi(
            120.0,
            (4, 4),
            &[ExportMidiTrack {
                name: "Mixed channels",
                channel: 1,
                pitch_bend_range: DEFAULT_PITCH_BEND_RANGE,
                clips: vec![(0, 480, &clip)],
            }],
        )
        .unwrap();
        let smf = Smf::parse(&bytes).unwrap();
        let mut tick = 0_i64;
        let mut bends = Vec::new();
        for event in &smf.tracks[1] {
            tick += i64::from(event.delta.as_int());
            if let TrackEventKind::Midi {
                channel,
                message: MidiMessage::PitchBend { bend },
            } = event.kind
            {
                bends.push((tick, channel.as_int(), bend.0.as_int()));
            }
        }
        assert!(
            bends.contains(&(0, 1, 12_288)) && bends.contains(&(480, 1, 8192)),
            "track channel 1 kept its inherited bend without a reset: {bends:?}"
        );
        assert!(
            bends.contains(&(240, 0, 8192)),
            "explicit channel-zero bend missing: {bends:?}"
        );
        assert!(
            !bends.contains(&(480, 0, 8192)),
            "already-neutral channel zero must not gain a redundant reset: {bends:?}"
        );
    }

    #[test]
    fn export_orders_reverse_stored_touching_clips_before_the_incoming_onset() {
        let mut first = MidiClip::new(vec![note(60, 0, 480, 100)]);
        let mut first_bend = ControllerLane::new(ControllerTarget::PitchBend);
        first_bend.start_at_first = true;
        first_bend.set_point(0, ControllerTarget::PitchBend.from_raw(12_288), true);
        first.controllers.push(first_bend);
        let mut second = MidiClip::new(vec![note(64, 0, 240, 100)]);
        let mut second_bend = ControllerLane::new(ControllerTarget::PitchBend);
        second_bend.start_at_first = true;
        second_bend.set_point(0, ControllerTarget::PitchBend.from_raw(7_000), true);
        second.controllers.push(second_bend);
        let bytes = export_midi(
            120.0,
            (4, 4),
            &[ExportMidiTrack {
                name: "Reverse",
                channel: 2,
                pitch_bend_range: DEFAULT_PITCH_BEND_RANGE,
                // Stored later clip first, as can happen after project edits.
                clips: vec![(480, 240, &second), (0, 480, &first)],
            }],
        )
        .unwrap();
        let smf = Smf::parse(&bytes).unwrap();
        let mut tick = 0_i64;
        let mut at_boundary = Vec::new();
        for event in &smf.tracks[1] {
            tick += i64::from(event.delta.as_int());
            if tick == 480
                && let TrackEventKind::Midi {
                    channel,
                    message: MidiMessage::PitchBend { bend },
                } = event.kind
                && channel.as_int() == 2
            {
                at_boundary.push(bend.0.as_int());
            }
        }
        assert_eq!(
            at_boundary,
            vec![8192, 7_000],
            "outgoing reset must precede the next touching clip's value"
        );
    }

    #[test]
    fn export_resets_exclusive_expression_endpoint_on_member_channel() {
        let mut note = note(60, 0, 480, 100);
        note.expression = Some(crate::model::NoteExpression {
            channel: Some(1),
            pitch: vec![
                crate::model::NoteExpressionPoint {
                    tick: 0,
                    value: 12_288,
                },
                crate::model::NoteExpressionPoint {
                    tick: 480,
                    value: 8192,
                },
            ],
            ..Default::default()
        });
        let clip = MidiClip::new(vec![note]);
        let bytes = export_midi(
            120.0,
            (4, 4),
            &[ExportMidiTrack {
                name: "Endpoint",
                channel: 0,
                pitch_bend_range: DEFAULT_PITCH_BEND_RANGE,
                clips: vec![(0, 480, &clip)],
            }],
        )
        .unwrap();
        let smf = Smf::parse(&bytes).unwrap();
        let mut tick = 0_i64;
        let mut resets = Vec::new();
        for event in &smf.tracks[1] {
            tick += i64::from(event.delta.as_int());
            if tick == 480
                && let TrackEventKind::Midi {
                    channel,
                    message: MidiMessage::PitchBend { bend },
                } = event.kind
                && channel.as_int() == 1
            {
                resets.push(bend.0.as_int());
            }
        }
        assert!(
            resets.contains(&8192),
            "exclusive note-expression endpoint must still export a clip-end reset: {resets:?}"
        );
    }

    #[test]
    fn garbage_is_an_error_not_a_panic() {
        assert!(import_midi(b"not a midi file").is_err());
        assert!(import_midi(&[]).is_err());
    }
}
