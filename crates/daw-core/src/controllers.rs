// SPDX-License-Identifier: GPL-3.0-or-later
//! MIDI controller lanes stored inside a MIDI clip: CC, pitch bend and
//! channel pressure. Values are normalized 0..=1 (pitch bend 0.5 = centre) so
//! the editor and file import share one representation; playback converts
//! them to 7- or 14-bit MIDI data. Controller data is never swung by the
//! groove: only notes move.

use serde::{Deserialize, Serialize};

use crate::time::{MusicalTime, PPQ};

/// What a controller lane drives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ControllerTarget {
    /// MIDI control change 0..=127.
    Cc(u8),
    /// 14-bit pitch wheel, 0.5 = centre.
    PitchBend,
    /// Channel aftertouch.
    ChannelPressure,
}

/// Interval used to sample linear ramps for playback (1/128 note). An event
/// is only emitted when the 7- or 14-bit value actually changes.
pub const CONTROLLER_RESOLUTION_TICKS: i64 = PPQ / 32;

pub const CC_MOD_WHEEL: u8 = 1;
pub const CC_VOLUME: u8 = 7;
pub const CC_PAN: u8 = 10;
pub const CC_EXPRESSION: u8 = 11;
pub const CC_SUSTAIN: u8 = 64;

impl ControllerTarget {
    /// Long label for the lane selector.
    pub fn label(self) -> String {
        match self {
            Self::PitchBend => "PITCH BEND".into(),
            Self::ChannelPressure => "AFTERTOUCH".into(),
            Self::Cc(CC_MOD_WHEEL) => "MOD WHEEL CC1".into(),
            Self::Cc(CC_VOLUME) => "VOLUME CC7".into(),
            Self::Cc(CC_PAN) => "PAN CC10".into(),
            Self::Cc(CC_EXPRESSION) => "EXPRESSION CC11".into(),
            Self::Cc(CC_SUSTAIN) => "SUSTAIN CC64".into(),
            Self::Cc(n) => format!("CC{n}"),
        }
    }

    /// Largest raw MIDI value: 16383 for pitch bend, 127 otherwise.
    pub fn max_raw(self) -> u16 {
        match self {
            Self::PitchBend => 16_383,
            _ => 127,
        }
    }

    /// Normalized value -> raw MIDI data.
    pub fn to_raw(self, value: f32) -> u16 {
        let value = if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            self.default_value()
        };
        match self {
            // Exact centre maps to 8192 so a flat lane never detunes.
            Self::PitchBend => {
                if (value - 0.5).abs() < 1.0e-6 {
                    8192
                } else if value < 0.5 {
                    (value / 0.5 * 8192.0).round() as u16
                } else {
                    (8192.0 + (value - 0.5) / 0.5 * 8191.0)
                        .round()
                        .min(16_383.0) as u16
                }
            }
            _ => (value * 127.0).round() as u16,
        }
    }

    /// Raw MIDI data -> normalized value; inverse of [`Self::to_raw`].
    pub fn from_raw(self, raw: u16) -> f32 {
        match self {
            Self::PitchBend => {
                let raw = raw.min(16_383);
                if raw >= 8192 {
                    0.5 + f32::from(raw - 8192) / 8191.0 * 0.5
                } else {
                    f32::from(raw) / 8192.0 * 0.5
                }
            }
            _ => f32::from(raw.min(127)) / 127.0,
        }
    }

    /// Resting value used before a lane's first point and to reset an
    /// instrument after a clip that moved this controller ends.
    pub fn default_value(self) -> f32 {
        match self {
            Self::PitchBend => 0.5,
            Self::Cc(CC_VOLUME) => 100.0 / 127.0,
            Self::Cc(CC_PAN) => 64.0 / 127.0,
            Self::Cc(CC_EXPRESSION) => 1.0,
            _ => 0.0,
        }
    }

    /// Controllers an instrument must be returned to rest after a clip that
    /// moved them, so a bent note or a held pedal never leaks into the next.
    pub fn resets_after_clip(self) -> bool {
        matches!(
            self,
            Self::PitchBend
                | Self::ChannelPressure
                | Self::Cc(CC_MOD_WHEEL)
                | Self::Cc(CC_SUSTAIN)
                | Self::Cc(CC_EXPRESSION)
        )
    }

    /// Value as the editor shows it: bend in -8192..+8191, others 0..127.
    pub fn display(self, value: f32) -> String {
        match self {
            Self::PitchBend => format!("{:+}", i32::from(self.to_raw(value)) - 8192),
            Self::Cc(CC_SUSTAIN) => {
                if self.to_raw(value) >= 64 {
                    "ON".into()
                } else {
                    "OFF".into()
                }
            }
            _ => format!("{}", self.to_raw(value)),
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// One breakpoint. Time is relative to the clip start.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ControllerPoint {
    pub time: MusicalTime,
    pub value: f32,
    /// Hold this value until the next point instead of ramping to it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub step: bool,
    /// Enter this point instantaneously at its tick: hold the previous value
    /// until here instead of interpolating into it. Unlike `step`, this does
    /// not control the segment after this point.
    #[serde(default, skip_serializing_if = "is_false")]
    pub discontinuity: bool,
}

/// A controller lane for one breakpoint curve. Authored lanes hold the first
/// value before the first point; imported lanes (`start_at_first`) begin at
/// their first recorded event instead.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ControllerLane {
    pub target: ControllerTarget,
    /// Optional MIDI channel override for this lane (recorded MPE member
    /// sustain/controller gestures). `None` inherits the clip's channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_channel: Option<u8>,
    #[serde(default)]
    pub points: Vec<ControllerPoint>,
    /// Imported MIDI starts emitting at its first recorded point instead of
    /// holding that value from tick zero; authored lanes keep the legacy hold.
    #[serde(default, skip_serializing_if = "is_false")]
    pub start_at_first: bool,
}

