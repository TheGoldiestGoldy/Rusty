// SPDX-License-Identifier: GPL-3.0-or-later
// ALSA-backed live MIDI input. The input thread stamps each message on the
// engine's live clock, routes it to the selected MIDI track and pushes it
// straight into the engine (`LiveMidiRouter`), so it plays one audio buffer
// after it arrived, never waiting for a UI frame. The UI mirrors the held
// notes from the routed copies and records takes at the stamped frame.
use daw_engine::midi_capture::{CapturePosition, CapturedMidi, MidiCaptureHistory};
use daw_engine::{LiveMidiSender, TimedLiveMidi, live_clock_ns};
use midir::{Ignore, MidiInput, MidiInputConnection};
use std::sync::mpsc::{Receiver, TryRecvError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MidiInputEvent {
    NoteOn { channel: u8, note: u8, velocity: u8 },
    NoteOff { channel: u8, note: u8 },
    AllNotesOff { channel: u8 },
    Sustain { channel: u8, value: u8 },
    PitchBend { channel: u8, value: u16 },
    ControlChange { channel: u8, controller: u8, value: u8 },
    ProgramChange { channel: u8, program: u8 },
    ChannelPressure { channel: u8, value: u8 },
}

/// No MIDI track selected.
const NO_MIDI_NODE: u32 = u32::MAX;

/// What the input thread did with one message: the UI's copy, for held
/// notes and recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RoutedMidi {
    event: MidiInputEvent,
    /// Arrival time on the engine's live clock (`live_clock_ns`).
    time_ns: u64,
    /// The node it went to; for NoteOff, the node that held the note.
    node: Option<u32>,
    /// False when no engine runs or its live MIDI queue was full.
    delivered: bool,
}

#[derive(Default)]
struct MidiCaptureInput {
    targets: Arc<[u32]>,
    seek_revision: u64,
    loop_range: Option<(u64, u64)>,
    history: MidiCaptureHistory,
}

impl MidiInputEvent {
    fn capture_message(self) -> Option<(u8, LiveMidiMessage)> {
        let message = match self {
            Self::NoteOn { channel, note, velocity } => (channel, LiveMidiMessage::NoteOn(note, velocity)),
            Self::NoteOff { channel, note } => (channel, LiveMidiMessage::NoteOff(note)),
            Self::AllNotesOff { channel } => (channel, LiveMidiMessage::ChannelPanic),
            Self::Sustain { channel, value } => (channel, LiveMidiMessage::Sustain(value)),
            Self::PitchBend { channel, value } => (channel, LiveMidiMessage::PitchBend(value)),
            Self::ControlChange { channel, controller, value } => (channel, LiveMidiMessage::ControlChange(controller, value)),
            Self::ChannelPressure { channel, value } => (channel, LiveMidiMessage::ChannelPressure(value)),
            Self::ProgramChange { .. } => return None,
        };
        Some(message)
    }
}

impl MidiCaptureInput {
    fn position(&self, time_ns: u64, sender: Option<&LiveMidiSender>) -> CapturePosition {
        sender.and_then(LiveMidiSender::clock_snapshot)
            .filter(|clock| clock.playing)
            .map_or(CapturePosition::Stopped, |clock| {
                let projected = clock.project_frame_at(time_ns);
                let frame = Studio::fold_timeline(projected, clock.project_frame, self.loop_range);
                // The engine frame is monotonic. Its offset from project time
                // changes on a wrap even if no key was struck near the seam.
                let clock_origin = i128::from(clock.project_frame) - i128::from(clock.clock.ref_frame)
                    - i128::from(projected - frame);
                CapturePosition::Playing {
                    frame,
                    sample_rate: clock.clock.sample_rate,
                    seek_revision: self.seek_revision,
                    clock_origin,
                }
            })
    }

    fn feed(&mut self, event: MidiInputEvent, time_ns: u64, sender: Option<&LiveMidiSender>) {
        let Some((channel, message)) = event.capture_message() else { return };
        let position = self.position(time_ns, sender);
        self.history.push(CapturedMidi { time_ns, channel, message, position }, Arc::clone(&self.targets));
    }
}

