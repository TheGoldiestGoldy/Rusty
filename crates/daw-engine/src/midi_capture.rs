// SPDX-License-Identifier: GPL-3.0-or-later
//! Retrospective MIDI history fed by the MIDI input thread.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::live_plugin::LiveMidiMessage;

const WINDOW_NS: u64 = 60_000_000_000;
// Also bound memory when a high-rate USB source floods controller messages.
const MAX_EVENTS: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapturePosition {
    Stopped,
    Playing {
        frame: u64,
        sample_rate: u32,
        seek_revision: u64,
        clock_origin: i128,
    },
}

#[derive(Clone, Debug)]
pub struct CapturedMidi {
    pub time_ns: u64,
    pub channel: u8,
    pub message: LiveMidiMessage,
    pub position: CapturePosition,
    /// Input port that produced this event; per-port expression must not
    /// bleed across interleaved controllers.
    pub port: Arc<str>,
    /// Live effective member channel assigned when the event was delivered,
    /// so retrospective reconstruction keeps independent port ownership.
    pub effective_channel: Option<u8>,
    /// Authoritative route-lock transaction sequence across input ports.
    pub sequence: u64,
}

impl CapturedMidi {
    pub fn is_release(&self) -> bool {
        matches!(
            self.message,
            LiveMidiMessage::NoteOff(_)
                | LiveMidiMessage::ChannelPanic
                | LiveMidiMessage::Panic
                | LiveMidiMessage::ControlChange(121, _)
                | LiveMidiMessage::Sustain(0..=63)
        )
    }
}

/// Authoritative destination pairs carried by one capture transaction.
pub type CaptureTargets = Arc<[(u32, Option<u8>)]>;

/// One copy of each event even when several tracks are armed. All reads and
/// writes happen off the audio callback, independently of its live MIDI queue.
#[derive(Default)]
pub struct MidiCaptureHistory {
    events: VecDeque<(CapturedMidi, CaptureTargets)>,
}

impl MidiCaptureHistory {
    pub fn push(&mut self, event: CapturedMidi, targets: Arc<[u32]>) {
        let effective = event.effective_channel;
        let routed: Arc<[(u32, Option<u8>)]> = targets
            .iter()
            .map(|&node| (node, effective))
            .collect::<Vec<_>>()
            .into();
        self.push_routed(event, routed);
    }

    /// Store an event together with the authoritative `(destination node,
    /// effective channel)` pairs that received it.
    pub fn push_routed(&mut self, event: CapturedMidi, targets: CaptureTargets) {
        let oldest = event.time_ns.saturating_sub(WINDOW_NS);
        while self
            .events
            .front()
            .is_some_and(|(event, _)| event.time_ns < oldest)
        {
            self.events.pop_front();
        }
        if targets.is_empty() && (!event.is_release() || self.events.is_empty()) {
            return;
        }
        if self.events.len() == MAX_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back((event, targets));
    }