/// One densified controller message, relative to the clip start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControllerEvent {
    pub tick: i64,
    pub target: ControllerTarget,
    pub raw: u16,
    /// Channel override carried by the source lane (member recording).
    pub midi_channel: Option<u8>,
}

impl ControllerLane {
    pub fn new(target: ControllerTarget) -> Self {
        Self {
            target,
            midi_channel: None,
            points: Vec::new(),
            start_at_first: false,
        }
    }

    fn clean(value: f32) -> f32 {
        if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// Insert or replace the point at `tick`. Returns its index.
    pub fn set_point(&mut self, tick: i64, value: f32, step: bool) -> usize {
        self.set_point_with_discontinuity(tick, value, step, false)
    }

    /// Insert or replace a point with explicit incoming-discontinuity metadata.
    pub fn set_point_with_discontinuity(
        &mut self,
        tick: i64,
        value: f32,
        step: bool,
        discontinuity: bool,
    ) -> usize {
        let tick = tick.max(0);
        let point = ControllerPoint {
            time: MusicalTime::from_ticks(tick),
            value: Self::clean(value),
            step,
            discontinuity,
        };
        match self.points.binary_search_by_key(&tick, |p| p.time.ticks()) {
            Ok(index) => {
                self.points[index] = point;
                index
            }
            Err(index) => {
                self.points.insert(index, point);
                index
            }
        }
    }

    /// Insert a point for an overdub merge. `step` holds the new value after
    /// this tick; `discontinuity` holds the previous value until this tick and
    /// forces this breakpoint to emit even when the lane value is unchanged.
    /// Neither flag is inferred from the other.
    pub fn set_overdub_point(&mut self, tick: i64, value: f32, step: bool, discontinuity: bool) {
        self.set_point_with_discontinuity(tick, value, step, discontinuity);
    }

    /// Keep points sorted and unique in time after a drag.
    pub fn sort(&mut self) {
        self.points.sort_by_key(|p| p.time.ticks());
        self.points.dedup_by_key(|p| p.time.ticks());
    }

    /// Remove every point with `from <= tick <= to`.
    pub fn remove_range(&mut self, from: i64, to: i64) {
        let (lo, hi) = (from.min(to), from.max(to));
        self.points
            .retain(|p| p.time.ticks() < lo || p.time.ticks() > hi);
    }

    /// Line tool: replace everything between the two ends with a straight ramp.
    pub fn draw_line(&mut self, a: (i64, f32), b: (i64, f32)) {
        let (start, end) = if a.0 <= b.0 { (a, b) } else { (b, a) };
        self.remove_range(start.0, end.0);
        self.set_point(start.0, start.1, false);
        self.set_point(end.0, end.1, false);
    }

    /// Pencil: paint a value over `from..=to`, replacing what was there with
    /// points every `grid` ticks so a sweep leaves a clean staircase-free curve.
    pub fn paint(&mut self, from: (i64, f32), to: (i64, f32), grid: i64) {
        let grid = grid.max(1);
        let (start, end) = if from.0 <= to.0 {
            (from, to)
        } else {
            (to, from)
        };
        let first = start.0.max(0).div_euclid(grid) * grid;
        let last = end.0.max(0).div_euclid(grid) * grid;
        self.remove_range(first, last);
        let span = (end.0 - start.0).max(1) as f32;
        let mut tick = first;
        while tick <= last {
            let f = ((tick - start.0) as f32 / span).clamp(0.0, 1.0);
            let value = if start.0 == end.0 {
                end.1
            } else {
                start.1 + (end.1 - start.1) * f
            };
            self.set_point(tick, value, false);
            tick += grid;
        }
    }

    /// Every point moved by `delta` ticks, nothing cropped. A non-destructive
    /// left trim uses this: points before tick 0 or past the clip end are
    /// kept (hidden) so extending the clip again brings them back.
    pub fn shifted(&self, delta: i64) -> Self {
        Self {
            target: self.target,
            midi_channel: self.midi_channel,
            points: self
                .points
                .iter()
                .map(|p| ControllerPoint {
                    time: MusicalTime::from_ticks(p.time.ticks().saturating_add(delta)),
                    ..*p
                })
                .collect(),
            start_at_first: self.start_at_first,
        }
    }

    /// The part of this lane between clip ticks `from` and `to` (`None` =
    /// open end), moved so `from` becomes tick 0. Edge values are kept by
    /// adding a point where the curve is cut, also when the cut removes
    /// points before tick 0. A negative `from` (a clip extended to the left)
    /// shifts the remaining points later.
    pub fn crop(&self, from: i64, to: Option<i64>) -> Self {
        let mut lane = Self {
            target: self.target,
            midi_channel: self.midi_channel,
            points: Vec::new(),
            start_at_first: self.start_at_first,
        };
        if self.points.is_empty() {
            return lane;
        }
        let from_cut = from.max(0);
        if let Some(to) = to
            && to <= from_cut
        {
            return lane;
        }
        let inside = |tick: i64| tick >= from_cut && to.is_none_or(|end| tick <= end);
        let rebase = |tick: i64| MusicalTime::from_ticks(tick - from);
        if self.points.iter().any(|p| p.time.ticks() < from_cut)
            && !self.points.iter().any(|p| p.time.ticks() == from_cut)
            && let Some(value) = self.value_at(from_cut)
        {
            // Preserve the interpolation mode of the segment crossing the
            // cut: a cut hold stays a step, a cut ramp stays linear.
            let step = self
                .points
                .iter()
                .take_while(|p| p.time.ticks() <= from_cut)
                .last()
                .is_some_and(|p| p.step);
            lane.points.push(ControllerPoint {
                time: rebase(from_cut),
                value,
                step,
                discontinuity: false,
            });
        }
        lane.points.extend(
            self.points
                .iter()
                .filter(|p| inside(p.time.ticks()))
                .map(|p| ControllerPoint {
                    time: rebase(p.time.ticks()),
                    ..*p
                }),
        );
        if let Some(to) = to
            && !self.points.iter().any(|p| p.time.ticks() == to)
            && self.points.iter().any(|p| p.time.ticks() > to)
            && let Some(value) = self.value_at(to)
        {
            let step = self
                .points
                .iter()
                .take_while(|p| p.time.ticks() <= to)
                .last()
                .is_some_and(|p| p.step);
            lane.points.push(ControllerPoint {
                time: rebase(to),
                value,
                step,
                discontinuity: false,
            });
        }
        lane
    }

    /// Pin an authored lane's pre-existing tick-zero hold before an overdub
    /// inserts or replaces its first positive breakpoint. Without this anchor
    /// the new earliest point would retroactively emit from tick zero, including
    /// when an equal-tick overdub replaces the original first point.
    pub fn anchor_before_overdub(&mut self, earliest_incoming: i64) {
        if self.start_at_first || earliest_incoming <= 0 {
            return;
        }
        let Some(first) = self.points.first() else {
            return;
        };
        if first.time.ticks() <= 0 || earliest_incoming > first.time.ticks() {
            return;
        }
        let Some(value) = self.value_at(0) else {
            return;
        };
        self.set_point(0, value, true);
    }

    /// Normalized value at a clip-relative tick, `None` for an empty lane.
    pub fn value_at(&self, tick: i64) -> Option<f32> {
        let first = self.points.first()?;
        if tick <= first.time.ticks() {
            return Some(first.value);
        }
        let index = self.points.partition_point(|p| p.time.ticks() <= tick);
        let a = self.points[index - 1];
        let Some(b) = self.points.get(index) else {
            return Some(a.value);
        };
        if a.step || b.discontinuity {
            return Some(a.value);
        }
        let span = (b.time.ticks() - a.time.ticks()).max(1) as f32;
        let f = (tick - a.time.ticks()) as f32 / span;
        Some(a.value + (b.value - a.value) * f)
    }

    /// Raw MIDI messages for `0..len` ticks: the value at tick 0, then one
    /// message whenever the 7/14-bit value changes, sampling ramps every
    /// [`CONTROLLER_RESOLUTION_TICKS`] and hitting every breakpoint exactly.
    pub fn densify(&self, len: i64) -> Vec<ControllerEvent> {
        let mut out = Vec::new();
        if self.points.is_empty() || len <= 0 {
            return out;
        }
        let mut last: Option<u16> = None;
        let mut emit = |tick: i64, value: f32, force: bool, out: &mut Vec<ControllerEvent>| {
            let raw = self.target.to_raw(value);
            if force || last != Some(raw) {
                last = Some(raw);
                out.push(ControllerEvent {
                    tick,
                    target: self.target,
                    raw,
                    midi_channel: self.midi_channel,
                });
            }
        };
        if !self.start_at_first {
            emit(0, self.value_at(0).unwrap_or(0.0), false, &mut out);
        }
        for (i, point) in self.points.iter().enumerate() {
            let at = point.time.ticks();
            if at >= len {
                break;
            }
            if self.start_at_first {
                // Imported lanes preserve every authored event, including a
                // repeated value that restores state after a note-owned curve.
                emit(at, point.value, true, &mut out);
            } else if at > 0 {
                // A stepped or discontinuous breakpoint is an explicit
                // transition (for example a materialized boundary reset), even
                // when its value equals the preceding lane value but
                // intervening note expression moved the instrument away.
                emit(at, point.value, point.step || point.discontinuity, &mut out);
            }
            let Some(next) = self.points.get(i + 1) else {
                break;
            };
            if point.step || next.discontinuity || next.value == point.value {
                continue;
            }
            let mut tick = at.max(0) + CONTROLLER_RESOLUTION_TICKS;
            let end = next.time.ticks().min(len);
            while tick < end {
                emit(
                    tick,
                    self.value_at(tick).unwrap_or(point.value),
                    false,
                    &mut out,
                );
                tick += CONTROLLER_RESOLUTION_TICKS;
            }
        }
        out
    }
}

/// Densified controller messages of every lane in a clip, sorted by tick.
/// Lanes that move a resetting controller get a rest message at `len` (the
/// clip end) when `reset_at_end` is set.
pub fn clip_controller_events(
    lanes: &[ControllerLane],
    len: i64,
    reset_at_end: bool,
) -> Vec<ControllerEvent> {
    let mut out = Vec::new();
    for lane in lanes {
        // Points hidden by a trim (before tick 0 or past the end) never play;
        // the value the curve has at tick 0 does.
        let events = lane.crop(0, Some(len)).densify(len);
        let Some(last) = events.last().copied() else {
            continue;
        };
        out.extend_from_slice(&events);
        let rest = lane.target.to_raw(lane.target.default_value());
        if reset_at_end && lane.target.resets_after_clip() && last.raw != rest {
            out.push(ControllerEvent {
                tick: len,
                target: lane.target,
                raw: rest,
                midi_channel: lane.midi_channel,
            });
        }
    }
    out.sort_by_key(|e| e.tick);
    out
}

/// Rest value for a controller that must be returned after a clip moved it.
/// Member CC74 is timbre with neutral 64; master CC74 keeps its legacy
/// non-resetting filter behaviour. None means the target does not leak.
pub fn controller_reset_rest(target: ControllerTarget, channel: u8) -> Option<u16> {
    match target {
        ControllerTarget::PitchBend => Some(8192),
        ControllerTarget::ChannelPressure => Some(0),
        ControllerTarget::Cc(1) => Some(0),
        ControllerTarget::Cc(64) => Some(0),
        ControllerTarget::Cc(11) => Some(127),
        ControllerTarget::Cc(74) if channel > 0 => Some(64),
        _ => None,
    }
}

fn clip_reset_order(target: ControllerTarget) -> u8 {
    match target {
        ControllerTarget::PitchBend => 200,
        ControllerTarget::ChannelPressure => 201,
        ControllerTarget::Cc(cc) => cc,
    }
}

/// One playable note as consumed by a playback or export path:
/// `(clip note index, clip-relative start tick, exclusive end tick)`.
pub type ClipResetNote = (usize, i64, i64);

/// Effective notes a raw clip/export path actually plays: muted notes and
/// out-of-window notes are excluded and the end is clipped to the window.
pub fn effective_clip_reset_notes(midi: &crate::model::MidiClip, len: i64) -> Vec<ClipResetNote> {
    midi.notes
        .iter()
        .enumerate()
        .filter_map(|(index, note)| {
            if note.muted {
                return None;
            }
            let start = note.start.ticks();
            if start < 0 || start >= len {
                return None;
            }
            let end = start.saturating_add(note.duration.ticks().max(1)).min(len);
            (end > start).then_some((index, start, end))
        })
        .collect()
}

/// One effective reset obligation: the channel the event targets, and the
/// neutral raw value.
#[derive(Clone, Copy)]
struct ClipResetState {
    midi_channel: Option<u8>,
    raw: u16,
    moved: bool,
}

struct ClipResetMessage {
    tick: i64,
    source: u8,
    sequence: u64,
    channel: u8,
    target: ControllerTarget,
    raw: u16,
}

fn clip_effective_reset_states(
    midi: &crate::model::MidiClip,
    len: i64,
    notes: &[ClipResetNote],
    default_channel: u8,
    include_lanes: bool,
) -> std::collections::BTreeMap<(u8, u8), (ControllerTarget, ClipResetState)> {
    // Lanes precede note-owned expression on a shared tick, matching
    // Arrangement, Session and SMF export.
    let default_channel = default_channel.min(15);
    let mut events: Vec<ClipResetMessage> = Vec::new();
    if include_lanes {
        for event in clip_controller_events(&midi.controllers, len, false) {
            if event.tick < 0 || event.tick >= len {
                continue;
            }
            let resolved = event
                .midi_channel
                .or(midi.midi_channel)
                .filter(|channel| *channel < 16)
                .unwrap_or(default_channel);
            if controller_reset_rest(event.target, resolved).is_none() {
                continue;
            }
            events.push(ClipResetMessage {
                tick: event.tick,
                source: 0,
                sequence: events.len() as u64,
                channel: resolved,
                target: event.target,
                raw: event.raw,
            });
        }
    }
    for &(index, start, end) in notes {
        let Some(expression) = midi
            .notes
            .get(index)
            .and_then(|note| note.expression.as_ref())
        else {
            continue;
        };
        let duration = end.saturating_sub(start).min(len.saturating_sub(start));
        if start < 0 || duration <= 0 {
            continue;
        }
        let channel = expression
            .channel
            .filter(|channel| *channel < 16)
            .unwrap_or(0);
        for (offset, kind) in expression.events(duration) {
            let (target, raw) = match kind {
                crate::model::NoteExpressionKind::Pitch(value) => {
                    (ControllerTarget::PitchBend, value)
                }
                crate::model::NoteExpressionKind::Timbre(value) => {
                    (ControllerTarget::Cc(74), u16::from(value))
                }
                // Poly pressure is keyed per note and released with the note.
                crate::model::NoteExpressionKind::Pressure(_) => continue,
            };
            if controller_reset_rest(target, channel).is_none() {
                continue;
            }
            let tick = start.saturating_add(offset);
            if tick < 0 || tick >= len {
                continue;
            }
            events.push(ClipResetMessage {
                tick,
                source: 1,
                sequence: events.len() as u64,
                channel,
                target,
                raw,
            });
        }
    }
    events.sort_by_key(|event| (event.tick, event.source, event.sequence));
    let mut states: std::collections::BTreeMap<(u8, u8), (ControllerTarget, ClipResetState)> =
        Default::default();
    for event in events {
        let channel = event.channel.min(15);
        let moved =
            controller_reset_rest(event.target, channel).is_some_and(|rest| event.raw != rest);
        let key = (channel, clip_reset_order(event.target));
        let prior_moved = states.get(&key).is_some_and(|(_, state)| state.moved);
        states.insert(
            key,
            (
                event.target,
                ClipResetState {
                    midi_channel: Some(channel),
                    raw: event.raw,
                    moved: prior_moved || moved,
                },
            ),
        );
    }
    states
}

fn reset_events_from_states(
    states: std::collections::BTreeMap<(u8, u8), (ControllerTarget, ClipResetState)>,
    len: i64,
    include_neutral_final: bool,
) -> Vec<ControllerEvent> {
    let mut resets: std::collections::BTreeMap<(u8, u8), ControllerEvent> = Default::default();
    for ((channel, order), (target, state)) in states {
        let Some(rest) = controller_reset_rest(target, channel) else {
            continue;
        };
        if !state.moved {
            continue;
        }
        if state.raw == rest && !include_neutral_final {
            continue;
        }
        resets.insert(
            (channel, order),
            ControllerEvent {
                tick: len,
                target,
                raw: rest,
                midi_channel: state.midi_channel,
            },
        );
    }
    resets.into_values().collect()
}

/// End-reset events from explicit effective notes and lane interpolation
/// rules. default_channel is the channel an untagged lane inherits on this
/// path (0 for Arrangement playback, track channel for SMF export).
pub fn clip_reset_events_for_notes(
    midi: &crate::model::MidiClip,
    len: i64,
    notes: &[ClipResetNote],
    default_channel: u8,
) -> Vec<ControllerEvent> {
    reset_events_from_states(
        clip_effective_reset_states(midi, len, notes, default_channel, true),
        len,
        false,
    )
}

/// Expression-only resets for callers that already preserve controller lanes
/// separately (consolidation).
pub fn clip_note_reset_events_for_notes(
    midi: &crate::model::MidiClip,
    len: i64,
    notes: &[ClipResetNote],
) -> Vec<ControllerEvent> {
    reset_events_from_states(
        clip_effective_reset_states(midi, len, notes, 0, false),
        len,
        false,
    )
}

pub fn clip_release_reset_events_for_notes(
    midi: &crate::model::MidiClip,
    len: i64,
    notes: &[ClipResetNote],
    default_channel: u8,
) -> Vec<ControllerEvent> {
    reset_events_from_states(
        clip_effective_reset_states(midi, len, notes, default_channel, true),
        len,
        true,
    )
}

/// Explicit rest events required at the clip end for effective per-channel
/// controller and note-owned expression state. Derived from the messages the
/// clip actually emits inside its window (note curves exclude their exclusive
/// end), so terminal neutral points at a note boundary cannot hide a bent
/// note. Raw path helper for callers without groove context.
pub fn clip_reset_events(midi: &crate::model::MidiClip, len: i64) -> Vec<ControllerEvent> {
    let notes = effective_clip_reset_notes(midi, len);
    clip_reset_events_for_notes(midi, len, &notes, 0)
}

/// Raw-path expression-only resets for consolidation fallback callers.
pub fn clip_note_reset_events(midi: &crate::model::MidiClip, len: i64) -> Vec<ControllerEvent> {
    let notes = effective_clip_reset_notes(midi, len);
    clip_note_reset_events_for_notes(midi, len, &notes)
}

/// Rest events for a Session clip that may be interrupted before its final
/// authored value. Every resetting controller/expression channel the clip can
/// emit inside its window is returned to rest, even if the clip would later
/// have neutralised it itself.
pub fn clip_release_reset_events(midi: &crate::model::MidiClip, len: i64) -> Vec<ControllerEvent> {
    let notes = effective_clip_reset_notes(midi, len);
    clip_release_reset_events_for_notes(midi, len, &notes, 0)
}

/// RPN 0 (pitch-bend sensitivity) as a sequence of control changes:
/// select RPN 0, set semitones and cents, then deselect.
pub fn pitch_bend_range_rpn(semitones: u8) -> [(u8, u8); 6] {
    [
        (101, 0),
        (100, 0),
        (6, semitones.min(48)),
        (38, 0),
        (101, 127),
        (100, 127),
    ]
}

pub const DEFAULT_PITCH_BEND_RANGE: u8 = 2;

/// Common lanes offered in the editor selector, in display order.
pub const COMMON_CONTROLLERS: [ControllerTarget; 5] = [
    ControllerTarget::PitchBend,
    ControllerTarget::Cc(CC_MOD_WHEEL),
    ControllerTarget::Cc(CC_EXPRESSION),
    ControllerTarget::Cc(CC_SUSTAIN),
    ControllerTarget::ChannelPressure,
];

#[cfg(test)]
mod crop_tests {
    use super::*;

