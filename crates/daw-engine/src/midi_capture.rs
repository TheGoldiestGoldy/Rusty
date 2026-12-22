// SPDX-License-Identifier: GPL-3.0-or-later
//! Retrospective MIDI history fed by the MIDI input thread.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::live_midi::{CaptureDeliveryStatus, LiveDeliveryRejections};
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
    /// True for synthetic destination-ownership restoration messages, whose
    /// recorded transitions are instantaneous preserves of the prior value.
    pub restore: bool,
    /// Route transaction identity matching the live event sent to the engine;
    /// callback-reported admission rejections remove it from capture results.
    pub delivery_id: u64,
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

/// One destination carried by a capture transaction. `delivered` is true only
/// when the live event was actually sent to this node; false marks an
/// armed/selected capture-copy mirror that shares the event stream without
/// owning another port's release obligations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureTarget {
    pub node: u32,
    pub effective: Option<u8>,
    pub delivered: bool,
}

/// Authoritative destination pairs carried by one capture transaction.
pub type CaptureTargets = Arc<[CaptureTarget]>;

type CaptureEntry = (CapturedMidi, CaptureTargets, Option<CaptureDeliveryStatus>);

/// One copy of each event even when several tracks are armed. All reads and
/// writes happen off the audio callback, independently of its live MIDI queue.
#[derive(Default)]
pub struct MidiCaptureHistory {
    events: VecDeque<CaptureEntry>,
}

impl MidiCaptureHistory {
    pub fn push(&mut self, event: CapturedMidi, targets: Arc<[u32]>) {
        let effective = event.effective_channel;
        let routed: CaptureTargets = targets
            .iter()
            .map(|&node| CaptureTarget {
                node,
                effective,
                delivered: true,
            })
            .collect::<Vec<_>>()
            .into();
        self.push_routed(event, routed);
    }

    /// Store an event with the rejection authority active when it was
    /// delivered. The authority is retained with the entry so replacing the
    /// engine cannot make an old rejected transaction appear accepted.
    pub fn push_routed_with_rejections(
        &mut self,
        event: CapturedMidi,
        targets: CaptureTargets,
        rejections: Option<Arc<LiveDeliveryRejections>>,
    ) {
        let oldest = event.time_ns.saturating_sub(WINDOW_NS);
        while self
            .events
            .front()
            .is_some_and(|(event, _, _)| event.time_ns < oldest)
        {
            self.events.pop_front();
        }
        if targets.is_empty() && (!event.is_release() || self.events.is_empty()) {
            return;
        }
        if self.events.len() == MAX_EVENTS {
            self.events.pop_front();
        }
        let status = rejections
            .filter(|_| event.delivery_id != 0)
            .map(|registry| registry.track_capture(event.delivery_id));
        self.events.push_back((event, targets, status));
    }

    /// Store an event together with the authoritative `(destination node,
    /// effective channel)` pairs that received it.
    pub fn push_routed(&mut self, event: CapturedMidi, targets: CaptureTargets) {
        self.push_routed_with_rejections(event, targets, None);
    }