/// State the UI shares with the MIDI input thread.
#[derive(Clone)]
struct LiveMidiShared {
    /// The selected MIDI track's node, or `NO_MIDI_NODE`.
    target: Arc<AtomicU32>,
    /// The running engine's sender; swapped when the stream changes.
    sender: Arc<std::sync::Mutex<Option<LiveMidiSender>>>,
    /// Set after the UI released every note: the router forgets its own.
    reset: Arc<AtomicBool>,
    capture: Arc<Mutex<MidiCaptureInput>>,
}

impl Default for LiveMidiShared {
    fn default() -> Self {
        Self {
            target: Arc::new(AtomicU32::new(NO_MIDI_NODE)),
            sender: Arc::default(),
            reset: Arc::default(),
            capture: Arc::default(),
        }
    }
}

/// Routes hardware MIDI on the input thread, the way the UI used to: notes
/// to the selected track, each NoteOff to the node that holds the note,
/// sustain-off to the node that got sustain-on.
struct LiveMidiRouter {
    shared: LiveMidiShared,
    /// Node holding each (channel, note), or `NO_MIDI_NODE`.
    held: Vec<u32>,
    sustain: [u32; 16],
}

impl LiveMidiRouter {
    fn new(shared: LiveMidiShared) -> Self {
        Self { shared, held: vec![NO_MIDI_NODE; 16 * 128], sustain: [NO_MIDI_NODE; 16] }
    }

    fn route(&mut self, event: MidiInputEvent, time_ns: u64) -> RoutedMidi {
        if self.shared.reset.swap(false, Ordering::AcqRel) {
            self.held.fill(NO_MIDI_NODE);
            self.sustain.fill(NO_MIDI_NODE);
        }
        let sender = self.shared.sender.lock().ok().and_then(|slot| slot.clone());
        let target = Some(self.shared.target.load(Ordering::Acquire))
            .filter(|node| *node != NO_MIDI_NODE);
        let routed = self.send(event, time_ns, sender.as_ref(), target);
        if let Ok(mut capture) = self.shared.capture.lock() {
            capture.feed(event, time_ns, sender.as_ref());
        }
        routed
    }

    fn send(
        &mut self, event: MidiInputEvent, time_ns: u64, sender: Option<&LiveMidiSender>,
        target: Option<u32>,
    ) -> RoutedMidi {
        let send = |node: u32, channel: u8, message: LiveMidiMessage| sender
            .is_some_and(|sender| sender.send(TimedLiveMidi { time_ns, node, channel, message }));
        let routed = |node: Option<u32>, delivered: bool| RoutedMidi { event, time_ns, node, delivered };
        let slot = |channel: u8, note: u8| usize::from(channel & 15) * 128 + usize::from(note & 127);
        match event {
            MidiInputEvent::NoteOn { channel, note, velocity } => {
                let Some(node) = target else { return routed(None, false) };
                let old = std::mem::replace(&mut self.held[slot(channel, note)], NO_MIDI_NODE);
                if old != NO_MIDI_NODE {
                    send(old, channel, LiveMidiMessage::NoteOff(note));
                }
                let delivered = send(node, channel, LiveMidiMessage::NoteOn(note, velocity));
                if delivered {
                    self.held[slot(channel, note)] = node;
                }
                routed(Some(node), delivered)
            }
            MidiInputEvent::NoteOff { channel, note } => {
                let old = std::mem::replace(&mut self.held[slot(channel, note)], NO_MIDI_NODE);
                if old == NO_MIDI_NODE {
                    return routed(None, false);
                }
                routed(Some(old), send(old, channel, LiveMidiMessage::NoteOff(note)))
            }
            MidiInputEvent::AllNotesOff { channel } => {
                let mut nodes = Vec::new();
                let sustain = std::mem::replace(&mut self.sustain[usize::from(channel & 15)], NO_MIDI_NODE);
                if sustain != NO_MIDI_NODE {
                    nodes.push(sustain);
                }
                for note in 0..128 {
                    let old = std::mem::replace(&mut self.held[slot(channel, note)], NO_MIDI_NODE);
                    if old != NO_MIDI_NODE {
                        send(old, channel, LiveMidiMessage::NoteOff(note));
                        if !nodes.contains(&old) {
                            nodes.push(old);
                        }
                    }
                }
                let mut delivered = true;
                for node in nodes {
                    delivered &= send(node, channel, LiveMidiMessage::ChannelPanic);
                }
                routed(None, delivered)
            }
            MidiInputEvent::Sustain { channel, value } => {
                let index = usize::from(channel & 15);
                let node = Some(self.sustain[index]).filter(|node| *node != NO_MIDI_NODE).or(target);
                let Some(node) = node else { return routed(None, false) };
                let delivered = send(node, channel, LiveMidiMessage::Sustain(value));
                self.sustain[index] = if delivered && value >= 64 { node } else { NO_MIDI_NODE };
                routed(Some(node), delivered)
            }
            MidiInputEvent::PitchBend { channel, value } => target.map_or(routed(None, false),
                |node| routed(Some(node), send(node, channel, LiveMidiMessage::PitchBend(value)))),
            MidiInputEvent::ChannelPressure { channel, value } => target.map_or(routed(None, false),
                |node| routed(Some(node), send(node, channel, LiveMidiMessage::ChannelPressure(value)))),
            MidiInputEvent::ControlChange { channel, controller, value } => target.map_or(
                routed(None, false), |node| routed(Some(node),
                    send(node, channel, LiveMidiMessage::ControlChange(controller, value)))),
            // Not timing-critical: the UI sends it as an engine command.
            MidiInputEvent::ProgramChange { .. } => routed(target, false),
        }
    }
}

