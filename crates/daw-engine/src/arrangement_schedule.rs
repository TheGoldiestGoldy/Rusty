// SPDX-License-Identifier: GPL-3.0-or-later
//! Arrangement event schedule with loop unrolling and automation chase.
//!
//! Built and walked on the control thread only. The render engine wraps its
//! project clock at the loop end (see `EngineCommand::SetArrangementLoop`) but
//! keeps arrangement events on an *unwrapped* timeline, so this cursor emits
//! each loop pass at its unwrapped frame: lap 0 uses project frames as they
//! are, lap `k >= 1` starts at `end + (k - 1) * (end - start)`.

use std::collections::VecDeque;

use crate::engine::EngineCommand;
use crate::live_plugin::LiveMidiMessage;

pub type TimedCommand = (u64, EngineCommand);

/// Graph parameter driven by an automation curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// One automation lane compiled to sample frames for one graph node.
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationCurve {
    pub node: u32,
    pub param: AutomationParam,
    /// `(frame, value)`, sorted by frame. Empty curves are ignored.
    pub points: Vec<(u64, f32)>,
}

impl AutomationCurve {
    /// Value at `frame`: linear between points, held before the first and after the last.
    pub fn value_at(&self, frame: u64) -> Option<f32> {
        let first = self.points.first()?;
        if frame <= first.0 {
            return Some(first.1);
        }
        for pair in self.points.windows(2) {
            let ((a, va), (b, vb)) = (pair[0], pair[1]);
            if frame <= b {
                let span = (b - a).max(1) as f64;
                let f = (frame - a) as f64 / span;
                return Some(va + (vb - va) * f as f32);
            }
        }
        self.points.last().map(|p| p.1)
    }

    /// First point strictly after `frame`.
    pub fn next_point_after(&self, frame: u64) -> Option<(u64, f32)> {
        self.points.iter().copied().find(|(at, _)| *at > frame)
    }

    /// Command that sets this curve's parameter to `value` now.
    pub fn set_command(&self, value: f32) -> EngineCommand {
        self.set(value)
    }

    /// Command that ramps this curve's parameter to `value` over `frames`.
    pub fn ramp_command(&self, value: f32, frames: u64) -> EngineCommand {
        self.ramp(value, frames)
    }

