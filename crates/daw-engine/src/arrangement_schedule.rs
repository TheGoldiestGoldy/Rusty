// SPDX-License-Identifier: GPL-3.0-or-later
//! Arrangement event schedule with loop unrolling and automation chase.
//!
//! Built and walked on the control thread only. The render engine wraps its
//! project clock at the loop end (see `EngineCommand::SetArrangementLoop`) but
//! keeps arrangement events on an *unwrapped* timeline, so this cursor emits
//! each loop pass at its unwrapped frame: lap 0 uses project frames as they
//! are, lap `k >= 1` starts at `end + (k - 1) * (end - start)`.

use std::collections::VecDeque;

use daw_core::AutomationSegment;

use crate::engine::EngineCommand;
use crate::live_plugin::LiveMidiMessage;

pub type TimedCommand = (u64, EngineCommand);
pub type TimedArrangementAction = (u64, ArrangementAction);

/// Curve data travels with the precompiled Arrangement schedule instead of
/// increasing the fixed command ring used for ordinary controls and MIDI.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ArrangementAction {
    Command(EngineCommand),
    Curve {
        node: u32,
        param: AutomationParam,
        span: AutomationSpan,
    },
}

impl From<EngineCommand> for ArrangementAction {
    fn from(command: EngineCommand) -> Self {
        Self::Command(command)
    }
}

impl ArrangementAction {
    pub fn engine_command(self) -> Option<EngineCommand> {
        match self {
            Self::Command(command) => Some(command),
            Self::Curve { .. } => None,
        }
    }
}

/// Graph parameter driven by an automation curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AutomationParam {
    Gain,
    Pan,
    /// Linear gain of an outgoing send to a return node.
    Send {
        to: u32,
    },
    /// Normalized parameter of a native insert on this node.
    NativeEffect {
        device: u64,
        param: u16,
    },
    /// A plug-in parameter (normalized) of the live insert `insert`.
    Plugin {
        insert: u64,
        param: u32,
    },
}

impl AutomationParam {
    pub(crate) fn set_command(self, node: u32, value: f32) -> EngineCommand {
        match self {
            AutomationParam::Gain => EngineCommand::SetGain { node, gain: value },
            AutomationParam::Pan => EngineCommand::SetPan { node, pan: value },
            AutomationParam::Send { to } => EngineCommand::AutomateRouteGain {
                from: node,
                to,
                gain: value,
                frames: 0,
            },
            AutomationParam::NativeEffect { device, param } => {
                EngineCommand::AutomateNativeEffect {
                    node,
                    device,
                    param,
                    value,
                    frames: 0,
                }
            }
            AutomationParam::Plugin { insert, param } => EngineCommand::SetPluginParam {
                node,
                insert,
                param,
                value,
            },
        }
    }
}

/// Copyable curve state installed by one command. Its phase remains relative
/// to the original segment even when playback starts or loops into its middle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutomationSpan {
    left: f32,
    right: f32,
    shape: AutomationSegment,
    frames: u64,
    offset: u64,
}

impl AutomationSpan {
    /// An affine parameter mapping keeps the segment shape and chase phase.
    pub(crate) fn map_endpoints(self, map: impl Fn(f32) -> f32) -> Self {
        Self {
            left: map(self.left),
            right: map(self.right),
            ..self
        }
    }

    pub(crate) fn new(
        left: f32,
        right: f32,
        shape: AutomationSegment,
        frames: u64,
        offset: u64,
    ) -> Self {
        Self {
            left,
            right,
            shape,
            frames,
            offset,
        }
    }

    pub(crate) fn value_at(self, additional_frames: u64) -> f32 {
        let at = self.offset.saturating_add(additional_frames);
        if at >= self.frames {
            self.right
        } else {
            let progress = (at as f64 / self.frames as f64) as f32;
            self.shape.interpolate(self.left, self.right, progress)
        }
    }

    pub(crate) fn target(self) -> f32 {
        self.right
    }

    pub(crate) fn plugin_update_due(self, elapsed: u64, step: u64) -> bool {
        let at = self.offset.saturating_add(elapsed);
        if self.frames <= step {
            at == self.frames / 2
        } else {
            at.is_multiple_of(step)
        }
    }

    pub(crate) fn remaining(self) -> u64 {
        self.frames - self.offset
    }

    /// Value for this frame followed by a one-frame advance toward the end.
    pub(crate) fn next(&mut self) -> f32 {
        let value = self.value_at(0);
        self.offset = self.offset.saturating_add(1).min(self.frames);
        value
    }
}

/// One automation lane compiled to sample frames for one graph node.
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationCurve {
    pub node: u32,
    pub param: AutomationParam,
    /// `(frame, value)`, sorted by frame. Empty curves are ignored.
    pub points: Vec<(u64, f32)>,
    /// Outgoing segment shape by point index. Missing entries mean linear.
    pub segments: Vec<AutomationSegment>,
}