    fn lane(points: &[(i64, f32)]) -> ControllerLane {
        ControllerLane {
            target: ControllerTarget::PitchBend,
            midi_channel: None,
            points: points
                .iter()
                .map(|&(t, value)| ControllerPoint {
                    time: MusicalTime::from_ticks(t),
                    value,
                    step: false,
                    discontinuity: false,
                })
                .collect(),
            start_at_first: false,
        }
    }

    fn ticks(lane: &ControllerLane) -> Vec<(i64, f32)> {
        lane.points
            .iter()
            .map(|p| (p.time.ticks(), p.value))
            .collect()
    }

    #[test]
    fn right_crop_keeps_the_value_at_the_new_end() {
        let cut = lane(&[(0, 0.0), (1000, 1.0)]).crop(0, Some(500));
        assert_eq!(ticks(&cut), vec![(0, 0.0), (500, 0.5)]);
    }

    #[test]
    fn left_crop_rebases_and_keeps_the_value_at_the_new_start() {
        let cut = lane(&[(0, 0.0), (1000, 1.0)]).crop(250, None);
        assert_eq!(ticks(&cut), vec![(0, 0.25), (750, 1.0)]);
    }

    #[test]
    fn split_halves_meet_at_the_same_value() {
        let full = lane(&[(0, 0.2), (400, 0.6), (800, 1.0)]);
        let left = full.crop(0, Some(600));
        let right = full.crop(600, None);
        assert_eq!(left.points.last().unwrap().value, right.points[0].value);
        assert_eq!(right.points[0].time.ticks(), 0);
    }