    pub fn for_node(&self, node: u32, now_ns: u64) -> Vec<CapturedMidi> {
        let oldest = now_ns.saturating_sub(WINDOW_NS);
        let mut owned: Vec<(Arc<str>, u8)> = Vec::new();
        self.events
            .iter()
            .filter_map(|(event, targets)| {
                if !(oldest..=now_ns).contains(&event.time_ns) {
                    return None;
                }
                let target = targets.iter().find(|(target, _)| *target == node).copied();
                let ownership = (Arc::clone(&event.port), event.channel);
                if target.is_none() {
                    // A release may have been routed after selection changed;
                    // close only destinations whose port/channel this node
                    // already owns. Independent ports cannot pollute it.
                    if !event.is_release() || !owned.contains(&ownership) {
                        return None;
                    }
                    return Some(event.clone());
                }
                if !owned.contains(&ownership) {
                    owned.push(ownership);
                }
                let mut selected = event.clone();
                selected.effective_channel = target.unwrap().1;
                Some(selected)
            })
            .collect()
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note_at(time_ns: u64) -> CapturedMidi {
        CapturedMidi {
            time_ns,
            channel: 0,
            message: LiveMidiMessage::NoteOn(60, 100),
            position: CapturePosition::Stopped,
            port: Arc::from("Test"),
            effective_channel: None,
            sequence: 0,
        }
    }

    #[test]
    fn history_expires_after_sixty_seconds_and_preserves_destinations() {
        let mut history = MidiCaptureHistory::default();
        history.push(note_at(0), Arc::from([1]));
        history.push(note_at(1), Arc::from([1, 2]));
        history.push(note_at(WINDOW_NS), Arc::from([2]));
        assert_eq!(history.for_node(1, WINDOW_NS).len(), 2);
        assert_eq!(history.for_node(1, WINDOW_NS + 1).len(), 1);
        assert_eq!(history.for_node(2, WINDOW_NS + 1).len(), 2);
        assert!(history.for_node(9, WINDOW_NS + 1).is_empty());
        history.push(note_at(WINDOW_NS + 2), Arc::from([2]));
        assert_eq!(history.events.len(), 2);
        history.clear();
        assert!(history.for_node(2, WINDOW_NS + 2).is_empty());
    }

    #[test]
    fn event_limit_replaces_oldest_instead_of_growing_under_a_burst() {
        let mut history = MidiCaptureHistory::default();
        let targets: Arc<[u32]> = Arc::from([1]);
        for time_ns in 0..=MAX_EVENTS as u64 {
            history.push(note_at(time_ns), Arc::clone(&targets));
        }
        assert_eq!(history.events.len(), MAX_EVENTS);
        assert_eq!(history.events.front().unwrap().0.time_ns, 1);
    }
}

#[cfg(test)]
mod routed_capture_tests {
    use super::*;

    fn captured(time_ns: u64, message: LiveMidiMessage, sequence: u64) -> CapturedMidi {
        CapturedMidi {
            time_ns,
            channel: 1,
            message,
            position: CapturePosition::Stopped,
            port: Arc::from("P"),
            effective_channel: None,
            sequence,
        }
    }

    #[test]
    fn releases_and_effective_channels_are_filtered_per_destination_transaction() {
        let mut history = MidiCaptureHistory::default();
        let a_on: Arc<[(u32, Option<u8>)]> = Arc::from(vec![(1, Some(1)), (2, Some(2))]);
        history.push_routed(captured(10, LiveMidiMessage::NoteOn(60, 100), 1), a_on);
        // Port Q's pedal-up belongs only to destination 2. It must not lift
        // destination 1's sustain during capture reconstruction.
        let q_release: Arc<[(u32, Option<u8>)]> = Arc::from(vec![(2, Some(2))]);
        let mut q_pedal = captured(20, LiveMidiMessage::Sustain(0), 2);
        q_pedal.port = Arc::from("Q");
        history.push_routed(q_pedal, q_release);
        let a_cc121: Arc<[(u32, Option<u8>)]> = Arc::from(vec![(1, Some(3))]);
        let mut a_only = captured(30, LiveMidiMessage::ControlChange(121, 0), 3);
        a_only.port = Arc::from("AOnly");
        history.push_routed(a_only, a_cc121);
        let b_cc11: Arc<[(u32, Option<u8>)]> = Arc::from(vec![(2, Some(2))]);
        let mut q_cc11 = captured(40, LiveMidiMessage::ControlChange(11, 127), 4);
        q_cc11.port = Arc::from("Q");
        history.push_routed(q_cc11, b_cc11);
        let a = history.for_node(1, 100);
        assert_eq!(
            a.iter()
                .map(|event| (event.sequence, event.message, event.effective_channel))
                .collect::<Vec<_>>(),
            vec![
                (1, LiveMidiMessage::NoteOn(60, 100), Some(1)),
                (3, LiveMidiMessage::ControlChange(121, 0), Some(3)),
            ]
        );
        let b = history.for_node(2, 100);
        assert_eq!(
            b.iter()
                .map(|event| (event.sequence, event.message, event.effective_channel))
                .collect::<Vec<_>>(),
            vec![
                (1, LiveMidiMessage::NoteOn(60, 100), Some(2)),
                (2, LiveMidiMessage::Sustain(0), Some(2)),
                (4, LiveMidiMessage::ControlChange(11, 127), Some(2)),
            ]
        );
    }
}