impl AutomationCurve {
    fn segment(&self, index: usize) -> AutomationSegment {
        self.segments.get(index).copied().unwrap_or_default()
    }

    fn uses_exact_segments(&self) -> bool {
        self.segments
            .iter()
            .take(self.points.len().saturating_sub(1))
            .any(|shape| match shape {
                AutomationSegment::Linear => false,
                AutomationSegment::Hold => true,
                AutomationSegment::Curve { bend } => f32::from(*bend) != 0.0,
            })
    }

    fn span(&self, index: usize, frame: u64) -> Option<AutomationSpan> {
        let shape = self.segment(index);
        let (start, left) = self.points[index];
        let &(end, right) = self.points.get(index + 1)?;
        (shape != AutomationSegment::Hold && (start..end).contains(&frame)).then(|| {
            AutomationSpan {
                left,
                right,
                shape,
                frames: end - start,
                offset: frame - start,
            }
        })
    }

    fn curve_command(&self, span: AutomationSpan) -> ArrangementAction {
        ArrangementAction::Curve {
            node: self.node,
            param: self.param,
            span,
        }
    }

    /// Value at `frame`, held before the first point and after the last.
    pub fn value_at(&self, frame: u64) -> Option<f32> {
        self.value_at_with_mode(frame, self.uses_exact_segments())
    }

    fn value_at_with_mode(&self, frame: u64, exact: bool) -> Option<f32> {
        let first = self.points.first()?;
        if frame <= first.0 {
            return Some(first.1);
        }
        for (index, pair) in self.points.windows(2).enumerate() {
            let ((a, va), (b, vb)) = (pair[0], pair[1]);
            if frame <= b {
                let shape = self.segment(index);
                if shape == AutomationSegment::Hold {
                    return Some(if frame == b { vb } else { va });
                }
                let span = (b - a).max(1) as f64;
                let progress = (frame - a) as f64 / span;
                if frame == b && exact {
                    return Some(vb);
                }
                return Some(shape.interpolate(va, vb, progress as f32));
            }
        }
        self.points.last().map(|p| p.1)
    }

    pub(crate) fn chase(&self, frame: u64, mut apply: impl FnMut(ArrangementAction)) {
        let exact = self.uses_exact_segments();
        let Some(value) = self.value_at_with_mode(frame, exact) else {
            return;
        };
        apply(self.set(value).into());
        let next = self.points.partition_point(|(at, _)| *at <= frame);
        if let Some(&(end, target)) = self.points.get(next) {
            if exact {
                if let Some(span) = self.span(next.saturating_sub(1), frame) {
                    apply(self.curve_command(span));
                }
            } else {
                apply(self.ramp(target, end - frame).into());
            }
        }
    }

    fn set(&self, value: f32) -> EngineCommand {
        self.param.set_command(self.node, value)
    }

    fn ramp(&self, value: f32, frames: u64) -> EngineCommand {
        let duration_frames = frames.min(u64::from(u32::MAX)) as u32;
        match self.param {
            AutomationParam::Gain => EngineCommand::RampGain {
                node: self.node,
                target_gain: value,
                duration_frames,
            },
            AutomationParam::Pan => EngineCommand::RampPan {
                node: self.node,
                target_pan: value,
                duration_frames,
            },
            AutomationParam::Send { to } => EngineCommand::AutomateRouteGain {
                from: self.node,
                to,
                gain: value,
                frames: duration_frames,
            },
            AutomationParam::NativeEffect { device, param } => {
                EngineCommand::AutomateNativeEffect {
                    node: self.node,
                    device,
                    param,
                    value,
                    frames: duration_frames,
                }
            }
            AutomationParam::Plugin { insert, param } => EngineCommand::RampPluginParam {
                node: self.node,
                insert,
                param,
                target: value,
                duration_frames,
            },
        }
    }
}

/// Sorted arrangement events plus the automation curves that produced the
/// ramp events among them, so playback can start or wrap anywhere.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArrangementSchedule {
    events: Vec<TimedArrangementAction>,
    curves: Vec<AutomationCurve>,
    /// Sent at every chase before anything else (e.g. pitch-bend range RPN).
    setup: Vec<EngineCommand>,
    /// Every (node, controller) any event moves, with its rest command.
    controllers: Vec<((u32, u16), EngineCommand)>,
}

/// Identity of a controller, with the MIDI channel in the high byte.
pub(crate) fn controller_key(command: &EngineCommand) -> Option<(u32, u16)> {
    let (node, channel, control) = match *command {
        EngineCommand::LiveMidi {
            node,
            channel,
            message,
        } => {
            let control = match message {
                LiveMidiMessage::PitchBend(_) => 200,
                LiveMidiMessage::ChannelPressure(_) => 201,
                LiveMidiMessage::Sustain(_) => 64,
                LiveMidiMessage::ControlChange(cc, _) => u16::from(cc),
                _ => return None,
            };
            (node, channel, control)
        }
        EngineCommand::ControlChange {
            node,
            channel,
            controller,
            ..
        } => (node, channel, u16::from(controller)),
        _ => return None,
    };
    Some((node, (u16::from(channel) << 8) | control))
}