fn decode_midi_message(bytes: &[u8]) -> Option<MidiInputEvent> {
    if bytes.len() < 2 {
        return None;
    }
    let status = bytes[0];
    let channel = status & 0x0f;
    let note = bytes[1];
    match status & 0xf0 {
        0x80 if bytes.len() >= 3 && note <= 127 =>
            Some(MidiInputEvent::NoteOff { channel, note }),
        0x90 if bytes.len() >= 3 && note <= 127 && bytes[2] <= 127 => {
            if bytes[2] == 0 {
                Some(MidiInputEvent::NoteOff { channel, note })
            } else {
                Some(MidiInputEvent::NoteOn { channel, note, velocity: bytes[2] })
            }
        }
        0xb0 if bytes.len() >= 3 && (note == 120 || note == 123) =>
            Some(MidiInputEvent::AllNotesOff { channel }),
        0xb0 if bytes.len() >= 3 && note == 64 && bytes[2] < 128 =>
            Some(MidiInputEvent::Sustain { channel, value: bytes[2] }),
        0xb0 if bytes.len() >= 3 && note < 128 && bytes[2] < 128 =>
            Some(MidiInputEvent::ControlChange { channel, controller: note, value: bytes[2] }),
        0xc0 if note < 128 => Some(MidiInputEvent::ProgramChange { channel, program: note }),
        0xd0 if note < 128 => Some(MidiInputEvent::ChannelPressure { channel, value: note }),
        0xe0 if bytes.len() >= 3 && note < 128 && bytes[2] < 128 =>
            Some(MidiInputEvent::PitchBend {
                channel,
                value: u16::from(note) | u16::from(bytes[2]) << 7,
            }),
        _ => None,
    }
}

impl Studio {
    fn midi_ports() -> Vec<String> {
        MidiInput::new("Rusty MIDI port listing").ok().map_or_else(Vec::new, |input| {
            input.ports().iter().filter_map(|port| input.port_name(port).ok()).collect()
        })
    }