    #[test]
    fn shifted_moves_every_point_without_cropping() {
        let lane = lane(&[(0, 0.3), (100, 0.7)]);
        let moved = lane.shifted(-200);
        assert_eq!(ticks(&moved), vec![(-200, 0.3), (-100, 0.7)]);
        assert_eq!(moved.shifted(200), lane);
    }

    #[test]
    fn hidden_points_are_windowed_out_of_playback() {
        let lane = ControllerLane {
            target: ControllerTarget::Cc(CC_MOD_WHEEL),
            midi_channel: None,
            points: vec![
                ControllerPoint {
                    time: MusicalTime::from_ticks(-240),
                    value: 0.2,
                    step: false,
                    discontinuity: false,
                },
                ControllerPoint {
                    time: MusicalTime::from_ticks(240),
                    value: 0.8,
                    step: false,
                    discontinuity: false,
                },
                ControllerPoint {
                    time: MusicalTime::from_ticks(960),
                    value: 0.0,
                    step: false,
                    discontinuity: false,
                },
            ],
            start_at_first: false,
        };
        let at_zero = lane.value_at(0).unwrap();
        assert!((at_zero - 0.5).abs() < 1.0e-6, "interpolated across tick 0");
        let events = clip_controller_events(&[lane], 480, false);
        let first = events.first().unwrap();
        assert_eq!(first.tick, 0);
        assert_eq!(
            first.raw,
            ControllerTarget::Cc(CC_MOD_WHEEL).to_raw(at_zero)
        );
        assert!(events.iter().all(|e| (0..480).contains(&e.tick)));
        // The ramp toward the hidden point at 960 is cut at the clip end.
        let last = events.last().unwrap();
        assert!(last.raw >= ControllerTarget::Cc(CC_MOD_WHEEL).to_raw(0.5));
    }