/// The resting value of a moved controller, retaining its MIDI channel.
fn rest_command(node: u32, key: u16) -> EngineCommand {
    let channel = (key >> 8) as u8;
    let target = match key & 0xff {
        200 => daw_core::ControllerTarget::PitchBend,
        201 => daw_core::ControllerTarget::ChannelPressure,
        cc => daw_core::ControllerTarget::Cc(cc.min(127) as u8),
    };
    let raw = if channel > 0 && target == daw_core::ControllerTarget::Cc(74) {
        64
    } else {
        target.to_raw(target.default_value())
    };
    EngineCommand::LiveMidi {
        node,
        channel,
        message: crate::session::controller_message(target, raw),
    }
}

fn order_key(command: &EngineCommand) -> u8 {
    match command {
        EngineCommand::NoteOff { .. }
        | EngineCommand::LiveMidi {
            message: LiveMidiMessage::NoteOff(_),
            ..
        } => 0,
        EngineCommand::NoteOn { .. }
        | EngineCommand::MidiFxNoteOn { .. }
        | EngineCommand::LiveMidi {
            message: LiveMidiMessage::NoteOn(..),
            ..
        }
        | EngineCommand::MidiFxMemberNoteOn { .. } => 2,
        EngineCommand::LiveMidi {
            message: LiveMidiMessage::PolyPressure(..),
            ..
        } => 3,
        _ => 1,
    }
}

impl ArrangementSchedule {
    /// `notes` are MIDI NoteOn/NoteOff events at project frames. Each curve
    /// adds one ramp per segment, starting at the segment's first point.
    pub fn new(commands: Vec<TimedCommand>, curves: Vec<AutomationCurve>) -> Self {
        let mut events: Vec<_> = commands
            .into_iter()
            .map(|(frame, command)| (frame, command.into()))
            .collect();
        let curves: Vec<_> = curves
            .into_iter()
            .filter(|curve| !curve.points.is_empty())
            .collect();
        for curve in &curves {
            let exact = curve.uses_exact_segments();
            for (index, pair) in curve.points.windows(2).enumerate() {
                let ((a, va), (b, vb)) = (pair[0], pair[1]);
                if b <= a {
                    continue;
                }
                if curve.segment(index) == AutomationSegment::Hold {
                    events.push((a, curve.set(va).into()));
                    events.push((b, curve.set(vb).into()));
                } else if exact {
                    // A shaped lane uses the original phase for all its segments,
                    // including adjacent linear ones. Entirely linear lanes retain
                    // the original ramp for unchanged PCM on existing projects.
                    let span = curve
                        .span(index, a)
                        .expect("non-hold segment with positive length");
                    events.push((a, curve.curve_command(span)));
                    events.push((b, curve.set(vb).into()));
                } else {
                    events.push((a, curve.ramp(vb, b - a).into()));
                }
            }
        }
        // NoteOff before mixer changes before NoteOn on a shared frame avoids
        // stuck or retriggered notes. The sort is stable for everything else.
        events.sort_by_key(|(frame, action)| {
            (
                *frame,
                action.engine_command().as_ref().map_or(1, order_key),
            )
        });
        let mut keys: Vec<(u32, u16)> = events
            .iter()
            .filter_map(|(_, action)| controller_key(&action.engine_command()?))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        let controllers = keys
            .into_iter()
            .map(|(node, key)| ((node, key), rest_command(node, key)))
            .collect();
        Self {
            events,
            curves,
            setup: Vec::new(),
            controllers,
        }
    }

    /// Commands repeated at the start of every chase, such as the pitch-bend
    /// range of each MIDI track, so a preset swap never loses them.
    pub fn with_setup(mut self, setup: Vec<EngineCommand>) -> Self {
        self.setup = setup;
        self
    }

    /// Controller state at `frame`: the last value each moved controller was
    /// given before it, or its rest value when nothing set it yet.
    pub fn controllers_at(&self, frame: u64) -> Vec<EngineCommand> {
        let mut state: Vec<((u32, u16), EngineCommand)> = self.controllers.clone();
        let end = self.events.partition_point(|(at, _)| *at < frame);
        for (_, action) in &self.events[..end] {
            if let Some(command) = action.engine_command()
                && let Some(key) = controller_key(&command)
                && let Ok(index) = state.binary_search_by_key(&key, |(k, _)| *k)
            {
                state[index].1 = command;
            }
        }
        state.into_iter().map(|(_, command)| command).collect()
    }

    /// Setup commands repeated at every chase (see [`Self::with_setup`]).
    pub fn setup(&self) -> &[EngineCommand] {
        &self.setup
    }

    /// Every moved controller's `(node, key)` and rest command.
    pub fn rest_commands(&self) -> &[((u32, u16), EngineCommand)] {
        &self.controllers
    }

