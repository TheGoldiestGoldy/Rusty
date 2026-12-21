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

/// One copy of each event even when several tracks are armed. All reads and
/// writes happen off the audio callback, independently of its live MIDI queue.
#[derive(Default)]
pub struct MidiCaptureHistory {
    events: VecDeque<(CapturedMidi, Arc<[u32]>)>,
}

impl MidiCaptureHistory {
    pub fn push(&mut self, event: CapturedMidi, targets: Arc<[u32]>) {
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
        self.events
            .iter()
            .filter(|(event, targets)| {
                (oldest..=now_ns).contains(&event.time_ns)
                    // A release can close a note after selection or arming changes.
                    && (event.is_release() || targets.contains(&node))
            })
            .map(|(event, _)| event.clone())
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
