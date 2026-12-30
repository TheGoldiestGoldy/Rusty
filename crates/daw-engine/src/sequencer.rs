// SPDX-License-Identifier: GPL-3.0-or-later
//! Audio-side arrangement sequencer (maturity 2).
//!
//! The UI compiles an [`ArrangementSchedule`] (notes, controller lanes,
//! automation ramps at project frames) and hands it to the engine inside the
//! graph it plays ([`crate::AudioGraph::set_sequencer`]). The render thread
//! then dispatches every event at its exact frame, block by block. There is
//! no lookahead window, no fixed-size queue for arrangement events, and the
//! UI thread's frame rate no longer affects timing.
//!
//! Seeks, loop wraps and graph swaps chase: controllers and automation jump
//! to their value at the new position and held notes are struck again. Chase
//! is realtime-safe and bounded: it starts from the nearest checkpoint (one
//! every [`CHECKPOINT`] events, built on the control thread) and replays at
//! most that many events into scratch buffers sized at build time.

use crate::arrangement_schedule::{
    ArrangementAction, ArrangementSchedule, AutomationCurve, TimedArrangementAction,
};
use crate::engine::EngineCommand;
use crate::live_plugin::LiveMidiMessage;

/// Events between chase checkpoints.
pub const CHECKPOINT: usize = 1024;
const NONE: u32 = u32::MAX;

/// See the module docs. Immutable after [`Self::new`] except for its scratch
/// state, which only the render thread touches.
#[derive(Debug)]
pub struct ArrangementSequencer {
    events: Box<[TimedArrangementAction]>,
    curves: Box<[AutomationCurve]>,
    plugin_lanes: Box<[(u32, u64, u32)]>,
    setup: Box<[EngineCommand]>,
    /// Every moved controller's rest command, sorted by `(node, key)`.
    rest: Box<[EngineCommand]>,
    /// Per event: index into `rest` of the controller it sets, or `NONE`.
    event_controller: Box<[u32]>,
    /// Per event: index into `pairs` of the note it starts or ends, or `NONE`.
    event_pair: Box<[u32]>,
    /// Per event: note receiving polyphonic pressure, or NONE.
    event_pressure_pair: Box<[u32]>,
    /// Every distinct node, note and MIDI channel the schedule plays.
    pairs: Box<[(u32, u8, u8)]>,
    /// Per checkpoint, per controller: index of the last event before the
    /// checkpoint that set it, or `NONE`.
    checkpoint_controllers: Box<[u32]>,
    /// Per checkpoint: range into `checkpoint_notes`.
    checkpoint_note_ranges: Box<[(u32, u32)]>,
    /// `(pair, velocity)` of notes sounding at each checkpoint.
    checkpoint_notes: Box<[(u32, u8, u32, u32)]>,
    // Render-thread state.
    controller_state: Box<[u32]>,
    /// Velocity of each sounding pair, 0 when silent.
    sounding: Box<[u8]>,
    sounding_event: Box<[u32]>,
    pressure_event: Box<[u32]>,
    /// Orders replacements: the engine never trades a sequencer for an
    /// older one (see [`crate::Controller::replace_sequencer`]).
    revision: u64,
    next: usize,
}

fn controller_key(action: &ArrangementAction) -> Option<(u32, u16)> {
    crate::arrangement_schedule::controller_key(&action.engine_command()?)
}

fn note_of(action: &ArrangementAction) -> Option<((u32, u8, u8), u8)> {
    match action.engine_command()? {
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
        } => Some(((node, note, 0), velocity.max(1))),
        EngineCommand::NoteOff { node, note } => Some(((node, note, 0), 0)),
        EngineCommand::MidiFxMemberNoteOn {
            node,
            channel,
            note,
            velocity,
            ..
        } => Some(((node, note, channel), velocity.max(1))),
        EngineCommand::LiveMidi {
            node,
            channel,
            message: LiveMidiMessage::NoteOn(note, velocity),
        } => Some(((node, note, channel), velocity.max(1))),
        EngineCommand::LiveMidi {
            node,
            channel,
            message: LiveMidiMessage::NoteOff(note),
        } => Some(((node, note, channel), 0)),
        _ => None,
    }
}