    pub fn curves(&self) -> &[AutomationCurve] {
        &self.curves
    }

    pub fn events(&self) -> &[TimedArrangementAction] {
        &self.events
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty() && self.curves.is_empty() && self.setup.is_empty()
    }

    /// Notes sounding at `frame`: started before it and not yet released.
    pub fn active_notes_at(&self, frame: u64) -> Vec<(u32, u8, u8)> {
        self.active_note_commands_at(frame)
            .into_iter()
            .filter_map(|command| match command {
                EngineCommand::NoteOn {
                    node,
                    note,
                    velocity,
                }
                | EngineCommand::MidiFxNoteOn {
                    node,
                    note,
                    velocity,
                    ..
                } => Some((node, note, velocity)),
                EngineCommand::LiveMidi {
                    node,
                    message: LiveMidiMessage::NoteOn(note, velocity),
                    ..
                }
                | EngineCommand::MidiFxMemberNoteOn {
                    node,
                    note,
                    velocity,
                    ..
                } => Some((node, note, velocity)),
                _ => None,
            })
            .collect()
    }

    fn active_note_commands_at(&self, frame: u64) -> Vec<EngineCommand> {
        self.active_note_commands_window(frame, true)
    }

    /// Notes sounding immediately before an exclusive boundary: events at
    /// `frame` have not been dispatched yet, so a note ending exactly there
    /// is still held until the boundary release.
    fn active_note_commands_before(&self, frame: u64) -> Vec<EngineCommand> {
        self.active_note_commands_window(frame, false)
    }

    fn active_note_commands_window(
        &self,
        frame: u64,
        consume_offsets_at_frame: bool,
    ) -> Vec<EngineCommand> {
        let mut active = std::collections::BTreeMap::new();
        let end = self.events.partition_point(|(at, _)| *at < frame);
        let at_frame_end = self.events.partition_point(|(at, _)| *at <= frame);
        for &(_, action) in &self.events[..end] {
            let Some(command) = action.engine_command() else {
                continue;
            };
            match command {
                EngineCommand::NoteOn { node, note, .. }
                | EngineCommand::MidiFxNoteOn { node, note, .. } => {
                    active.insert((node, note, 0), command);
                }
                EngineCommand::NoteOff { node, note } => {
                    active.remove(&(node, note, 0));
                }
                EngineCommand::LiveMidi {
                    node,
                    channel,
                    message: LiveMidiMessage::NoteOn(note, _),
                }
                | EngineCommand::MidiFxMemberNoteOn {
                    node,
                    channel,
                    note,
                    ..
                } => {
                    active.insert((node, note, channel), command);
                }
                EngineCommand::LiveMidi {
                    node,
                    channel,
                    message: LiveMidiMessage::NoteOff(note),
                } => {
                    active.remove(&(node, note, channel));
                }
                _ => {}
            }
        }
        // A note-off at the target frame ends the note before playback from
        // `frame` starts; removing it here keeps chase from resurrecting a
        // note that ends exactly at the seek boundary. The event itself is
        // still dispatched below at its frame. Exclusive loop boundaries
        // instead need the still-sounding note so they can release it.
        if consume_offsets_at_frame {
            for &(_, action) in &self.events[end..at_frame_end] {
                let Some(command) = action.engine_command() else {
                    continue;
                };
                match command {
                    EngineCommand::NoteOff { node, note } => {
                        active.remove(&(node, note, 0));
                    }
                    EngineCommand::LiveMidi {
                        node,
                        channel,
                        message: LiveMidiMessage::NoteOff(note),
                    } => {
                        active.remove(&(node, note, channel));
                    }
                    _ => {}
                }
            }
        }
        active.into_values().collect()
    }

    /// Last pressure for each sounding note, cleared on every new note.
    fn active_pressure_commands_at(&self, frame: u64) -> Vec<EngineCommand> {
        let mut active = std::collections::BTreeSet::new();
        let mut pressure = std::collections::BTreeMap::new();
        let end = self.events.partition_point(|(at, _)| *at < frame);
        let at_frame_end = self.events.partition_point(|(at, _)| *at <= frame);
        for &(_, action) in &self.events[..end] {
            let Some(command) = action.engine_command() else {
                continue;
            };
            let (key, is_on) = match command {
                EngineCommand::NoteOn { node, note, .. }
                | EngineCommand::MidiFxNoteOn { node, note, .. } => ((node, note, 0), true),
                EngineCommand::NoteOff { node, note } => ((node, note, 0), false),
                EngineCommand::LiveMidi {
                    node,
                    channel,
                    message: LiveMidiMessage::NoteOn(note, _),
                }
                | EngineCommand::MidiFxMemberNoteOn {
                    node,
                    channel,
                    note,
                    ..
                } => ((node, note, channel), true),
                EngineCommand::LiveMidi {
                    node,
                    channel,
                    message: LiveMidiMessage::NoteOff(note),
                } => ((node, note, channel), false),
                EngineCommand::LiveMidi {
                    node,
                    channel,
                    message: LiveMidiMessage::PolyPressure(note, _),
                } => {
                    let key = (node, note, channel);
                    if active.contains(&key) {
                        pressure.insert(key, command);
                    }
                    continue;
                }
                _ => continue,
            };
            pressure.remove(&key);
            if is_on {
                active.insert(key);
            } else {
                active.remove(&key);
            }
        }
        for &(_, action) in &self.events[end..at_frame_end] {
            let Some(command) = action.engine_command() else {
                continue;
            };
            let key = match command {
                EngineCommand::NoteOff { node, note } => Some((node, note, 0)),
                EngineCommand::LiveMidi {
                    node,
                    channel,
                    message: LiveMidiMessage::NoteOff(note),
                } => Some((node, note, channel)),
                _ => None,
            };
            if let Some(key) = key {
                pressure.remove(&key);
                active.remove(&key);
            }
        }
        pressure.into_values().collect()
    }