    /// Point the MIDI input thread at the running engine and the selected
    /// MIDI track. Cheap; runs every UI frame and whenever the stream changes.
    fn sync_live_midi(&mut self) {
        let sender = self.driver.as_ref().map(AudioDriver::live_midi_sender);
        if let Ok(mut slot) = self.midi_live.sender.lock() {
            let same = match (slot.as_ref(), sender.as_ref()) {
                (Some(current), Some(next)) => current.same_engine(next),
                (None, None) => true,
                _ => false,
            };
            if !same {
                *slot = sender;
            }
        }
        let target = self.midi_selected_node();
        self.midi_live.target.store(target.unwrap_or(NO_MIDI_NODE), Ordering::Release);
        let loop_range = self.playback_loop_frames();
        if let Ok(mut capture) = self.midi_live.capture.lock() {
            let nodes = self.project.tracks.iter()
                .filter(|track| track.kind == TrackKind::Midi)
                .filter_map(|track| {
                    let node = Self::track_midi_node(track.id).ok()?;
                    (track.armed || Some(node) == target).then_some(node)
                });
            if !nodes.clone().eq(capture.targets.iter().copied()) {
                capture.targets = nodes.collect();
            }
            capture.seek_revision = self.arrangement_seek_revision;
            capture.loop_range = loop_range;
        }
    }

    /// Project frame at which a live MIDI message stamped `time_ns` played:
    /// what a recording stores.
    fn midi_event_frame(&self, time_ns: u64) -> u64 {
        self.driver.as_ref().and_then(|driver| driver.telemetry().live_clock())
            .map_or_else(|| self.midi_transport_frame(), |clock| clock.project_frame_at(time_ns))
    }

    fn midi_reset_routing(&mut self) {
        self.midi_live.reset.store(true, Ordering::Release);
        self.midi_held.clear();
        self.keyboard_held.clear();
        self.keyboard_mouse_note = None;
        self.midi_sustain_node.fill(None);
        self.midi_pending_panics.clear();
    }

    fn midi_send(&mut self, node: u32, channel: u8, message: LiveMidiMessage) -> bool {
        let Some(driver) = self.driver.as_mut() else { return false };
        if self.midi_pending_panics.contains(&node) {
            return false;
        }
        if driver.controller().immediate(EngineCommand::LiveMidi { node, channel, message }).is_err() {
            self.midi_pending_panics.insert(node);
            return false;
        }
        true
    }

    fn midi_retry_panics(&mut self) {
        let Some(driver) = self.driver.as_mut() else {
            self.midi_reset_routing();
            return;
        };
        self.midi_pending_panics.retain(|&node| {
            driver.controller().immediate(EngineCommand::AllNotesOff { node }).is_err()
        });
    }

    fn midi_release_held_notes(&mut self) {
        self.midi_live.reset.store(true, Ordering::Release);
        self.midi_pending_panics.extend(self.midi_held.drain().map(|(_, node)| node));
        self.midi_pending_panics.extend(self.midi_sustain_node.iter_mut().filter_map(Option::take));
        self.midi_retry_panics();
    }

    fn midi_disconnect(&mut self) {
        self.finish_midi_take();
        self.midi_release_held_notes();
        self.midi_connection = None;
        self.midi_receiver = None;
        self.midi_overflow = Arc::default();
        self.midi_name = None;
        if !self.playing {
            self.park_driver();
        }
        self.status = "MIDI input disconnected".into();
    }

    fn midi_connect(&mut self, port_name: &str) {
        self.midi_disconnect();
        self.sync_live_midi();
        let result = (|| -> Result<_, String> {
            let mut input = MidiInput::new("Rusty input")
                .map_err(|e| format!("Initialize MIDI: {e}"))?;
            input.ignore(Ignore::None);
            let port = input.ports().into_iter()
                .find(|port| input.port_name(port).ok().as_deref() == Some(port_name))
                .ok_or_else(|| format!("MIDI port no longer available: {port_name}"))?;
            let (sender, receiver) = mpsc::sync_channel::<RoutedMidi>(1024);
            let overflow = Arc::clone(&self.midi_overflow);
            let mut router = LiveMidiRouter::new(self.midi_live.clone());
            let connection = input.connect(&port, "Rusty live keyboard", move |_at, bytes, _| {
                // Stamp first: this is when the key reached the computer.
                let time_ns = live_clock_ns();
                if let Some(message) = decode_midi_message(bytes)
                    && sender.try_send(router.route(message, time_ns)).is_err() {
                        overflow.store(true, Ordering::Release);
                    }
            }, ()).map_err(|e| format!("Connect MIDI: {e}"))?;
            Ok((connection, receiver))
        })();
        match result {
            Ok((connection, receiver)) => {
                self.midi_connection = Some(connection);
                self.midi_receiver = Some(receiver);
                self.midi_name = Some(port_name.to_owned());
                self.status = format!("MIDI input connected: {port_name}");
                self.error = None;
                if !self.playing {
                    self.start_midi_monitor();
                }
            }
            Err(error) => self.error = Some(error),
        }
    }