    #[test]
    fn crop_preserves_imported_step_mode_at_both_sides() {
        let lane = ControllerLane {
            target: ControllerTarget::PitchBend,
            midi_channel: None,
            points: vec![
                ControllerPoint {
                    time: MusicalTime::ZERO,
                    value: ControllerTarget::PitchBend.from_raw(8192),
                    step: true,
                    discontinuity: false,
                },
                ControllerPoint {
                    time: MusicalTime::from_ticks(480),
                    value: ControllerTarget::PitchBend.from_raw(12_288),
                    step: true,
                    discontinuity: false,
                },
            ],
            start_at_first: true,
        };
        let right = lane.crop(240, None);
        assert_eq!(right.points[0].time.ticks(), 0);
        assert!(right.points[0].step, "cut hold must remain a step");
        let right_events: Vec<(i64, u16)> = right
            .densify(480)
            .into_iter()
            .map(|event| (event.tick, event.raw))
            .collect();
        assert_eq!(
            right_events,
            vec![(0, 8192), (240, 12_288)],
            "splitting a step lane must not invent an earlier ramp"
        );
        let left = lane.crop(0, Some(240));
        assert!(left.points.iter().all(|point| point.step));
        let left_events: Vec<(i64, u16)> = left
            .densify(240)
            .into_iter()
            .map(|event| (event.tick, event.raw))
            .collect();
        assert_eq!(
            left_events,
            vec![(0, 8192)],
            "left step holds until its cut"
        );

        // Non-destructive left trim keeps hidden point then crops to clip
        // origin through the same path as a split's right half.
        let trimmed = lane.shifted(-240);
        let visible = trimmed.crop(0, None);
        assert!(
            visible.points[0].step,
            "left trim preserves the crossing step"
        );
        let visible_events: Vec<(i64, u16)> = visible
            .densify(480)
            .into_iter()
            .map(|event| (event.tick, event.raw))
            .collect();
        assert_eq!(
            visible_events, right_events,
            "left trim matches split right half"
        );
    }