    /// Commands that put the mix into the state it has at `frame`: each
    /// automated parameter jumps to its value there and ramps on to its next
    /// point, then held notes restart.
    pub fn chase_at(&self, frame: u64) -> Vec<ArrangementAction> {
        let mut out: Vec<_> = self
            .setup
            .iter()
            .copied()
            .map(ArrangementAction::from)
            .collect();
        out.extend(
            self.controllers_at(frame)
                .into_iter()
                .map(ArrangementAction::from),
        );
        for curve in &self.curves {
            curve.chase(frame, |command| out.push(command));
        }
        out.extend(
            self.active_note_commands_at(frame)
                .into_iter()
                .map(ArrangementAction::from),
        );
        out.extend(
            self.active_pressure_commands_at(frame)
                .into_iter()
                .map(ArrangementAction::from),
        );
        out
    }

    fn has_events_in(&self, start: u64, end: u64) -> bool {
        let first = self.events.partition_point(|(at, _)| *at < start);
        self.events.get(first).is_some_and(|(at, _)| *at < end)
    }
}

/// Walks an `ArrangementSchedule` from a play position, repeating the loop
/// region forever when one applies. Every item is an unwrapped frame.
#[derive(Clone, Debug)]
pub struct ScheduleCursor {
    play_start: u64,
    loop_range: Option<(u64, u64)>,
    lap: u64,
    next: usize,
    staged: VecDeque<TimedArrangementAction>,
    exhausted: bool,
}

impl ScheduleCursor {
    /// `loop_range` is `(start, end)` in project frames. It applies only when
    /// it has positive length and playback starts before its end, matching
    /// the engine's wrap rule.
    pub fn new(
        schedule: &ArrangementSchedule,
        play_start: u64,
        loop_range: Option<(u64, u64)>,
    ) -> Self {
        let loop_range = loop_range.filter(|(s, e)| e > s && play_start < *e);
        let staged = schedule
            .chase_at(play_start)
            .into_iter()
            .map(|command| (play_start, command))
            .collect();
        Self {
            play_start,
            loop_range,
            lap: 0,
            next: schedule.events.partition_point(|(at, _)| *at < play_start),
            staged,
            exhausted: false,
        }
    }

    pub fn loop_range(&self) -> Option<(u64, u64)> {
        self.loop_range
    }

    /// Unwrapped frame of project frame `frame` in the current lap.
    fn unwrapped(&self, frame: u64) -> u64 {
        match (self.loop_range, self.lap) {
            (Some((s, e)), lap) if lap > 0 => e + (lap - 1) * (e - s) + (frame - s),
            _ => frame,
        }
    }

    fn lap_end(&self) -> u64 {
        self.loop_range.map_or(u64::MAX, |(_, e)| e)
    }

    /// Next command without consuming it.
    pub fn peek(&mut self, schedule: &ArrangementSchedule) -> Option<TimedArrangementAction> {
        if let Some(&item) = self.staged.front() {
            return Some(item);
        }
        if self.exhausted {
            return None;
        }
        if let Some(&(frame, command)) = schedule.events.get(self.next)
            && frame < self.lap_end()
        {
            return Some((self.unwrapped(frame), command));
        }
        let Some((start, end)) = self.loop_range else {
            self.exhausted = true;
            return None;
        };
        // Lap boundary: release what is still held at the end, then restore
        // the state at the loop start for the next pass.
        let boundary = self.unwrapped(end);
        for command in schedule.active_note_commands_before(end) {
            let release = match command {
                EngineCommand::NoteOn { node, note, .. }
                | EngineCommand::MidiFxNoteOn { node, note, .. } => {
                    EngineCommand::NoteOff { node, note }
                }
                EngineCommand::LiveMidi {
                    node,
                    channel,
                    message: LiveMidiMessage::NoteOn(note, _),
                }
                | EngineCommand::MidiFxMemberNoteOn {
                    node,
                    channel,
                    note,
                    ..
                } => EngineCommand::LiveMidi {
                    node,
                    channel,
                    message: LiveMidiMessage::NoteOff(note),
                },
                _ => continue,
            };
            self.staged.push_back((boundary, release.into()));
        }
        let chase = schedule.chase_at(start);
        let repeats = chase.len() > schedule.setup.len() || schedule.has_events_in(start, end);
        for command in chase {
            self.staged.push_back((boundary, command));
        }
        if repeats {
            self.lap += 1;
            self.next = schedule.events.partition_point(|(at, _)| *at < start);
        } else {
            self.exhausted = true;
        }
        self.staged.front().copied()
    }