    /// When stopped, keep the audio callback running for keyboard notes, but
    /// do NOT play audio clips or advance the transport timeline.
    fn start_midi_monitor(&mut self) {
        if self.midi_connection.is_none() || self.playing {
            return;
        }
        self.park_driver();
        self.start_monitor_driver();
    }

    /// Follow the currently selected MIDI track, not whichever track happened
    /// to be selected when the keyboard was connected. NoteOff remembers its
    /// original node so changing selection cannot leave voices hanging.
    fn midi_selected_node(&self) -> Option<u32> {
        let id = self.midi_take.as_ref().map(|take| take.track_id)
            .or(self.selected_track)?;
        self.project.tracks.iter().any(|track| track.id == id
            && track.kind == TrackKind::Midi).then(|| Self::track_midi_node(id).ok()).flatten()
    }

    fn poll_midi_events(&mut self) {
        self.sync_live_midi();
        self.midi_retry_panics();
        let mut events = Vec::new();
        if let Some(receiver) = self.midi_receiver.as_ref() {
            for _ in 0..256 {
                match receiver.try_recv() {
                    Ok(event) => events.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.error = Some("MIDI port disconnected: reconnect in Devices".into());
                        break;
                    }
                }
            }
        }
        if self.midi_overflow.swap(false, Ordering::AcqRel) {
            if let Some(receiver) = self.midi_receiver.as_ref() {
                // Drop the damaged input batch. The callback keeps filling
                // at most one bounded buffer while this bounded drain runs.
                for _ in 0..1024 {
                    if receiver.try_recv().is_err() {
                        break;
                    }
                }
            }
            self.finish_midi_take();
            self.midi_release_held_notes();
            self.error = Some("MIDI input overflow. Active notes were released.".into());
            return;
        }
        for routed in events {
            self.apply_routed_midi(routed);
        }
    }

    /// Mirror what the input thread did with one message: held notes,
    /// sustain, retries for undelivered messages, and the recording, at the
    /// frame the message played.
    fn apply_routed_midi(&mut self, routed: RoutedMidi) {
        let frame = if let Some(plan) = self.midi_take.as_ref().and_then(|take| take.timing) {
            self.driver.as_ref().and_then(|driver| {
                let telemetry = driver.telemetry();
                let start = telemetry.recording_start.load(Ordering::Acquire).checked_sub(1)?;
                let clock = telemetry.live_clock()?;
                let event = clock.clock.ref_frame.saturating_add_signed(clock.clock.offset_at(routed.time_ns, clock.latency));
                event.checked_sub(start).map(|offset| plan.start.saturating_add(offset))
            })
        } else { Some(self.midi_event_frame(routed.time_ns)) };
        if !routed.delivered && self.driver.is_some()
            && let Some(node) = routed.node
            && !matches!(routed.event, MidiInputEvent::ProgramChange { .. })
        {
            // The engine queue was full: make sure nothing hangs on that node.
            self.midi_pending_panics.insert(node);
        }
        match routed.event {
            MidiInputEvent::NoteOn { channel, note, velocity } => {
                self.midi_held.remove(&(channel, note));
                if let (Some(node), true) = (routed.node, routed.delivered) {
                    self.midi_held.insert((channel, note), node);
                    if let Some(take) = self.midi_take.as_mut() && let Some(frame) = frame {
                        take.note_on(channel, note, velocity, frame);
                    }
                }
            }
            MidiInputEvent::NoteOff { channel, note } => {
                if self.midi_held.remove(&(channel, note)).is_some()
                    && let Some(take) = self.midi_take.as_mut()
                    && let Some(frame) = frame
                {
                    take.note_off(channel, note, frame);
                }
            }
            MidiInputEvent::AllNotesOff { channel } => {
                let keys = self.midi_held.keys().copied()
                    .filter(|(ch, _)| *ch == channel).collect::<Vec<_>>();
                self.midi_sustain_node[usize::from(channel & 15)] = None;
                for key in keys {
                    self.midi_held.remove(&key);
                    if let Some(take) = self.midi_take.as_mut() && let Some(frame) = frame {
                        take.note_off(channel, key.1, frame);
                    }
                }
            }
            MidiInputEvent::Sustain { channel, value } => {
                if let Some(node) = routed.node {
                    self.midi_sustain_node[usize::from(channel & 15)] =
                        (routed.delivered && value >= 64).then_some(node);
                }
                if let Some(take) = self.midi_take.as_mut() && let Some(frame) = frame {
                    take.controller(ControllerTarget::Cc(64), u16::from(value), frame);
                }
            }
            MidiInputEvent::PitchBend { value, .. } => {
                if let Some(take) = self.midi_take.as_mut() && let Some(frame) = frame {
                    take.controller(ControllerTarget::PitchBend, value, frame);
                }
            }
            MidiInputEvent::ChannelPressure { value, .. } => {
                if let Some(take) = self.midi_take.as_mut() && let Some(frame) = frame {
                    take.controller(ControllerTarget::ChannelPressure, u16::from(value), frame);
                }
            }
            MidiInputEvent::ControlChange { controller, value, .. } => {
                if let Some(take) = self.midi_take.as_mut() && let Some(frame) = frame {
                    take.controller(ControllerTarget::Cc(controller), u16::from(value), frame);
                }
            }
            MidiInputEvent::ProgramChange { channel, program } => {
                if let (Some(node), Some(driver)) = (routed.node, self.driver.as_mut()) {
                    let _ = driver.controller().immediate(EngineCommand::ProgramChange {
                        node, channel, program,
                    });
                }
            }
        }
    }

    fn midi_device_editor(&mut self, ui: &mut egui::Ui, in_settings: bool) {
        ui.separator();
        ui.heading("Hardware MIDI keyboard");
        ui.weak("Select a MIDI track: play notes while stopped, or press REC to capture an editable MIDI clip.");
        let ports = Self::midi_ports();
        let mut connect_to = None;
        let (port, all_notes_off) = ui.horizontal_wrapped(|ui| {
            let port = egui::ComboBox::from_id_salt("rustie_midi_input_port")
                .selected_text(self.midi_name.as_deref().unwrap_or("Disconnected"))
                .width(240.0)
                .show_ui(ui, |ui| {
                    if ui.selectable_label(self.midi_name.is_none(), "Disconnected").clicked() {
                        connect_to = Some(None);
                    }
                    for name in &ports {
                        if ui.selectable_label(self.midi_name.as_ref() == Some(name), name)
                            .clicked() {
                            connect_to = Some(Some(name.clone()));
                        }
                    }
                }).response.help("MIDI INPUT", "Choose the MIDI keyboard input.");
            let all_notes_off = ui.button("All notes off").help("ALL NOTES OFF", "Release every held MIDI note.");
            if all_notes_off.clicked() {
                self.midi_release_held_notes();
            }
            (port.rect, all_notes_off.rect)
        }).inner;
        if in_settings {
            self.settings_anchor(ui, "MIDI input", port);
            self.settings_anchor(ui, "All notes off", all_notes_off);
        }
        if let Some(target) = connect_to {
            match target {
                Some(name) => self.midi_connect(&name),
                None => self.midi_disconnect(),
            }
        }
        if ports.is_empty() { ui.weak("No ALSA MIDI input ports found"); }
        if self.midi_connection.is_some() {
            ui.small(format!("Connected • {} notes held • notes play one audio buffer after each key press",
                self.midi_held.len()));
        }
    }
}