    #[test]
    fn extending_left_shifts_points_later() {
        let moved = lane(&[(0, 0.3), (100, 0.7)]).crop(-200, None);
        assert_eq!(ticks(&moved), vec![(200, 0.3), (300, 0.7)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bend_raw_round_trips_and_centre_is_exact() {
        let t = ControllerTarget::PitchBend;
        assert_eq!(t.to_raw(0.5), 8192);
        assert_eq!(t.to_raw(0.0), 0);
        assert_eq!(t.to_raw(1.0), 16_383);
        for raw in [0, 1, 4096, 8191, 8192, 8193, 12_000, 16_383] {
            assert_eq!(t.to_raw(t.from_raw(raw)), raw);
        }
        let cc = ControllerTarget::Cc(1);
        for raw in 0..=127 {
            assert_eq!(cc.to_raw(cc.from_raw(raw)), raw);
        }
        assert_eq!(t.display(0.5), "+0");
    }

    #[test]
    fn value_at_interpolates_holds_and_steps() {
        let mut lane = ControllerLane::new(ControllerTarget::Cc(1));
        lane.set_point(100, 0.0, false);
        lane.set_point(200, 1.0, true);
        lane.set_point(300, 0.0, false);
        assert_eq!(lane.value_at(0), Some(0.0));
        assert_eq!(lane.value_at(150), Some(0.5));
        assert_eq!(lane.value_at(250), Some(1.0), "step holds");
        assert_eq!(lane.value_at(1000), Some(0.0));
        assert_eq!(
            ControllerLane::new(ControllerTarget::PitchBend).value_at(0),
            None
        );
    }

    #[test]
    fn densify_emits_start_value_ramps_only_on_change_and_stops_at_len() {
        let mut lane = ControllerLane::new(ControllerTarget::Cc(1));
        lane.set_point(0, 0.0, false);
        lane.set_point(PPQ, 1.0, false);
        lane.set_point(4 * PPQ, 1.0, false);
        let events = lane.densify(2 * PPQ);
        assert_eq!(
            events[0],
            ControllerEvent {
                tick: 0,
                target: lane.target,
                raw: 0,
                midi_channel: None,
            }
        );
        assert_eq!(events.last().unwrap().raw, 127);
        assert!(
            events
                .windows(2)
                .all(|w| w[0].tick < w[1].tick && w[0].raw != w[1].raw)
        );
        // One beat sampled every 1/128 note: at most 33 messages.
        assert!(events.len() <= 33 && events.len() > 20, "{}", events.len());
        assert!(events.iter().all(|e| e.tick < 2 * PPQ));
        // Flat lane: one message.
        let mut flat = ControllerLane::new(ControllerTarget::PitchBend);
        flat.set_point(0, 0.5, false);
        flat.set_point(PPQ, 0.5, false);
        assert_eq!(flat.densify(4 * PPQ).len(), 1);
    }

    #[test]
    fn clip_events_reset_bend_at_clip_end() {
        let mut lane = ControllerLane::new(ControllerTarget::PitchBend);
        lane.set_point(0, 0.5, false);
        lane.set_point(PPQ, 1.0, false);
        let events = clip_controller_events(&[lane.clone()], 2 * PPQ, true);
        let last = events.last().unwrap();
        assert_eq!((last.tick, last.raw), (2 * PPQ, 8192));
        let held = clip_controller_events(&[lane], 2 * PPQ, false);
        assert_eq!(held.last().unwrap().raw, 16_383);
    }

    #[test]
    fn pencil_and_line_replace_the_range() {
        let mut lane = ControllerLane::new(ControllerTarget::Cc(11));
        lane.set_point(50, 0.3, false);
        lane.set_point(500, 0.3, false);
        lane.paint((0, 0.0), (240, 1.0), 60);
        assert_eq!(
            lane.points
                .iter()
                .map(|p| p.time.ticks())
                .collect::<Vec<_>>(),
            vec![0, 60, 120, 180, 240, 500]
        );
        assert!((lane.value_at(120).unwrap() - 0.5).abs() < 1e-6);
        lane.draw_line((600, 1.0), (100, 0.0));
        assert_eq!(
            lane.points
                .iter()
                .map(|p| p.time.ticks())
                .collect::<Vec<_>>(),
            vec![0, 60, 100, 600]
        );
    }

    #[test]
    fn lanes_serialize_compactly() {
        let mut lane = ControllerLane::new(ControllerTarget::Cc(64));
        lane.set_point(0, 1.0, true);
        lane.set_point(10, 0.0, false);
        let text = serde_json::to_string(&lane).unwrap();
        assert_eq!(text.matches("step").count(), 1);
        let back: ControllerLane = serde_json::from_str(&text).unwrap();
        assert_eq!(back, lane);
        assert_eq!(pitch_bend_range_rpn(12)[2], (6, 12));
    }

    #[test]
    fn clip_reset_events_use_effective_output_and_exclusive_expression_ends() {
        use crate::model::{
            MidiClip, MidiNote, NoteExpression, NoteExpressionKind, NoteExpressionPoint,
        };
        use crate::time::MusicalTime;
        // Terminal neutral pitch at tick == note duration is excluded by
        // NoteExpression::events(), so the emitted bend is still non-neutral.
        let note = MidiNote {
            expression: Some(NoteExpression {
                channel: Some(1),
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
            duration: MusicalTime::from_ticks(480),
            velocity: 100,
            muted: false,
        };
        let midi = MidiClip::new(vec![note]);
        assert!(
            NoteExpression {
                channel: Some(1),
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
            }
            .events(480)
            .iter()
            .all(|(_, kind)| !matches!(kind, NoteExpressionKind::Pitch(8192)))
        );
        let resets = clip_reset_events(&midi, 480);
        assert!(
            resets.iter().any(|event| {
                event.tick == 480
                    && event.target == ControllerTarget::PitchBend
                    && event.raw == 8192
                    && event.midi_channel == Some(1)
            }),
            "exclusive neutral endpoint must not hide the emitted bend: {resets:?}"
        );

        // A member CC74 lane is timbre automation with neutral 64.
        let mut timbre = ControllerLane::new(ControllerTarget::Cc(74));
        timbre.midi_channel = Some(2);
        timbre.start_at_first = true;
        timbre.set_point(0, ControllerTarget::Cc(74).from_raw(110), false);
        timbre.set_point(110, ControllerTarget::Cc(74).from_raw(110), false);
        let mut midi = MidiClip {
            controllers: vec![timbre],
            ..Default::default()
        };
        let resets = clip_reset_events(&midi, 110);
        assert!(resets.iter().any(|event| {
            event.tick == 110
                && event.target == ControllerTarget::Cc(74)
                && event.raw == 64
                && event.midi_channel == Some(2)
        }));
        assert!(
            clip_release_reset_events(&midi, 110)
                .iter()
                .any(|event| { event.target == ControllerTarget::Cc(74) && event.raw == 64 })
        );

        // Early interruption before the clip's own later neutral point still
        // tracks everything it may have moved.
        let mut bend = ControllerLane::new(ControllerTarget::PitchBend);
        bend.start_at_first = true;
        bend.set_point(0, ControllerTarget::PitchBend.from_raw(10_000), true);
        bend.set_point(480, ControllerTarget::PitchBend.from_raw(8192), true);
        midi.controllers = vec![bend];
        assert!(
            clip_reset_events(&midi, 960).is_empty(),
            "final stored state is neutral"
        );
        assert!(
            clip_release_reset_events(&midi, 960)
                .iter()
                .any(|event| { event.target == ControllerTarget::PitchBend && event.raw == 8192 })
        );

        // Gaps and trims use the effective emitted window only: hidden points
        // are cropped, and a later note-owned timbre is reset on its channel.
        let mut trimmed = MidiClip::new(Vec::new());
        let mut lane = ControllerLane::new(ControllerTarget::Cc(74));
        lane.midi_channel = Some(3);
        lane.start_at_first = true;
        lane.set_point(-120, ControllerTarget::Cc(74).from_raw(20), false);
        lane.set_point(240, ControllerTarget::Cc(74).from_raw(90), false);
        trimmed.controllers.push(lane);
        let resets = clip_reset_events(&trimmed, 240);
        assert!(resets.iter().any(|event| {
            event.tick == 240 && event.midi_channel == Some(3) && event.raw == 64
        }));
    }
}

#[cfg(test)]
mod equal_tick_overdub_tests {
    use super::*;

    #[test]
    fn equal_first_breakpoint_overdub_keeps_the_original_pre_hold_for_a_ramp() {
        let mut lane = ControllerLane::new(ControllerTarget::Cc(74));
        lane.start_at_first = false;
        lane.set_point(960, ControllerTarget::Cc(74).from_raw(68), false);
        lane.set_point(1440, ControllerTarget::Cc(74).from_raw(100), false);
        let before = ControllerTarget::Cc(74).to_raw(lane.value_at(0).unwrap());
        lane.anchor_before_overdub(960);
        // The overdub replaces the original breakpoint at the same tick.
        lane.set_point(960, ControllerTarget::Cc(74).from_raw(20), false);
        assert_eq!(
            ControllerTarget::Cc(74).to_raw(lane.value_at(0).unwrap()),
            before,
            "tick zero must keep the pre-overdub hold"
        );
        assert_eq!(
            ControllerTarget::Cc(74).to_raw(lane.value_at(959).unwrap()),
            before,
            "the old hold must last through the tick before replacement"
        );
        assert_eq!(
            ControllerTarget::Cc(74).to_raw(lane.value_at(960).unwrap()),
            20,
            "the equal-tick replacement must take effect at its tick"
        );
        let events = lane.densify(1440);
        assert!(
            events
                .iter()
                .filter(|event| event.tick < 960)
                .all(|event| event.raw == before)
        );
    }
}