    pub fn for_node(&self, node: u32, now_ns: u64) -> Vec<CapturedMidi> {
        let oldest = now_ns.saturating_sub(WINDOW_NS);
        #[derive(Clone)]
        struct OutstandingNote {
            port: Arc<str>,
            channel: u8,
            note: u8,
            effective: Option<u8>,
        }
        #[derive(Clone)]
        struct OutstandingSustain {
            port: Arc<str>,
            channel: u8,
            effective: Option<u8>,
        }
        let mut notes: Vec<OutstandingNote> = Vec::new();
        let mut sustains: Vec<OutstandingSustain> = Vec::new();
        let mut out = Vec::new();
        for (event, targets, rejections) in &self.events {
            if !(oldest..=now_ns).contains(&event.time_ns) {
                continue;
            }
            let target = targets.iter().find(|target| target.node == node).copied();
            let targeted = target.is_some_and(|target| target.delivered);
            let recovered;
            let event = if rejections
                .as_ref()
                .is_some_and(CaptureDeliveryStatus::is_rejected)
            {
                if !event.is_release() || event.restore {
                    continue;
                }
                if targeted {
                    // The callback silenced this node. Preserve that boundary
                    // at the original position, including all held channels.
                    recovered = CapturedMidi {
                        message: LiveMidiMessage::Panic,
                        delivery_id: 0,
                        ..event.clone()
                    };
                    &recovered
                } else {
                    // A capture-only copy still owes its original release,
                    // but must not silence an unrelated destination.
                    event
                }
            } else {
                event
            };
            let copy_target = target.is_some();
            let targeted_effective = target.and_then(|target| target.effective);
            let port = &event.port;
            let channel = event.channel;
            let effective = targeted_effective.or(event.effective_channel);
            let same_port_channel = |stored: &Arc<str>, stored_channel: u8| {
                stored.as_ref() == port.as_ref() && stored_channel == channel
            };
            let selected_effective = match event.message {
                LiveMidiMessage::NoteOn(note, _) => {
                    if !copy_target {
                        continue;
                    }
                    notes.retain(|item| {
                        !(item.port.as_ref() == port.as_ref()
                            && item.channel == channel
                            && item.note == note)
                    });
                    notes.push(OutstandingNote {
                        port: Arc::clone(port),
                        channel,
                        note,
                        effective,
                    });
                    effective
                }
                LiveMidiMessage::NoteOff(note) => {
                    let stored = notes
                        .iter()
                        .position(|item| {
                            item.port.as_ref() == port.as_ref()
                                && item.channel == channel
                                && item.note == note
                        })
                        .map(|index| notes.remove(index).effective);
                    if let Some(stored) = stored {
                        stored
                    } else if targeted {
                        effective
                    } else {
                        continue;
                    }
                }
                LiveMidiMessage::Sustain(value) if value >= 64 => {
                    if !copy_target {
                        continue;
                    }
                    sustains.retain(|item| {
                        !(item.port.as_ref() == port.as_ref() && item.channel == channel)
                    });
                    sustains.push(OutstandingSustain {
                        port: Arc::clone(port),
                        channel,
                        effective,
                    });
                    effective
                }
                LiveMidiMessage::Sustain(_) => {
                    let stored = sustains
                        .iter()
                        .position(|item| {
                            item.port.as_ref() == port.as_ref() && item.channel == channel
                        })
                        .map(|index| sustains.remove(index).effective);
                    if targeted {
                        sustains.retain(|item| {
                            !(item.port.as_ref() == port.as_ref() && item.channel == channel)
                        });
                        stored.unwrap_or(effective)
                    } else if let Some(stored) = stored {
                        stored
                    } else {
                        continue;
                    }
                }
                LiveMidiMessage::ControlChange(121, _) => {
                    let had_obligation = notes
                        .iter()
                        .any(|item| same_port_channel(&item.port, item.channel))
                        || sustains
                            .iter()
                            .any(|item| same_port_channel(&item.port, item.channel));
                    if !targeted && !had_obligation {
                        continue;
                    }
                    let obligation_effective = notes
                        .iter()
                        .find(|item| same_port_channel(&item.port, item.channel))
                        .map(|item| item.effective)
                        .or_else(|| {
                            sustains
                                .iter()
                                .find(|item| same_port_channel(&item.port, item.channel))
                                .map(|item| item.effective)
                        });
                    // Reset All Controllers releases sustain state but not
                    // physically held keys; keep outstanding note obligations.
                    sustains.retain(|item| !same_port_channel(&item.port, item.channel));
                    obligation_effective.unwrap_or(effective)
                }
                LiveMidiMessage::ChannelPanic => {
                    let had_obligation = notes
                        .iter()
                        .any(|item| same_port_channel(&item.port, item.channel))
                        || sustains
                            .iter()
                            .any(|item| same_port_channel(&item.port, item.channel));
                    if !targeted && !had_obligation {
                        continue;
                    }
                    let obligation_effective = notes
                        .iter()
                        .find(|item| same_port_channel(&item.port, item.channel))
                        .map(|item| item.effective)
                        .or_else(|| {
                            sustains
                                .iter()
                                .find(|item| same_port_channel(&item.port, item.channel))
                                .map(|item| item.effective)
                        });
                    let selected = obligation_effective.unwrap_or(effective);
                    notes.retain(|item| !same_port_channel(&item.port, item.channel));
                    sustains.retain(|item| !same_port_channel(&item.port, item.channel));
                    selected
                }
                LiveMidiMessage::Panic => {
                    let had_obligation = !notes.is_empty() || !sustains.is_empty();
                    if !targeted && !had_obligation {
                        continue;
                    }
                    let obligation_effective = notes
                        .first()
                        .map(|item| item.effective)
                        .or_else(|| sustains.first().map(|item| item.effective));
                    let selected = obligation_effective.unwrap_or(effective);
                    notes.clear();
                    sustains.clear();
                    selected
                }
                _ => {
                    if !copy_target {
                        continue;
                    }
                    effective
                }
            };
            let mut selected = event.clone();
            selected.effective_channel = selected_effective;
            out.push(selected);
        }
        out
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
            restore: false,
            delivery_id: 0,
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
            restore: false,
            delivery_id: 0,
        }
    }

    fn targets(items: &[(u32, Option<u8>)]) -> CaptureTargets {
        Arc::from(
            items
                .iter()
                .map(|&(node, effective)| CaptureTarget {
                    node,
                    effective,
                    delivered: true,
                })
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn rejected_release_retains_node_silence_at_the_original_time() {
        for (start, end) in [
            (
                LiveMidiMessage::NoteOn(60, 100),
                LiveMidiMessage::NoteOff(60),
            ),
            (LiveMidiMessage::Sustain(127), LiveMidiMessage::Sustain(0)),
        ] {
            let (mut tx, rx) = rtrb::RingBuffer::<u64>::new(4);
            let authority = Arc::new(LiveDeliveryRejections::new(rx));
            let mut history = MidiCaptureHistory::default();
            let destination = targets(&[(1, Some(1))]);
            history.push_routed(captured(10, start, 1), Arc::clone(&destination));
            let mut release = captured(20, end, 2);
            release.delivery_id = 5;
            history.push_routed_with_rejections(release, destination, Some(authority));
            tx.push(5).unwrap();
            let events = history.for_node(1, 100);
            assert_eq!(events.len(), 2);
            assert_eq!(events[1].message, LiveMidiMessage::Panic);
            assert_eq!(events[1].time_ns, 20);
            assert_eq!(events[1].delivery_id, 0);
            assert!(history.for_node(2, 100).is_empty());
        }
    }

    #[test]
    fn rejection_authority_stays_with_its_historical_entry() {
        let (mut first_tx, first_rx) = rtrb::RingBuffer::<u64>::new(4);
        let first = Arc::new(LiveDeliveryRejections::new(first_rx));
        first_tx.push(5).unwrap();
        let (mut second_tx, second_rx) = rtrb::RingBuffer::<u64>::new(4);
        let second = Arc::new(LiveDeliveryRejections::new(second_rx));
        second_tx.push(99).unwrap();
        let mut history = MidiCaptureHistory::default();
        let destination = targets(&[(1, Some(1))]);
        let mut rejected = captured(10, LiveMidiMessage::NoteOn(60, 100), 1);
        rejected.delivery_id = 5;
        history.push_routed_with_rejections(rejected, Arc::clone(&destination), Some(first));
        let mut accepted = captured(20, LiveMidiMessage::NoteOn(61, 100), 2);
        accepted.delivery_id = 6;
        history.push_routed_with_rejections(accepted, destination, Some(second));
        let events = history.for_node(1, 100);
        assert_eq!(
            events
                .iter()
                .map(|event| event.sequence)
                .collect::<Vec<_>>(),
            vec![2],
            "a replaced engine registry must not revive an old rejected event: {events:?}"
        );
    }

    #[test]
    fn rejection_authority_survives_history_churn_until_entry_expires() {
        use crate::live_midi::LIVE_REJECTION_CAPACITY;

        let (mut tx, rx) = rtrb::RingBuffer::<u64>::new(64);
        let authority = Arc::new(LiveDeliveryRejections::new(rx));
        let mut history = MidiCaptureHistory::default();
        let destination = targets(&[(1, Some(1))]);
        for id in 1..=2 {
            let mut event = captured(id, LiveMidiMessage::NoteOn(59 + id as u8, 100), id);
            event.delivery_id = id;
            history.push_routed_with_rejections(
                event,
                Arc::clone(&destination),
                Some(Arc::clone(&authority)),
            );
        }
        tx.push(1).unwrap();
        assert_eq!(history.for_node(1, 2)[0].delivery_id, 2);

        // Other routes can reject deliveries without appending to this
        // history. Drain in batches so producer overflow isn't the cause.
        for id in 3..(LIVE_REJECTION_CAPACITY as u64 + 67) {
            tx.push(id).unwrap();
            if id % 64 == 0 {
                authority.take_newly_rejected();
            }
        }
        authority.take_newly_rejected();
        assert!(!authority.overflowed());
        assert!(
            !authority.is_rejected(1),
            "the recent-ID cache must have turned over"
        );
        let retained = history.for_node(1, WINDOW_NS + 1);
        assert_eq!(
            retained
                .iter()
                .map(|event| event.delivery_id)
                .collect::<Vec<_>>(),
            vec![2]
        );
        assert!(history.for_node(1, WINDOW_NS + 3).is_empty());
        history.push_routed(
            captured(WINDOW_NS + 3, LiveMidiMessage::NoteOn(62, 100), 3),
            destination,
        );
        assert_eq!(history.events.len(), 1);
    }

    #[test]
    fn releases_and_effective_channels_are_filtered_per_destination_transaction() {
        let mut history = MidiCaptureHistory::default();
        let a_on = targets(&[(1, Some(1)), (2, Some(2))]);
        history.push_routed(captured(10, LiveMidiMessage::NoteOn(60, 100), 1), a_on);
        // Port Q's pedal-up belongs only to destination 2. It must not lift
        // destination 1's sustain during capture reconstruction.
        let q_release = targets(&[(2, Some(2))]);
        let mut q_pedal = captured(20, LiveMidiMessage::Sustain(0), 2);
        q_pedal.port = Arc::from("Q");
        history.push_routed(q_pedal, q_release);
        let a_cc121 = targets(&[(1, Some(3))]);
        let mut a_only = captured(30, LiveMidiMessage::ControlChange(121, 0), 3);
        a_only.port = Arc::from("AOnly");
        history.push_routed(a_only, a_cc121);
        let b_cc11 = targets(&[(2, Some(2))]);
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

    #[test]
    fn cc121_keeps_outstanding_note_release_but_channel_panic_clears() {
        for channel_panic in [false, true] {
            let mut history = MidiCaptureHistory::default();
            let note_targets = targets(&[(1, Some(2))]);
            let mut on = captured(10, LiveMidiMessage::NoteOn(60, 100), 1);
            on.effective_channel = Some(2);
            history.push_routed(on, note_targets);
            let ctrl_targets = targets(&[(1, Some(2))]);
            let message = if channel_panic {
                LiveMidiMessage::ChannelPanic
            } else {
                LiveMidiMessage::ControlChange(121, 0)
            };
            let mut ctrl = captured(20, message, 2);
            ctrl.effective_channel = Some(2);
            history.push_routed(ctrl, ctrl_targets);
            let release_targets = targets(&[(9, None)]);
            let mut off = captured(30, LiveMidiMessage::NoteOff(60), 3);
            off.effective_channel = None;
            history.push_routed(off, release_targets);
            let events = history.for_node(1, 100);
            let release = events.iter().find(|event| event.sequence == 3);
            if channel_panic {
                assert!(
                    release.is_none(),
                    "channel panic releases the outstanding note: {events:?}"
                );
            } else {
                let release = release.expect("CC121 must retain outstanding note ownership");
                assert_eq!(release.effective_channel, Some(2));
            }
        }
    }

    #[test]
    fn ownership_expires_on_release_and_preserves_outstanding_effective_channel() {
        let mut history = MidiCaptureHistory::default();
        let p_note = targets(&[(1, Some(2))]);
        let mut on = captured(10, LiveMidiMessage::NoteOn(60, 100), 1);
        on.effective_channel = Some(2);
        history.push_routed(on, Arc::clone(&p_note));
        let mut off = captured(20, LiveMidiMessage::NoteOff(60), 2);
        off.effective_channel = None;
        let p_off = targets(&[(1, None)]);
        history.push_routed(off, p_off);
        // A later pedal-up from P to another destination must not inherit
        // A's historical port presence.
        let q_sustain = targets(&[(1, Some(3))]);
        let mut sustain_on = captured(30, LiveMidiMessage::Sustain(127), 3);
        sustain_on.port = Arc::from("Q");
        sustain_on.effective_channel = Some(3);
        history.push_routed(sustain_on, q_sustain);
        let b_pedal = targets(&[(2, Some(3))]);
        let mut old_p_pedal = captured(40, LiveMidiMessage::Sustain(0), 4);
        old_p_pedal.port = Arc::from("P");
        history.push_routed(old_p_pedal, Arc::clone(&b_pedal));
        let mut q_pedal = captured(50, LiveMidiMessage::Sustain(0), 5);
        q_pedal.port = Arc::from("Q");
        q_pedal.effective_channel = None;
        history.push_routed(q_pedal, b_pedal);
        let a = history.for_node(1, 100);
        assert_eq!(
            a.iter()
                .map(|event| (event.sequence, event.message, event.effective_channel))
                .collect::<Vec<_>>(),
            vec![
                (1, LiveMidiMessage::NoteOn(60, 100), Some(2)),
                (2, LiveMidiMessage::NoteOff(60), Some(2)),
                (3, LiveMidiMessage::Sustain(127), Some(3)),
                // Q's release is admitted matching its outstanding sustain
                // and takes the outstanding effective channel, not a stale
                // default or P's expired ownership.
                (5, LiveMidiMessage::Sustain(0), Some(3)),
            ]
        );
    }
}