#[cfg(test)]
mod midi_input_tests {
    use super::*;
    #[test]
    fn decodes_cc64_and_14_bit_pitch_bend_on_the_input_channel() {
        assert_eq!(decode_midi_message(&[0xb5, 64, 127]), Some(
            MidiInputEvent::Sustain { channel: 5, value: 127 }));
        assert_eq!(decode_midi_message(&[0xb5, 64, 0]), Some(
            MidiInputEvent::Sustain { channel: 5, value: 0 }));
        assert_eq!(decode_midi_message(&[0xe5, 1, 65]), Some(
            MidiInputEvent::PitchBend { channel: 5, value: 8321 }));
        assert_eq!(decode_midi_message(&[0xe5, 128, 65]), None);
    }

    #[test]
    fn parses_note_on_off_velocity_zero_and_panic() {
        assert_eq!(decode_midi_message(&[0x92, 60, 110]), Some(
            MidiInputEvent::NoteOn { channel: 2, note: 60, velocity: 110 }));
        assert_eq!(decode_midi_message(&[0x92, 60, 0]), Some(
            MidiInputEvent::NoteOff { channel: 2, note: 60 }));
        assert_eq!(decode_midi_message(&[0x83, 42, 64]), Some(
            MidiInputEvent::NoteOff { channel: 3, note: 42 }));
        assert_eq!(decode_midi_message(&[0xb3, 123, 0]), Some(
            MidiInputEvent::AllNotesOff { channel: 3 }));
        assert_eq!(decode_midi_message(&[0xf8]), None);
        assert_eq!(decode_midi_message(&[0x90, 61]), None);
        assert_eq!(decode_midi_message(&[0x90, 128, 64]), None);
    }