fn note_off(node: u32, note: u8, channel: u8) -> EngineCommand {
    if channel == 0 {
        EngineCommand::NoteOff { node, note }
    } else {
        EngineCommand::LiveMidi {
            node,
            channel,
            message: LiveMidiMessage::NoteOff(note),
        }
    }
}

impl ArrangementSequencer {
    /// Build on the control thread (allocates).
    pub fn new(schedule: &ArrangementSchedule) -> Self {
        let _shared = crate::process::shared_scope();
        let events: Box<[TimedArrangementAction]> = schedule.events().into();
        let mut keys: Vec<(u32, u16)> = events
            .iter()
            .filter_map(|(_, command)| controller_key(command))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        let rest_by_key = schedule.rest_commands();
        let rest: Box<[EngineCommand]> = keys
            .iter()
            .map(|key| {
                rest_by_key
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, command)| *command)
                    .unwrap_or(EngineCommand::AllNotesOff { node: key.0 })
            })
            .collect();
        let mut pairs: Vec<(u32, u8, u8)> = events
            .iter()
            .filter_map(|(_, command)| note_of(command).map(|(pair, _)| pair))
            .collect();
        pairs.sort_unstable();
        pairs.dedup();
        let event_controller: Box<[u32]> = events
            .iter()
            .map(|(_, command)| {
                controller_key(command)
                    .and_then(|key| keys.binary_search(&key).ok())
                    .map_or(NONE, |i| i as u32)
            })
            .collect();
        let event_pair: Box<[u32]> = events
            .iter()
            .map(|(_, command)| {
                note_of(command)
                    .and_then(|(pair, _)| pairs.binary_search(&pair).ok())
                    .map_or(NONE, |i| i as u32)
            })
            .collect();
        let event_pressure_pair: Box<[u32]> = events
            .iter()
            .map(|(_, action)| match action.engine_command() {
                Some(EngineCommand::LiveMidi {
                    node,
                    channel,
                    message: LiveMidiMessage::PolyPressure(note, _),
                }) => pairs
                    .binary_search(&(node, note, channel))
                    .map_or(NONE, |index| index as u32),
                _ => NONE,
            })
            .collect();
        // Checkpoints: state before event `c * CHECKPOINT`.
        let checkpoints = events.len() / CHECKPOINT + 1;
        let mut checkpoint_controllers = Vec::with_capacity(checkpoints * keys.len());
        let mut checkpoint_note_ranges = Vec::with_capacity(checkpoints);
        let mut checkpoint_notes = Vec::new();
        let mut controllers = vec![NONE; keys.len()];
        let mut sounding = vec![0_u8; pairs.len()];
        let mut sounding_event = vec![NONE; pairs.len()];
        let mut pressure_event = vec![NONE; pairs.len()];
        for index in 0..=events.len() {
            if index % CHECKPOINT == 0 {
                checkpoint_controllers.extend_from_slice(&controllers);
                let start = checkpoint_notes.len() as u32;
                checkpoint_notes.extend(sounding.iter().enumerate().filter(|(_, v)| **v > 0).map(
                    |(pair, v)| (pair as u32, *v, sounding_event[pair], pressure_event[pair]),
                ));
                checkpoint_note_ranges.push((start, checkpoint_notes.len() as u32));
            }
            if index == events.len() {
                break;
            }
            if event_controller[index] != NONE {
                controllers[event_controller[index] as usize] = index as u32;
            }
            if event_pair[index] != NONE
                && let Some((_, velocity)) = note_of(&events[index].1)
            {
                let pair = event_pair[index] as usize;
                sounding[pair] = velocity;
                sounding_event[pair] = if velocity > 0 { index as u32 } else { NONE };
                pressure_event[pair] = NONE;
            }
            let pair = event_pressure_pair[index];
            if pair != NONE && sounding[pair as usize] > 0 {
                pressure_event[pair as usize] = index as u32;
            }
        }
        let mut plugin_lanes: Vec<_> = schedule
            .curves()
            .iter()
            .filter_map(|curve| match curve.param {
                crate::AutomationParam::Plugin { insert, param } => {
                    Some((curve.node, insert, param))
                }
                _ => None,
            })
            .collect();
        plugin_lanes.sort_unstable();
        Self {
            curves: schedule.curves().into(),
            plugin_lanes: plugin_lanes.into_boxed_slice(),
            setup: schedule.setup().into(),
            rest,
            event_controller,
            event_pair,
            event_pressure_pair,
            controller_state: vec![NONE; keys.len()].into(),
            sounding: vec![0; pairs.len()].into(),
            sounding_event: vec![NONE; pairs.len()].into(),
            pressure_event: vec![NONE; pairs.len()].into(),
            pairs: pairs.into(),
            checkpoint_controllers: checkpoint_controllers.into(),
            checkpoint_note_ranges: checkpoint_note_ranges.into(),
            checkpoint_notes: checkpoint_notes.into(),
            events,
            next: 0,
            revision: 0,
        }
    }

    /// Tag with the control thread's build counter; higher is newer.
    pub fn with_revision(mut self, revision: u64) -> Self {
        self.revision = revision;
        self
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn owns_plugin_parameter(&self, node: u32, insert: u64, param: u32) -> bool {
        self.plugin_lanes
            .binary_search(&(node, insert, param))
            .is_ok()
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty() && self.curves.is_empty() && self.setup.is_empty()
    }

    /// Project frame of the next event to dispatch.
    pub fn next_frame(&self) -> Option<u64> {
        self.events.get(self.next).map(|(frame, _)| *frame)
    }

    /// Dispatch every event at or before `frame`, in order. Realtime-safe.
    pub fn dispatch_until(&mut self, frame: u64, mut apply: impl FnMut(ArrangementAction)) {
        while let Some(&(at, command)) = self.events.get(self.next) {
            if at > frame {
                break;
            }
            if let Some(pair) = self.event_pair.get(self.next).copied()
                && pair != NONE
                && let Some((_, velocity)) = note_of(&command)
            {
                self.sounding[pair as usize] = velocity;
                self.sounding_event[pair as usize] =
                    if velocity > 0 { self.next as u32 } else { NONE };
                self.pressure_event[pair as usize] = NONE;
            }
            let pair = self.event_pressure_pair[self.next];
            if pair != NONE && self.sounding[pair as usize] > 0 {
                self.pressure_event[pair as usize] = self.next as u32;
            }
            apply(command);
            self.next += 1;
        }
    }

    /// Release every note this sequencer started that is still sounding.
    pub fn release_all(&mut self, mut apply: impl FnMut(EngineCommand)) {
        for (pair, velocity) in self.sounding.iter_mut().enumerate() {
            if *velocity > 0 {
                let (node, note, channel) = self.pairs[pair];
                apply(note_off(node, note, channel));
                *velocity = 0;
            }
        }
    }

    /// Put the mix into its state at `frame` and continue from there: setup
    /// commands, every moved controller's value, each automation curve's
    /// value plus a ramp to its next point, then notes sounding at `frame`.
    /// Realtime-safe; replays at most [`CHECKPOINT`] events.
    pub fn chase(&mut self, frame: u64, mut apply: impl FnMut(ArrangementAction)) {
        let end = self.restore_state(frame);
        self.apply_state(frame, &mut apply);
        for (pair, &velocity) in self.sounding.iter().enumerate() {
            if velocity > 0 {
                let (node, note, _) = self.pairs[pair];
                apply(self.held_command(pair, node, note, velocity).into());
            }
        }
        self.apply_pressure(&mut apply);
        self.next = end;
    }

    /// Like [`Self::chase`], but `previous` (the sequencer this one replaces
    /// after an edit) is still playing into the same graph: notes sounding
    /// in both keep sounding, notes only `previous` holds are released and
    /// notes only this one holds are struck. Realtime-safe.
    pub fn take_over(
        &mut self,
        frame: u64,
        previous: &mut ArrangementSequencer,
        mut apply: impl FnMut(ArrangementAction),
    ) {
        let end = self.restore_state(frame);
        self.apply_state(frame, &mut apply);
        for (pair, &velocity) in self.sounding.iter().enumerate() {
            let (node, note, channel) = self.pairs[pair];
            if velocity > 0 && !previous.is_sounding(node, note, channel) {
                apply(self.held_command(pair, node, note, velocity).into());
            }
        }
        for (pair, velocity) in previous.sounding.iter_mut().enumerate() {
            let (node, note, channel) = previous.pairs[pair];
            if *velocity > 0 && !self.is_sounding(node, note, channel) {
                apply(note_off(node, note, channel).into());
            }
            *velocity = 0;
        }
        self.apply_pressure(&mut apply);
        self.next = end;
    }

    /// Chase at a live graph swap whose new graph took over some voices from
    /// the old one. Like [`Self::chase`], but each NoteOn comes with whether
    /// `previous` (the old graph's sequencer) already holds that note, so
    /// the caller can skip striking voices that moved over; notes only
    /// `previous` holds are released. Realtime-safe.
    pub fn hand_over(
        &mut self,
        frame: u64,
        previous: &mut ArrangementSequencer,
        mut apply: impl FnMut(ArrangementAction, bool),
    ) {
        let end = self.restore_state(frame);
        self.apply_state(frame, &mut |command| apply(command, false));
        for (pair, &velocity) in self.sounding.iter().enumerate() {
            if velocity > 0 {
                let (node, note, channel) = self.pairs[pair];
                apply(
                    self.held_command(pair, node, note, velocity).into(),
                    previous.is_sounding(node, note, channel),
                );
            }
        }
        for (pair, velocity) in previous.sounding.iter_mut().enumerate() {
            let (node, note, channel) = previous.pairs[pair];
            if *velocity > 0 && !self.is_sounding(node, note, channel) {
                apply(note_off(node, note, channel).into(), false);
            }
            *velocity = 0;
        }
        self.apply_pressure(&mut |action| apply(action, false));
        self.next = end;
    }

    fn held_command(&self, pair: usize, node: u32, note: u8, velocity: u8) -> EngineCommand {
        self.events.get(self.sounding_event[pair] as usize).map_or(
            EngineCommand::NoteOn {
                node,
                note,
                velocity,
            },
            |event| {
                event.1.engine_command().unwrap_or(EngineCommand::NoteOn {
                    node,
                    note,
                    velocity,
                })
            },
        )
    }

    fn is_sounding(&self, node: u32, note: u8, channel: u8) -> bool {
        self.pairs
            .binary_search(&(node, note, channel))
            .is_ok_and(|pair| self.sounding[pair] > 0)
    }

    /// Rebuild controller and note state at `frame` from the nearest
    /// checkpoint. Returns the index of the first event at or after `frame`.
    fn restore_state(&mut self, frame: u64) -> usize {
        let end = self.events.partition_point(|(at, _)| *at < frame);
        let checkpoint = end / CHECKPOINT;
        let width = self.controller_state.len();
        self.controller_state.copy_from_slice(
            &self.checkpoint_controllers[checkpoint * width..(checkpoint + 1) * width],
        );
        self.sounding.fill(0);
        self.sounding_event.fill(NONE);
        self.pressure_event.fill(NONE);
        let (start, stop) = self.checkpoint_note_ranges[checkpoint];
        for &(pair, velocity, event, pressure) in
            &self.checkpoint_notes[start as usize..stop as usize]
        {
            self.sounding[pair as usize] = velocity;
            self.sounding_event[pair as usize] = event;
            self.pressure_event[pair as usize] = pressure;
        }
        for index in checkpoint * CHECKPOINT..end {
            let controller = self.event_controller[index];
            if controller != NONE {
                self.controller_state[controller as usize] = index as u32;
            }
            let pair = self.event_pair[index];
            if pair != NONE
                && let Some((_, velocity)) = note_of(&self.events[index].1)
            {
                self.sounding[pair as usize] = velocity;
                self.sounding_event[pair as usize] = if velocity > 0 { index as u32 } else { NONE };
                self.pressure_event[pair as usize] = NONE;
            }
            let pair = self.event_pressure_pair[index];
            if pair != NONE && self.sounding[pair as usize] > 0 {
                self.pressure_event[pair as usize] = index as u32;
            }
        }
        // Note-offs at the target frame end their notes before playback from
        // `frame` begins; do not chase them back as sounding notes.
        let at_frame_end = self.events.partition_point(|(at, _)| *at <= frame);
        for index in end..at_frame_end {
            let pair = self.event_pair[index];
            if pair != NONE
                && note_of(&self.events[index].1).is_some_and(|(_, velocity)| velocity == 0)
            {
                let pair = pair as usize;
                self.sounding[pair] = 0;
                self.sounding_event[pair] = NONE;
                self.pressure_event[pair] = NONE;
            }
        }
        end
    }

    fn apply_pressure(&self, apply: &mut impl FnMut(ArrangementAction)) {
        for (pair, &event) in self.pressure_event.iter().enumerate() {
            if self.sounding[pair] > 0 && event != NONE {
                apply(self.events[event as usize].1);
            }
        }
    }

    /// Setup commands, controller values and automation at `frame`.
    fn apply_state(&self, frame: u64, apply: &mut impl FnMut(ArrangementAction)) {
        for &command in self.setup.iter() {
            apply(command.into());
        }
        for (controller, &last) in self.controller_state.iter().enumerate() {
            apply(if last == NONE {
                self.rest[controller].into()
            } else {
                self.events[last as usize].1
            });
        }
        for curve in self.curves.iter() {
            curve.chase(frame, &mut *apply);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrangement_schedule::AutomationParam;

    fn on(node: u32, note: u8, velocity: u8) -> EngineCommand {
        EngineCommand::NoteOn {
            node,
            note,
            velocity,
        }
    }
    fn off(node: u32, note: u8) -> EngineCommand {
        EngineCommand::NoteOff { node, note }
    }
    fn bend(node: u32, value: u16) -> EngineCommand {
        EngineCommand::LiveMidi {
            node,
            channel: 0,
            message: LiveMidiMessage::PitchBend(value),
        }
    }

    fn many_notes(count: u64) -> ArrangementSchedule {
        let mut events = Vec::new();
        for i in 0..count {
            let note = (i % 24) as u8 + 48;
            events.push((i * 100, on(1 + (i % 3) as u32, note, 90)));
            events.push((i * 100 + 250, off(1 + (i % 3) as u32, note)));
            if i % 7 == 0 {
                events.push((i * 100 + 10, bend(1, (i * 37 % 16_384) as u16)));
            }
        }
        let curve = AutomationCurve {
            segments: Vec::new(),
            node: 1,
            param: AutomationParam::Gain,
            points: vec![(0, 0.0), (50_000, 1.0), (90_000, 0.5)],
        };
        ArrangementSchedule::new(events, vec![curve])
    }

    fn collect(f: impl FnOnce(&mut dyn FnMut(EngineCommand))) -> Vec<EngineCommand> {
        let mut out = Vec::new();
        f(&mut |command| out.push(command));
        out
    }

    #[test]
    fn member_controller_chase_keeps_channels_separate() {
        let bend = |channel, value| EngineCommand::LiveMidi {
            node: 1,
            channel,
            message: LiveMidiMessage::PitchBend(value),
        };
        let schedule =
            ArrangementSchedule::new(vec![(10, bend(1, 9000)), (20, bend(2, 7000))], vec![]);
        let mut sequencer = ArrangementSequencer::new(&schedule);
        let mut before = Vec::new();
        sequencer.chase(5, |action| before.push(action.engine_command().unwrap()));
        assert!(before.contains(&bend(1, 8192)));
        assert!(before.contains(&bend(2, 8192)));
        let mut after = Vec::new();
        sequencer.chase(30, |action| after.push(action.engine_command().unwrap()));
        assert!(after.contains(&bend(1, 9000)));
        assert!(after.contains(&bend(2, 7000)));
    }

    #[test]
    fn member_pressure_chase_follows_note_on_and_does_not_leak_after_retrigger() {
        let on = EngineCommand::LiveMidi {
            node: 1,
            channel: 2,
            message: LiveMidiMessage::NoteOn(60, 100),
        };
        let off = EngineCommand::LiveMidi {
            node: 1,
            channel: 2,
            message: LiveMidiMessage::NoteOff(60),
        };
        let pressure = EngineCommand::LiveMidi {
            node: 1,
            channel: 2,
            message: LiveMidiMessage::PolyPressure(60, 77),
        };
        let schedule = ArrangementSchedule::new(
            vec![(0, on), (10, pressure), (100, off), (110, on), (200, off)],
            vec![],
        );
        let mut seq = ArrangementSequencer::new(&schedule);
        let mut output = Vec::new();
        seq.chase(50, |action| output.push(action.engine_command().unwrap()));
        assert_eq!(output, vec![on, pressure]);
        assert_eq!(
            schedule
                .chase_at(50)
                .iter()
                .map(|action| action.engine_command().unwrap())
                .collect::<Vec<_>>(),
            output
        );
        output.clear();
        seq.chase(150, |action| output.push(action.engine_command().unwrap()));
        assert_eq!(output, vec![on]);
        assert_eq!(
            schedule
                .chase_at(150)
                .iter()
                .map(|action| action.engine_command().unwrap())
                .collect::<Vec<_>>(),
            output
        );
    }

    #[test]
    fn member_channels_chase_and_release_independently() {
        let on_member = |channel| EngineCommand::LiveMidi {
            node: 1,
            channel,
            message: LiveMidiMessage::NoteOn(60, 100),
        };
        let off_member = |channel| EngineCommand::LiveMidi {
            node: 1,
            channel,
            message: LiveMidiMessage::NoteOff(60),
        };
        let schedule = ArrangementSchedule::new(
            vec![
                (0, on_member(1)),
                (0, on_member(2)),
                (100, off_member(1)),
                (200, off_member(2)),
            ],
            vec![],
        );
        let mut sequencer = ArrangementSequencer::new(&schedule);
        let mut chased = Vec::new();
        sequencer.chase(50, |action| chased.push(action.engine_command().unwrap()));
        assert!(chased.contains(&on_member(1)));
        assert!(chased.contains(&on_member(2)));
        let released = collect(|emit| sequencer.release_all(emit));
        assert!(released.contains(&off_member(1)));
        assert!(released.contains(&off_member(2)));
        let mut after_first = Vec::new();
        sequencer.chase(150, |action| {
            after_first.push(action.engine_command().unwrap())
        });
        assert!(!after_first.contains(&on_member(1)));
        assert!(after_first.contains(&on_member(2)));
    }

    #[test]
    fn chase_does_not_restrike_notes_ending_at_the_target_frame() {
        let schedule = ArrangementSchedule::new(
            vec![
                (0, on(1, 60, 100)),
                (240, off(1, 60)),
                (240, on(1, 67, 100)),
                (480, off(1, 67)),
            ],
            Vec::new(),
        );
        let mut sequencer = ArrangementSequencer::new(&schedule);
        let mut chased = Vec::new();
        sequencer.chase(240, |action| chased.push(action.engine_command().unwrap()));
        assert!(
            !chased.contains(&on(1, 60, 100)),
            "a note ending at the seek frame must not be restruck"
        );
        assert!(!chased.contains(&on(1, 67, 100)));
        assert!(
            schedule
                .chase_at(240)
                .iter()
                .all(|action| action.engine_command() != Some(on(1, 60, 100))),
            "reference chase must also exclude notes ending at the target frame"
        );
    }

    #[test]
    fn chase_matches_the_schedule_reference_at_every_position() {
        let schedule = many_notes(3_000); // several checkpoints
        let mut sequencer = ArrangementSequencer::new(&schedule);
        for frame in [
            0, 1, 99, 100, 101, 102_400, 150_013, 299_999, 300_100, 400_000,
        ] {
            let mut got = collect(|apply| {
                sequencer.chase(frame, |action| apply(action.engine_command().unwrap()))
            });
            let mut expected: Vec<_> = schedule
                .chase_at(frame)
                .into_iter()
                .filter_map(ArrangementAction::engine_command)
                .collect();
            // Same commands; the reference orders controllers by key too.
            let key = |c: &EngineCommand| format!("{c:?}");
            got.sort_by_key(key);
            expected.sort_by_key(key);
            assert_eq!(got, expected, "chase at {frame}");
            assert_eq!(
                sequencer.next_frame(),
                schedule
                    .events()
                    .iter()
                    .map(|(f, _)| *f)
                    .find(|f| *f >= frame),
            );
        }
    }

    #[test]
    fn dispatch_walks_every_event_once_in_order_and_tracks_sounding_notes() {
        let schedule = many_notes(500);
        let mut sequencer = ArrangementSequencer::new(&schedule);
        let _ =
            collect(|apply| sequencer.chase(0, |action| apply(action.engine_command().unwrap())));
        let mut seen = Vec::new();
        let mut frame = 0;
        while let Some(next) = sequencer.next_frame() {
            frame = frame.max(next);
            sequencer.dispatch_until(frame, |command| seen.push((frame, command)));
            frame += 37;
        }
        let expected: Vec<_> = schedule.events().iter().map(|(_, c)| *c).collect();
        let got: Vec<_> = seen.iter().map(|(_, c)| *c).collect();
        assert_eq!(got, expected);
        // Everything released by the end.
        assert!(collect(|apply| sequencer.release_all(apply)).is_empty());
    }

    #[test]
    fn release_all_ends_exactly_the_sounding_notes() {
        let schedule = ArrangementSchedule::new(
            vec![(0, on(1, 60, 100)), (10, on(2, 64, 80)), (20, off(1, 60))],
            Vec::new(),
        );
        let mut sequencer = ArrangementSequencer::new(&schedule);
        sequencer.chase(0, |_| {});
        sequencer.dispatch_until(15, |_| {});
        assert_eq!(
            collect(|apply| sequencer.release_all(apply)),
            vec![off(1, 60), off(2, 64)]
        );
        assert!(collect(|apply| sequencer.release_all(apply)).is_empty());
    }

    #[test]
    fn take_over_keeps_shared_notes_and_swaps_the_rest() {
        // Before the edit: 60 and 62 held at frame 50. After: 60 and 64.
        let before = ArrangementSchedule::new(
            vec![
                (0, on(1, 60, 100)),
                (10, on(1, 62, 90)),
                (100, off(1, 60)),
                (100, off(1, 62)),
            ],
            Vec::new(),
        );
        let after = ArrangementSchedule::new(
            vec![
                (0, on(1, 60, 100)),
                (20, on(1, 64, 70)),
                (100, off(1, 60)),
                (120, off(1, 64)),
            ],
            Vec::new(),
        );
        let mut old = ArrangementSequencer::new(&before);
        old.chase(0, |_| {});
        old.dispatch_until(50, |_| {});
        let mut new = ArrangementSequencer::new(&after);
        let commands = collect(|apply| {
            new.take_over(51, &mut old, |action| {
                apply(action.engine_command().unwrap())
            })
        });
        assert_eq!(commands, vec![on(1, 64, 70), off(1, 62)]);
        assert!(collect(|apply| old.release_all(apply)).is_empty());
        assert_eq!(new.next_frame(), Some(100));
        assert_eq!(
            collect(|apply| new.release_all(apply)),
            vec![off(1, 60), off(1, 64)]
        );
    }
}

#[cfg(test)]
mod midi_fx_scale_chase_tests {
    use super::*;
    use daw_core::{PitchClass, ScaleDefinition, ScaleMode};

    #[test]
    fn chase_preserves_the_original_clip_note_context_after_checkpoint() {
        let scale = ScaleDefinition::new(PitchClass::C, ScaleMode::NaturalMinor);
        let on = EngineCommand::MidiFxNoteOn {
            node: 1,
            note: 60,
            velocity: 100,
            scale,
        };
        let mut notes = vec![(1, on)];
        // Force a checkpoint while the note remains held.
        for frame in 2..=(CHECKPOINT as u64 + 2) {
            notes.push((frame, EngineCommand::SetGain { node: 1, gain: 1.0 }));
        }
        let schedule = ArrangementSchedule::new(notes, Vec::new());
        let mut sequencer = ArrangementSequencer::new(&schedule);
        let mut commands = Vec::new();
        sequencer.chase(CHECKPOINT as u64 + 3, |cmd| commands.push(cmd));
        assert!(commands.contains(&on.into()));
    }
}