    /// Consume the item last returned by `peek`. Call only after `peek`
    /// returned `Some`.
    pub fn advance(&mut self) {
        if self.staged.pop_front().is_none() {
            self.next += 1;
        }
    }

    /// Hand every command up to and including `horizon` to `push`, stopping
    /// early (and keeping the command) when `push` returns false.
    pub fn drain_until(
        &mut self,
        schedule: &ArrangementSchedule,
        horizon: u64,
        mut push: impl FnMut(u64, ArrangementAction) -> bool,
    ) -> usize {
        let mut sent = 0;
        while let Some((frame, command)) = self.peek(schedule) {
            if frame > horizon || !push(frame, command) {
                break;
            }
            self.advance();
            sent += 1;
        }
        sent
    }

    pub fn play_start(&self) -> u64 {
        self.play_start
    }

    /// Map the engine's unwrapped timeline frame back to a project frame.
    pub fn project_frame_of(&self, timeline: u64) -> u64 {
        match self.loop_range {
            Some((s, e)) if timeline >= e => s + (timeline - e) % (e - s),
            _ => timeline,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(note: u8) -> EngineCommand {
        EngineCommand::NoteOn {
            node: 1,
            note,
            velocity: 100,
        }
    }
    fn off(note: u8) -> EngineCommand {
        EngineCommand::NoteOff { node: 1, note }
    }

    fn collect(
        cursor: &mut ScheduleCursor,
        schedule: &ArrangementSchedule,
        horizon: u64,
    ) -> Vec<TimedCommand> {
        let mut out = Vec::new();
        cursor.drain_until(schedule, horizon, |frame, command| {
            out.push((frame, command.engine_command().unwrap()));
            true
        });
        out
    }

    #[test]
    fn without_a_loop_events_play_once_from_the_start_position() {
        let schedule = ArrangementSchedule::new(
            vec![(100, on(60)), (200, off(60)), (300, on(62)), (400, off(62))],
            Vec::new(),
        );
        let mut cursor = ScheduleCursor::new(&schedule, 150, None);
        let got = collect(&mut cursor, &schedule, 10_000);
        // The note spanning the start position is chased.
        assert_eq!(
            got,
            vec![(150, on(60)), (200, off(60)), (300, on(62)), (400, off(62))]
        );
        assert!(cursor.peek(&schedule).is_none());
    }

    #[test]
    fn loop_repeats_region_on_the_unwrapped_timeline() {
        // Loop 1000..2000. One note inside, one crossing the end, one crossing the start.
        let schedule = ArrangementSchedule::new(
            vec![
                (900, on(50)),
                (1100, off(50)),
                (1200, on(60)),
                (1300, off(60)),
                (1900, on(70)),
                (2100, off(70)),
                (2500, on(80)),
            ],
            Vec::new(),
        );
        let mut cursor = ScheduleCursor::new(&schedule, 0, Some((1000, 2000)));
        let got = collect(&mut cursor, &schedule, 3999);
        assert_eq!(
            got,
            vec![
                (900, on(50)),
                (1100, off(50)),
                (1200, on(60)),
                (1300, off(60)),
                (1900, on(70)),
                // Lap 1 starts at unwrapped 2000: release, then chase note 50.
                (2000, off(70)),
                (2000, on(50)),
                (2100, off(50)),
                (2200, on(60)),
                (2300, off(60)),
                (2900, on(70)),
                (3000, off(70)),
                (3000, on(50)),
                (3100, off(50)),
                (3200, on(60)),
                (3300, off(60)),
                (3900, on(70)),
            ]
        );
        // Event after the loop end never plays.
        assert!(!got.iter().any(|(_, c)| *c == on(80)));
        assert_eq!(cursor.project_frame_of(3250), 1250);
        assert_eq!(cursor.project_frame_of(1999), 1999);
    }

    #[test]
    fn start_past_the_loop_end_plays_straight_through() {
        let schedule = ArrangementSchedule::new(vec![(2500, on(80))], Vec::new());
        let mut cursor = ScheduleCursor::new(&schedule, 2100, Some((1000, 2000)));
        assert_eq!(cursor.loop_range(), None);
        assert_eq!(collect(&mut cursor, &schedule, 5000), vec![(2500, on(80))]);
    }

    #[test]
    fn empty_loop_region_does_not_spin() {
        let schedule = ArrangementSchedule::new(vec![(10, on(1)), (20, off(1))], Vec::new());
        let mut cursor = ScheduleCursor::new(&schedule, 0, Some((100, 200)));
        assert_eq!(collect(&mut cursor, &schedule, u64::MAX).len(), 2);
    }

    #[test]
    fn failed_push_keeps_the_command_for_the_next_call() {
        let schedule = ArrangementSchedule::new(vec![(10, on(1)), (20, off(1))], Vec::new());
        let mut cursor = ScheduleCursor::new(&schedule, 0, None);
        let sent = cursor.drain_until(&schedule, 100, |_, _| false);
        assert_eq!(sent, 0);
        assert_eq!(collect(&mut cursor, &schedule, 100).len(), 2);
    }

    #[test]
    fn automation_ramps_per_segment_and_chases_mid_segment() {
        let curve = AutomationCurve {
            segments: Vec::new(),
            node: 7,
            param: AutomationParam::Gain,
            points: vec![(1000, 0.0), (2000, 1.0), (3000, 0.5)],
        };
        assert_eq!(curve.value_at(0), Some(0.0));
        assert_eq!(curve.value_at(1500), Some(0.5));
        assert_eq!(curve.value_at(9000), Some(0.5));
        let schedule = ArrangementSchedule::new(Vec::new(), vec![curve]);
        let mut cursor = ScheduleCursor::new(&schedule, 1500, None);
        let got = collect(&mut cursor, &schedule, u64::MAX);
        assert_eq!(
            got,
            vec![
                (1500, EngineCommand::SetGain { node: 7, gain: 0.5 }),
                (
                    1500,
                    EngineCommand::RampGain {
                        node: 7,
                        target_gain: 1.0,
                        duration_frames: 500
                    }
                ),
                (
                    2000,
                    EngineCommand::RampGain {
                        node: 7,
                        target_gain: 0.5,
                        duration_frames: 1000
                    }
                ),
            ]
        );
    }

    #[test]
    fn hold_segments_jump_and_adjacent_linear_chases_keep_their_phase() {
        let curve = AutomationCurve {
            node: 7,
            param: AutomationParam::Gain,
            points: vec![(0, 0.0), (8, 1.0), (12, 0.0)],
            segments: vec![AutomationSegment::Hold],
        };
        assert_eq!(curve.value_at(7), Some(0.0));
        assert_eq!(curve.value_at(8), Some(1.0));
        let schedule = ArrangementSchedule::new(Vec::new(), vec![curve]);
        assert_eq!(
            schedule.chase_at(7),
            vec![EngineCommand::SetGain { node: 7, gain: 0.0 }.into()]
        );
        let chase = schedule.chase_at(9);
        assert_eq!(
            chase[0],
            EngineCommand::SetGain {
                node: 7,
                gain: 0.75
            }
            .into()
        );
        let ArrangementAction::Curve { span, .. } = chase[1] else {
            panic!("expected a phased span")
        };
        assert_eq!(span.value_at(0), 0.75);
        assert_eq!(span.value_at(1), 0.5);
        assert_eq!(span.value_at(3), 0.0);
    }

    #[test]
    fn automation_is_restored_at_every_loop_start() {
        let curve = AutomationCurve {
            segments: Vec::new(),
            node: 3,
            param: AutomationParam::Pan,
            points: vec![(0, -1.0), (1000, 1.0)],
        };
        let schedule = ArrangementSchedule::new(Vec::new(), vec![curve]);
        let mut cursor = ScheduleCursor::new(&schedule, 0, Some((500, 1000)));
        let got = collect(&mut cursor, &schedule, 2000);
        let restores: Vec<_> = got
            .iter()
            .filter(|(_, c)| matches!(c, EngineCommand::SetPan { .. }))
            .collect();
        // Initial chase plus one restore per lap start (1000, 1500, 2000).
        assert_eq!(restores.len(), 4);
        assert!(
            restores[1..]
                .iter()
                .all(|(_, c)| *c == EngineCommand::SetPan { node: 3, pan: 0.0 })
        );
        assert_eq!(restores[1].0, 1000);
        assert_eq!(restores[2].0, 1500);
    }

    fn bend(node: u32, value: u16) -> EngineCommand {
        EngineCommand::LiveMidi {
            node,
            channel: 0,
            message: LiveMidiMessage::PitchBend(value),
        }
    }

    #[test]
    fn controllers_sort_between_note_off_and_note_on_on_a_shared_frame() {
        let schedule = ArrangementSchedule::new(
            vec![(100, on(60)), (100, bend(1, 12_000)), (100, off(59))],
            Vec::new(),
        );
        let got: Vec<_> = schedule
            .events()
            .iter()
            .filter_map(|(_, action)| action.engine_command())
            .collect();
        assert_eq!(got, vec![off(59), bend(1, 12_000), on(60)]);
    }

    #[test]
    fn chase_restores_the_last_controller_value_or_rest() {
        let schedule = ArrangementSchedule::new(
            vec![
                (100, bend(1, 12_000)),
                (200, bend(1, 16_000)),
                (300, on(60)),
            ],
            Vec::new(),
        );
        // Before the first message the wheel is at rest (centre).
        assert_eq!(schedule.controllers_at(50), vec![bend(1, 8192)]);
        assert_eq!(schedule.controllers_at(150), vec![bend(1, 12_000)]);
        assert_eq!(schedule.controllers_at(250), vec![bend(1, 16_000)]);
        let mut cursor = ScheduleCursor::new(&schedule, 250, None);
        let got = collect(&mut cursor, &schedule, 1000);
        assert_eq!(got, vec![(250, bend(1, 16_000)), (300, on(60))]);
    }

    #[test]
    fn member_cc74_rests_at_neutral_brightness_not_zero() {
        let cc74 = |channel, value| EngineCommand::LiveMidi {
            node: 1,
            channel,
            message: LiveMidiMessage::ControlChange(74, value),
        };
        let schedule = ArrangementSchedule::new(vec![(10, cc74(2, 100))], Vec::new());
        assert_eq!(schedule.controllers_at(0), vec![cc74(2, 64)]);
        assert_eq!(schedule.rest_commands()[0].1, cc74(2, 64));
        let master = ArrangementSchedule::new(vec![(10, cc74(0, 100))], Vec::new());
        assert_eq!(master.controllers_at(0), vec![cc74(0, 0)]);
    }

    #[test]
    fn loop_wrap_returns_bend_to_its_loop_start_value() {
        // Ramp up inside the loop 0..1000: every lap starts centred again.
        let schedule = ArrangementSchedule::new(
            vec![
                (0, bend(1, 8192)),
                (500, bend(1, 12_000)),
                (900, bend(1, 16_383)),
            ],
            Vec::new(),
        );
        let mut cursor = ScheduleCursor::new(&schedule, 0, Some((0, 1000)));
        let got = collect(&mut cursor, &schedule, 2999);
        let at_wraps: Vec<_> = got
            .iter()
            .filter(|(frame, _)| *frame == 1000 || *frame == 2000)
            .collect();
        assert!(
            at_wraps
                .iter()
                .any(|(f, c)| *f == 1000 && *c == bend(1, 8192))
        );
        assert!(
            at_wraps
                .iter()
                .any(|(f, c)| *f == 2000 && *c == bend(1, 8192))
        );
    }

    #[test]
    fn schedule_cursor_releases_notes_ending_at_the_exclusive_loop_end() {
        let master_on = EngineCommand::NoteOn {
            node: 1,
            note: 60,
            velocity: 100,
        };
        let master_off = EngineCommand::NoteOff { node: 1, note: 60 };
        let member_on = EngineCommand::LiveMidi {
            node: 1,
            channel: 2,
            message: LiveMidiMessage::NoteOn(64, 90),
        };
        let member_off = EngineCommand::LiveMidi {
            node: 1,
            channel: 2,
            message: LiveMidiMessage::NoteOff(64),
        };
        let schedule = ArrangementSchedule::new(
            vec![
                (120, master_on),
                (130, member_on),
                (200, master_off),
                (200, member_off),
            ],
            Vec::new(),
        );
        let mut cursor = ScheduleCursor::new(&schedule, 100, Some((100, 200)));
        let got = collect(&mut cursor, &schedule, 330);
        let at = |frame: u64, command: EngineCommand| {
            got.iter().any(|&(at, got)| at == frame && got == command)
        };
        assert!(at(120, master_on), "first master note starts: {got:?}");
        assert!(at(130, member_on), "first member note starts: {got:?}");
        assert!(
            at(200, master_off),
            "master release at exclusive boundary: {got:?}"
        );
        assert!(
            at(200, member_off),
            "member release at exclusive boundary: {got:?}"
        );
        assert!(at(220, master_on), "second lap master note: {got:?}");
        assert!(at(230, member_on), "second lap member note: {got:?}");
        assert!(
            at(300, master_off),
            "second master boundary release: {got:?}"
        );
        assert!(
            at(300, member_off),
            "second member boundary release: {got:?}"
        );
    }

    #[test]
    fn setup_commands_lead_every_chase_without_looping_forever() {
        let rpn = EngineCommand::ControlChange {
            node: 1,
            channel: 0,
            controller: 101,
            value: 0,
        };
        let schedule = ArrangementSchedule::new(vec![(10, on(1)), (20, off(1))], Vec::new())
            .with_setup(vec![rpn]);
        assert_eq!(schedule.chase_at(0)[0], rpn.into());
        // A loop with no events stops after one lap boundary (setup resent once).
        let mut cursor = ScheduleCursor::new(&schedule, 0, Some((100, 200)));
        assert_eq!(collect(&mut cursor, &schedule, u64::MAX).len(), 4);
    }
}