    #[test]
    fn decodes_builtin_instrument_controls() {
        assert_eq!(decode_midi_message(&[0xb2, 1, 42]), Some(
            MidiInputEvent::ControlChange { channel: 2, controller: 1, value: 42 }));
        assert_eq!(decode_midi_message(&[0xc3, 5]), Some(
            MidiInputEvent::ProgramChange { channel: 3, program: 5 }));
        assert_eq!(decode_midi_message(&[0xc3, 128]), None);
    }
}

#[cfg(test)]
mod live_midi_router_tests {
    use super::*;

    fn engine_sender() -> LiveMidiSender {
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::midi(2)).add_node(NodeSpec::midi(3))
            .add_node(NodeSpec::master(9)).route(2, 9, 1.0).route(3, 9, 1.0);
        let (controller, engine) = daw_engine::create_engine(builder.build().unwrap());
        std::mem::forget(engine);
        controller.live_midi_sender()
    }

    #[test]
    fn notes_follow_the_selected_track_and_release_where_they_started() {
        let shared = LiveMidiShared::default();
        let mut router = LiveMidiRouter::new(shared.clone());
        let on = MidiInputEvent::NoteOn { channel: 0, note: 60, velocity: 100 };
        let off = MidiInputEvent::NoteOff { channel: 0, note: 60 };
        // No MIDI track selected: nothing is routed.
        assert_eq!(router.route(on, 1).node, None);
        // A track but no engine: routed, not delivered, not held.
        shared.target.store(2, Ordering::Release);
        let routed = router.route(on, 2);
        assert_eq!((routed.node, routed.delivered), (Some(2), false));
        assert_eq!(router.route(off, 3).node, None);
        *shared.sender.lock().unwrap() = Some(engine_sender());
        let routed = router.route(on, 4);
        assert_eq!((routed.node, routed.delivered, routed.time_ns), (Some(2), true, 4));
        // Selecting another track keeps the held note's release on node 2.
        shared.target.store(3, Ordering::Release);
        let routed = router.route(off, 5);
        assert_eq!((routed.node, routed.delivered), (Some(2), true));
        let sustain = MidiInputEvent::Sustain { channel: 0, value: 127 };
        assert_eq!(router.route(sustain, 6).node, Some(3));
        shared.target.store(2, Ordering::Release);
        let release = MidiInputEvent::Sustain { channel: 0, value: 0 };
        assert_eq!(router.route(release, 7).node, Some(3), "sustain-off follows sustain-on");
        // A UI reset forgets held notes.
        router.route(on, 8);
        shared.reset.store(true, Ordering::Release);
        assert_eq!(router.route(off, 9).node, None);
    }
}