    fn set(&self, value: f32) -> EngineCommand {
        match self.param {
            AutomationParam::Gain => EngineCommand::SetGain {
                node: self.node,
                gain: value,
            },
            AutomationParam::Pan => EngineCommand::SetPan {
                node: self.node,
                pan: value,
            },
            AutomationParam::Send { to } => EngineCommand::AutomateRouteGain {
                from: self.node,
                to,
                gain: value,
                frames: 0,
            },
            AutomationParam::NativeEffect { device, param } => {
                EngineCommand::AutomateNativeEffect {
                    node: self.node,
                    device,
                    param,
                    value,
                    frames: 0,
                }
            }
            AutomationParam::Plugin { insert, param } => EngineCommand::SetPluginParam {
                node: self.node,
                insert,
                param,
                value,
            },
        }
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
    events: Vec<TimedCommand>,
    curves: Vec<AutomationCurve>,
    /// Sent at every chase before anything else (e.g. pitch-bend range RPN).
    setup: Vec<EngineCommand>,
    /// Every (node, controller) any event moves, with its rest command.
    controllers: Vec<((u32, u16), EngineCommand)>,
}

/// Identity of a controller a command moves: `(node, key)` where key is the
/// CC number, 200 for pitch bend or 201 for channel pressure.
fn controller_key(command: &EngineCommand) -> Option<(u32, u16)> {
    match *command {
        EngineCommand::LiveMidi { node, message, .. } => match message {
            LiveMidiMessage::PitchBend(_) => Some((node, 200)),
            LiveMidiMessage::ChannelPressure(_) => Some((node, 201)),
            LiveMidiMessage::Sustain(_) => Some((node, 64)),
            LiveMidiMessage::ControlChange(cc, _) => Some((node, u16::from(cc))),
            _ => None,
        },
        EngineCommand::ControlChange {
            node, controller, ..
        } => Some((node, u16::from(controller))),
        _ => None,
    }
}

/// The resting value of a controller, used when playback starts before the
/// first message that moves it.
fn rest_command(node: u32, key: u16) -> EngineCommand {
    let target = match key {
        200 => daw_core::ControllerTarget::PitchBend,
        201 => daw_core::ControllerTarget::ChannelPressure,
        cc => daw_core::ControllerTarget::Cc(cc.min(127) as u8),
    };
    let raw = target.to_raw(target.default_value());
    EngineCommand::LiveMidi {
        node,
        channel: 0,
        message: crate::session::controller_message(target, raw),
    }
}

fn order_key(command: &EngineCommand) -> u8 {
    match command {
        EngineCommand::NoteOff { .. } => 0,
        EngineCommand::NoteOn { .. } => 2,
        _ => 1,
    }
}

impl ArrangementSchedule {
    /// `notes` are MIDI NoteOn/NoteOff events at project frames. Each curve
    /// adds one ramp per segment, starting at the segment's first point.
    pub fn new(mut events: Vec<TimedCommand>, curves: Vec<AutomationCurve>) -> Self {
        let curves: Vec<_> = curves
            .into_iter()
            .filter(|curve| !curve.points.is_empty())
            .collect();
        for curve in &curves {
            for pair in curve.points.windows(2) {
                let ((a, _), (b, vb)) = (pair[0], pair[1]);
                if b > a {
                    events.push((a, curve.ramp(vb, b - a)));
                }
            }
        }
        // NoteOff before mixer changes before NoteOn on a shared frame avoids
        // stuck or retriggered notes. The sort is stable for everything else.
        events.sort_by_key(|(frame, command)| (*frame, order_key(command)));
        let mut keys: Vec<(u32, u16)> = events
            .iter()
            .filter_map(|(_, command)| controller_key(command))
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
        for (_, command) in &self.events[..end] {
            if let Some(key) = controller_key(command)
                && let Ok(index) = state.binary_search_by_key(&key, |(k, _)| *k)
            {
                state[index].1 = *command;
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

    pub fn events(&self) -> &[TimedCommand] {
        &self.events
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty() && self.curves.is_empty() && self.setup.is_empty()
    }

    /// Notes sounding at `frame`: started before it and not yet released.
    pub fn active_notes_at(&self, frame: u64) -> Vec<(u32, u8, u8)> {
        let mut active = std::collections::BTreeMap::new();
        let end = self.events.partition_point(|(at, _)| *at < frame);
        for &(_, command) in &self.events[..end] {
            match command {
                EngineCommand::NoteOn {
                    node,
                    note,
                    velocity,
                } => {
                    active.insert((node, note), velocity);
                }
                EngineCommand::NoteOff { node, note } => {
                    active.remove(&(node, note));
                }
                _ => {}
            }
        }
        active
            .into_iter()
            .map(|((node, note), velocity)| (node, note, velocity))
            .collect()
    }

    /// Commands that put the mix into the state it has at `frame`: each
    /// automated parameter jumps to its value there and ramps on to its next
    /// point, then held notes restart.
    pub fn chase_at(&self, frame: u64) -> Vec<EngineCommand> {
        let mut out = self.setup.clone();
        out.extend(self.controllers_at(frame));
        for curve in &self.curves {
            let Some(value) = curve.value_at(frame) else {
                continue;
            };
            out.push(curve.set(value));
            if let Some((next, target)) = curve.next_point_after(frame) {
                out.push(curve.ramp(target, next - frame));
            }
        }
        for (node, note, velocity) in self.active_notes_at(frame) {
            out.push(EngineCommand::NoteOn {
                node,
                note,
                velocity,
            });
        }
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
    staged: VecDeque<TimedCommand>,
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
    pub fn peek(&mut self, schedule: &ArrangementSchedule) -> Option<TimedCommand> {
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
        for (node, note, _) in schedule.active_notes_at(end) {
            self.staged
                .push_back((boundary, EngineCommand::NoteOff { node, note }));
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
        mut push: impl FnMut(u64, EngineCommand) -> bool,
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
            out.push((frame, command));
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
    fn automation_is_restored_at_every_loop_start() {
        let curve = AutomationCurve {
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
        let got: Vec<_> = schedule.events().iter().map(|(_, c)| *c).collect();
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
    fn setup_commands_lead_every_chase_without_looping_forever() {
        let rpn = EngineCommand::ControlChange {
            node: 1,
            channel: 0,
            controller: 101,
            value: 0,
        };
        let schedule = ArrangementSchedule::new(vec![(10, on(1)), (20, off(1))], Vec::new())
            .with_setup(vec![rpn]);
        assert_eq!(schedule.chase_at(0)[0], rpn);
        // A loop with no events stops after one lap boundary (setup resent once).
        let mut cursor = ScheduleCursor::new(&schedule, 0, Some((100, 200)));
        assert_eq!(collect(&mut cursor, &schedule, u64::MAX).len(), 4);
    }
}
