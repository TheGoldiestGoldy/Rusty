// SPDX-License-Identifier: GPL-3.0-or-later
// ALSA-backed live MIDI input. Every enabled port gets its own input thread
// connection; each message is stamped on the engine's live clock, routed to
// the track(s) that accept its port and channel, and pushed straight into the
// engine (`LiveMidiRouter`), so it plays one audio buffer after it arrived.
// Remote-enabled ports also reach MIDI learn and mappings. The UI mirrors held
// notes and records takes at the stamped frame.
use daw_engine::midi_capture::{CapturePosition, CapturedMidi, MidiCaptureHistory};
use daw_engine::{LiveMidiSender, TimedLiveMidi, live_clock_ns};
use midir::{Ignore, MidiInput};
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
    PolyPressure { channel: u8, note: u8, value: u8 },
}

/// No MIDI track selected.
const NO_MIDI_NODE: u32 = u32::MAX;

/// What the input thread did with one message: the UI's copy, for held
/// notes, hardware throw, mapping dispatch and recording.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RoutedMidi {
    /// Stable name of the physical (or computer-keyboard) port.
    port: Arc<str>,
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
            Self::PolyPressure { channel, note, value } => (channel, LiveMidiMessage::PolyPressure(note,value)),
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

/// State the UI shares with every MIDI input thread.
#[derive(Clone)]
struct LiveMidiShared {
    /// Running engine's sender; swapped when the stream changes.
    sender: Arc<std::sync::Mutex<Option<LiveMidiSender>>>,
    /// Incremented after the UI released every note: each router remembers
    /// the generation it last cleared, so every port resets.
    reset: Arc<std::sync::atomic::AtomicU64>,
    capture: Arc<Mutex<MidiCaptureInput>>,
    /// Default destination table, used by test routers and as the fallback
    /// for a selected track on every channel.
    targets: PortTargets,
}

impl Default for LiveMidiShared {
    fn default() -> Self {
        Self {
            sender: Arc::default(),
            reset: Arc::default(),
            capture: Arc::default(),
            targets: Arc::new(Mutex::new([(NO_MIDI_NODE, 0); 16])),
        }
    }
}

/// Destination for each MIDI channel on one port: `(node, track)` or
/// `(NO_MIDI_NODE, 0)`. The UI rebuilds it whenever the selection or track
/// filter changes; the input thread only reads it.
type PortTargets = Arc<Mutex<[(u32, u64); 16]>>;

/// Routes one port's hardware MIDI on its input thread: notes to the track(s)
/// that accept the port and channel, each NoteOff to the node that holds the
/// note, sustain-off to the node that got sustain-on.
struct LiveMidiRouter {
    shared: LiveMidiShared,
    port: Arc<str>,
    targets: PortTargets,
    /// This port sends notes into tracks (Track flag).
    track_enabled: Arc<AtomicBool>,
    /// Node holding each (channel, note), or `NO_MIDI_NODE`.
    held: Vec<u32>,
    sustain: [u32; 16],
    /// Last `shared.reset` generation this router applied.
    reset_seen: u64,
}

impl LiveMidiRouter {
    /// A router over the shared default table (tests and the fallback path).
    #[cfg(test)]
    fn new(shared: LiveMidiShared) -> Self {
        let targets = Arc::clone(&shared.targets);
        Self::with_port(shared, Arc::from(""), targets, Arc::new(AtomicBool::new(true)))
    }

    fn with_port(
        shared: LiveMidiShared,
        port: Arc<str>,
        targets: PortTargets,
        track_enabled: Arc<AtomicBool>,
    ) -> Self {
        Self {
            shared,
            port,
            targets,
            track_enabled,
            held: vec![NO_MIDI_NODE; 16 * 128],
            sustain: [NO_MIDI_NODE; 16],
            reset_seen: 0,
        }
    }

    fn target(&self, channel: u8) -> Option<(u32, u64)> {
        if !self.track_enabled.load(Ordering::Acquire) {
            return None;
        }
        let target = self.targets.lock().ok()?[usize::from(channel & 15)];
        (target.0 != NO_MIDI_NODE).then_some(target)
    }

    fn route(&mut self, event: MidiInputEvent, time_ns: u64) -> RoutedMidi {
        let generation = self.shared.reset.load(Ordering::Acquire);
        if generation != self.reset_seen {
            self.reset_seen = generation;
            self.held.fill(NO_MIDI_NODE);
            self.sustain.fill(NO_MIDI_NODE);
        }
        let sender = self.shared.sender.lock().ok().and_then(|slot| slot.clone());
        let routed = self.send(event, time_ns, sender.as_ref());
        if self.track_enabled.load(Ordering::Acquire)
            && let Ok(mut capture) = self.shared.capture.lock()
        {
            capture.feed(event, time_ns, sender.as_ref());
        }
        routed
    }

    fn send(
        &mut self,
        event: MidiInputEvent,
        time_ns: u64,
        sender: Option<&LiveMidiSender>,
    ) -> RoutedMidi {
        let send = |node: u32, channel: u8, message: LiveMidiMessage| sender
            .is_some_and(|sender| sender.send(TimedLiveMidi { time_ns, node, channel, message }));
        let routed = |node: Option<u32>, delivered: bool| RoutedMidi {
            port: Arc::clone(&self.port),
            event,
            time_ns,
            node,
            delivered,
        };
        let slot = |channel: u8, note: u8| usize::from(channel & 15) * 128 + usize::from(note & 127);
        match event {
            MidiInputEvent::NoteOn { channel, note, velocity } => {
                let Some((node, _)) = self.target(channel) else { return routed(None, false) };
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
                let node = Some(self.sustain[index])
                    .filter(|node| *node != NO_MIDI_NODE)
                    .or_else(|| self.target(channel).map(|(node, _)| node));
                let Some(node) = node else { return routed(None, false) };
                let delivered = send(node, channel, LiveMidiMessage::Sustain(value));
                self.sustain[index] = if delivered && value >= 64 { node } else { NO_MIDI_NODE };
                routed(Some(node), delivered)
            }
            MidiInputEvent::PitchBend { channel, value } => self.target(channel).map_or(
                routed(None, false),
                |(node, _)| routed(Some(node), send(node, channel, LiveMidiMessage::PitchBend(value))),
            ),
            MidiInputEvent::PolyPressure { channel, note, value } => {
                let owner = self.held[slot(channel,note)];
                if owner == NO_MIDI_NODE { return routed(None,false); }
                routed(Some(owner), send(owner,channel,LiveMidiMessage::PolyPressure(note,value)))
            }
            MidiInputEvent::ChannelPressure { channel, value } => self.target(channel).map_or(
                routed(None, false),
                |(node, _)| routed(Some(node), send(node, channel, LiveMidiMessage::ChannelPressure(value))),
            ),
            MidiInputEvent::ControlChange { channel, controller, value } => self.target(channel).map_or(
                routed(None, false),
                |(node, _)| routed(Some(node), send(node, channel, LiveMidiMessage::ControlChange(controller, value))),
            ),
            // Not timing-critical: the UI sends it as an engine command.
            MidiInputEvent::ProgramChange { channel, .. } => {
                routed(self.target(channel).map(|(node, _)| node), false)
            }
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
        0xa0 if bytes.len() == 3 && note < 128 && bytes[2] < 128 =>
            Some(MidiInputEvent::PolyPressure { channel, note, value: bytes[2] }),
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
    fn midi_input_ports() -> Vec<String> {
        MidiInput::new("Rusty MIDI port listing").ok().map_or_else(Vec::new, |input| {
            input.ports().iter().filter_map(|port| input.port_name(port).ok()).collect()
        })
    }

    fn midi_output_ports() -> Vec<String> {
        midir::MidiOutput::new("Rusty MIDI output listing").ok().map_or_else(Vec::new, |output| {
            output.ports().iter().filter_map(|port| output.port_name(port).ok()).collect()
        })
    }

    /// Rebuild every open port's per-channel destination table and the
    /// recording target list. Cheap; runs each UI frame.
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
        let loop_range = self.playback_loop_frames();
        let selected_track_id = self.midi_selected_track_id();
        let selected = selected_track_id.and_then(|id| Self::track_midi_node(id).ok());
        // Default table: the selected MIDI track on every channel. Real ports
        // use their own table below so a port/channel filter stays isolated.
        let mut default_table = [(NO_MIDI_NODE, 0u64); 16];
        if let Some(track_id) = selected_track_id
            && let Some(track) = self.project.tracks.iter().find(|track| track.id == track_id)
            && track.kind == TrackKind::Midi
            && let Ok(node) = Self::track_midi_node(track_id)
        {
            default_table = [(node, track_id); 16];
        }
        if let Ok(mut slot) = self.midi_live.targets.lock() {
            *slot = default_table;
        }
        for (port, targets) in &self.midi_port_targets {
            let setting = self.midi_port_setting(port);
            let mut table = [(NO_MIDI_NODE, 0u64); 16];
            if setting.track
                && let Some(track_id) = selected_track_id
                && let Some(track) = self.project.tracks.iter().find(|track| track.id == track_id)
                && track.kind == TrackKind::Midi
                && let Ok(node) = Self::track_midi_node(track_id)
            {
                for channel in 0..16u8 {
                    if track
                        .midi_input
                        .as_ref()
                        .is_none_or(|input| input.accepts(port, channel))
                    {
                        table[usize::from(channel)] = (node, track_id);
                    }
                }
            }
            if let Ok(mut slot) = targets.lock() {
                *slot = table;
            }
        }
        if let Ok(mut capture) = self.midi_live.capture.lock() {
            let nodes = self.project.tracks.iter()
                .filter(|track| track.kind == TrackKind::Midi)
                .filter_map(|track| {
                    let node = Self::track_midi_node(track.id).ok()?;
                    (track.armed || Some(node) == selected).then_some(node)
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
        self.midi_live.reset.fetch_add(1, Ordering::Release);
        self.midi_held.clear();
        self.keyboard_held.clear();
        self.computer_keyboard_held.clear();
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
        self.midi_live.reset.fetch_add(1, Ordering::Release);
        self.midi_pending_panics.extend(self.midi_held.drain().map(|(_, node)| node));
        self.midi_pending_panics.extend(self.midi_sustain_node.iter_mut().filter_map(Option::take));
        self.computer_keyboard_held.clear();
        // An external instrument must not hang either: panic every channel of
        // every open MIDI output. The next live note reopens it on demand.
        self.midi_close_outputs();
        self.midi_retry_panics();
    }

    fn midi_disconnect_port(&mut self, port: &str, missing: bool) {
        self.clock_receivers.remove(port);
        if self.clock_flags.remove(port).is_some_and(|flag| flag.load(Ordering::Acquire)) {
            self.reset_incoming_clock();
        }
        self.midi_connections.remove(port);
        self.midi_receivers.retain(|(name, _)| name != port);
        self.midi_port_targets.remove(port);
        self.finish_midi_take();
        self.midi_release_held_notes();
        if !self.playing && self.midi_connections.is_empty() {
            self.park_driver();
        }
        self.status = if missing {
            format!("midi input disconnected: {port}")
        } else {
            format!("midi input off: {port}")
        };
    }

    /// Open one port for the flags currently set. The router reads the
    /// per-port target table, so later track/selection changes need no
    /// reconnect.
    fn midi_connect_port(&mut self, port_name: &str) {
        if self.midi_connections.contains_key(port_name) {
            return;
        }
        let setting = self.midi_port_setting(port_name);
        if !(setting.track || setting.remote || setting.sync) {
            return;
        }
        let targets = self.midi_port_targets.entry(port_name.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new([(NO_MIDI_NODE, 0); 16])))
            .clone();
        let track_enabled = Arc::new(AtomicBool::new(setting.track));
        let (sender, receiver) = mpsc::sync_channel::<RoutedMidi>(2048);
        let clock_flag = Arc::new(AtomicBool::new(setting.sync));
        let sync_flag = Arc::clone(&clock_flag);
        let (clock_tx, clock_rx) = std::sync::mpsc::sync_channel(256);
        let mut router = LiveMidiRouter::with_port(
            self.midi_live.clone(),
            Arc::from(port_name),
            Arc::clone(&targets),
            Arc::clone(&track_enabled),
        );
        let result = (|| -> Result<MidiInputConnection<()>, String> {
            let mut input = MidiInput::new("Rusty input")
                .map_err(|e| format!("initialize midi: {e}"))?;
            input.ignore(Ignore::None);
            let port = input.ports().into_iter()
                .find(|port| input.port_name(port).ok().as_deref() == Some(port_name))
                .ok_or_else(|| format!("midi port no longer available: {port_name}"))?;
            let overflow = Arc::clone(&self.midi_overflow);
            input.connect(&port, "Rusty live keyboard", move |_at, bytes, _| {
                // Stamp first: this is when the key reached the computer.
                let time_ns = live_clock_ns();
                if sync_flag.load(Ordering::Acquire) && let Some(message) = daw_engine::midi_clock::ClockMessage::from_bytes(bytes) {
                    if clock_tx.try_send((message, time_ns)).is_err() { overflow.store(true, Ordering::Release); }
                    return;
                }
                if let Some(message) = decode_midi_message(bytes)
                    && sender.try_send(router.route(message, time_ns)).is_err() {
                        overflow.store(true, Ordering::Release);
                    }
            }, ()).map_err(|e| format!("connect midi: {e}"))
        })();
        match result {
            Ok(connection) => {
                self.clock_flags.insert(port_name.to_owned(), clock_flag);
                self.clock_receivers.insert(port_name.to_owned(), clock_rx);
                self.midi_connections.insert(port_name.to_owned(), connection);
                self.midi_receivers.push((port_name.to_owned(), receiver));
                self.midi_port_track_flags.insert(port_name.to_owned(), track_enabled);
                self.status = format!("midi input connected: {port_name}");
                self.error = None;
                if !self.playing {
                    self.start_midi_monitor();
                }
            }
            Err(error) => {
                self.midi_port_targets.remove(port_name);
                self.error = Some(error);
            }
        }
    }

    /// Open newly enabled or reconnected ports and close ports that vanished.
    /// Hotplug: runs at most once a second from the UI poll.
    fn midi_sync_connections(&mut self) {
        let now = Instant::now();
        if self.midi_last_scan.is_some_and(|last| now.duration_since(last) < Duration::from_secs(1)) {
            return;
        }
        self.midi_last_scan = Some(now);
        // ALSA may accept a send after its subscriber disappears. Reconcile
        // explicitly so a replug starts from a fresh transport position.
        if !self.midi_clock_outputs.is_empty() {
            let outputs = Self::midi_output_ports();
            self.midi_clock_outputs.retain(|name, _| {
                let present = outputs.contains(name);
                if !present { self.error = Some(format!("MIDI clock output disconnected: {name}")); }
                present
            });
        }
        let available = Self::midi_input_ports();
        for port in &available {
            let setting = self.midi_port_setting(port);
            if (setting.track || setting.remote || setting.sync) && !self.midi_connections.contains_key(port) {
                self.midi_connect_port(port);
            }
        }
        let vanished: Vec<String> = self.midi_connections.keys()
            .filter(|port| !available.contains(port))
            .cloned()
            .collect();
        for port in vanished {
            self.midi_disconnect_port(&port, true);
        }
        // Keep each port's Track flag in step with the toggles.
        let ports: Vec<String> = self.midi_port_track_flags.keys().cloned().collect();
        for port in ports {
            if let Some(flag) = self.midi_port_track_flags.get(&port) {
                flag.store(self.midi_port_setting(&port).track, Ordering::Release);
            }
        }
    }

    /// When stopped, keep the audio callback running for keyboard notes, but
    /// do NOT play audio clips or advance the transport timeline.
    fn start_midi_monitor(&mut self) {
        if self.midi_connections.is_empty() || self.playing {
            return;
        }
        self.park_driver();
        self.start_monitor_driver();
    }

    /// Follow the currently selected MIDI track, not whichever track happened
    /// to be selected when the keyboard was connected. NoteOff remembers its
    /// original node so changing selection cannot leave voices hanging.
    fn midi_selected_node(&self) -> Option<u32> {
        self.midi_selected_track_id()
            .and_then(|id| Self::track_midi_node(id).ok())
    }

    /// The MIDI track that live notes should reach: the take's track while
    /// recording, otherwise the selected track.
    fn midi_selected_track_id(&self) -> Option<u64> {
        let id = self.midi_take.as_ref().map(|take| take.track_id)
            .or(self.selected_track)?;
        self.project.tracks.iter().any(|track| track.id == id
            && track.kind == TrackKind::Midi).then_some(id)
    }

    fn midi_track_for_node(&self, node: Option<u32>) -> Option<u64> {
        let node = node?;
        self.project.tracks.iter().find(|track| {
            track.kind == TrackKind::Midi
                && Self::track_midi_node(track.id).ok() == Some(node)
        }).map(|track| track.id)
    }

    fn sync_clock_outputs(&mut self, start_frame: u64) {
        let clock = self.driver.as_ref().filter(|_| self.playing).map(AudioDriver::telemetry);
        let map = self.external_clock.applied.as_ref().unwrap_or(&self.project.tempo_map);
        self.midi_clock_outputs.retain(|_, output| {
            match output.sync(clock, map, self.sample_rate, start_frame) {
                Ok(()) => true,
                Err(error) => { self.error = Some(error); false }
            }
        });
    }

    fn reset_incoming_clock(&mut self) {
        self.observe_clock_adoption();
        if let Some(driver) = self.driver.as_mut() { driver.controller().cancel_external_clock(); }
        self.clock_follow = Default::default();
        self.clock_input_bpm = None;
        self.last_external_pulse = None;
        self.next_external_tick = None;
        if std::mem::take(&mut self.clock_transport_running) && self.playing { self.pause_playback(); }
    }

    fn poll_incoming_clock(&mut self) {
        use daw_engine::midi_clock::ClockMessage;
        let mut messages = Vec::new();
        for (name, receiver) in &self.clock_receivers {
            if self.midi_port_setting(name).sync { messages.extend(receiver.try_iter().take(256)); }
        }
        for (message, time) in messages {
            match message {
                ClockMessage::Pulse => {
                    let estimate = self.clock_follow.pulse(time);
                    self.clock_input_bpm = estimate.map(|estimate| estimate.bpm);
                    self.last_external_pulse = Some((time.saturating_add_signed(-estimate.map_or(0, |e| e.phase_ns)), self.next_external_tick));
                    if self.clock_transport_running && let Some(tick) = &mut self.next_external_tick {
                        *tick = tick.saturating_add(PPQ / 24);
                    }
                }
                ClockMessage::SongPosition(position) => {
                    let tick = i64::from(position) * (PPQ / 4);
                    self.next_external_tick = Some(tick);
                    if let Ok(frame) = self.playback_tempo_map().sample_frame_at(MusicalTime::from_ticks(tick),self.sample_rate) {
                        self.seek_to_frame(frame);
                    }
                }
                ClockMessage::Start | ClockMessage::Continue => {
                    if message == ClockMessage::Start && self.recorder.is_none() && self.midi_take.is_none() {
                        self.next_external_tick = Some(0);
                        self.seek_to_frame(0);
                    }
                    if !self.playing { self.start_playback(); }
                    self.clock_transport_running = self.playing;
                }
                ClockMessage::Stop => {
                    if self.playing { self.pause_playback(); }
                    self.clock_transport_running = false;
                }
            }
        }
    }

    fn poll_midi_events(&mut self) {
        self.sync_clock_outputs(self.playhead_frame);
        self.midi_sync_connections();
        self.sync_live_midi();
        self.midi_retry_panics();
        let mut events = Vec::new();
        for (port, receiver) in &self.midi_receivers {
            for _ in 0..256 {
                match receiver.try_recv() {
                    Ok(event) => events.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.error = Some(format!("midi port disconnected: {port}. reconnect in devices."));
                        break;
                    }
                }
            }
        }
        if self.midi_overflow.swap(false, Ordering::AcqRel) {
            for (_, receiver) in &self.midi_receivers {
                for _ in 0..1024 {
                    if receiver.try_recv().is_err() {
                        break;
                    }
                }
            }
            for receiver in self.clock_receivers.values() { for _ in receiver.try_iter().take(256) {} }
            self.reset_incoming_clock();
            self.finish_midi_take();
            self.midi_release_held_notes();
            self.error = Some("midi input overflow. active notes were released.".into());
            return;
        }
        self.poll_incoming_clock();
        self.follow_incoming_tempo();
        for routed in events {
            let port = routed.port.clone();
            let event = routed.event;
            self.midi_remote_event(&port, event);
            self.apply_routed_midi(routed);
        }
    }

    /// The computer keyboard as a virtual MIDI port (K). The A-K row plays
    /// the selected MIDI track, Z/X shift the octave and C/V set velocity.
    /// Notes travel the same router, recording and hardware-throw path as a
    /// hardware port.
    fn computer_keyboard_input(&mut self, ctx: &egui::Context) {
        let typing = ctx.wants_keyboard_input();
        if !self.computer_keyboard {
            if !typing && ctx.input(|input| input.focused && input.key_pressed(egui::Key::K))
                && !ctx.input(|input| input.modifiers.any())
            {
                self.computer_keyboard = true;
                self.status = "computer keyboard midi on: a-k plays, z/x octave, c/v velocity".into();
            }
            return;
        }
        if typing {
            self.computer_keyboard_release_all();
            return;
        }
        if ctx.input(|input| input.key_pressed(egui::Key::Z) && !input.modifiers.command) {
            self.keyboard_octave = (self.keyboard_octave - 1).clamp(-2, 3);
        }
        if ctx.input(|input| input.key_pressed(egui::Key::X) && !input.modifiers.command) {
            self.keyboard_octave = (self.keyboard_octave + 1).clamp(-2, 3);
        }
        if ctx.input(|input| input.key_pressed(egui::Key::C) && !input.modifiers.command) {
            self.computer_velocity = self.computer_velocity.saturating_sub(10).max(1);
        }
        if ctx.input(|input| input.key_pressed(egui::Key::V) && !input.modifiers.command) {
            self.computer_velocity = self.computer_velocity.saturating_add(10).min(127);
        }
        const WHITE: [(egui::Key, u8); 8] = [
            (egui::Key::A, 0),
            (egui::Key::S, 2),
            (egui::Key::D, 4),
            (egui::Key::F, 5),
            (egui::Key::G, 7),
            (egui::Key::H, 9),
            (egui::Key::J, 11),
            (egui::Key::K, 12),
        ];
        const BLACK: [(egui::Key, u8); 5] = [
            (egui::Key::W, 1),
            (egui::Key::E, 3),
            (egui::Key::T, 6),
            (egui::Key::Y, 8),
            (egui::Key::U, 10),
        ];
        let base = 60 + i32::from(self.keyboard_octave) * 12;
        for (key, semitone) in WHITE.into_iter().chain(BLACK) {
            let note = (base + i32::from(semitone)).clamp(0, 127) as u8;
            let pressed = ctx.input(|input| input.key_pressed(key));
            let down = ctx.input(|input| input.key_down(key));
            let held = self.computer_keyboard_held.get(&key).copied();
            if pressed && held.is_none() && down {
                let velocity = self.computer_velocity;
                if let Some(node) = self.midi_selected_node() {
                    self.computer_keyboard_note(node, note, velocity, true);
                    self.computer_keyboard_held.insert(key, (note, velocity, node));
                }
            } else if !down && let Some((held_note, _, node)) = held {
                self.computer_keyboard_note(node, held_note, 0, false);
                self.computer_keyboard_held.remove(&key);
            }
        }
    }

    fn computer_keyboard_note(&mut self, node: u32, note: u8, velocity: u8, on: bool) {
        let time_ns = live_clock_ns();
        let event = if on {
            MidiInputEvent::NoteOn { channel: 0, note, velocity }
        } else {
            MidiInputEvent::NoteOff { channel: 0, note }
        };
        let message = if on {
            LiveMidiMessage::NoteOn(note, velocity)
        } else {
            LiveMidiMessage::NoteOff(note)
        };
        let delivered = self.midi_send(node, 0, message);
        self.apply_routed_midi(RoutedMidi {
            port: "Computer keyboard".into(),
            event,
            time_ns,
            node: Some(node),
            delivered,
        });
    }

    fn computer_keyboard_release_all(&mut self) {
        let held = std::mem::take(&mut self.computer_keyboard_held);
        for (_, (note, _, node)) in held {
            self.computer_keyboard_note(node, note, 0, false);
        }
    }

    /// Mirror what the input thread did with one message: held notes,
    /// sustain, retries for undelivered messages, hardware MIDI output and
    /// the recording, at the frame the message played.
    fn apply_routed_midi(&mut self, routed: RoutedMidi) {
        let session_take = self.session_record_target.is_some();
        let slot_event = self.session_record_target.is_none_or(|slot| {
            routed.delivered && (matches!(routed.event, MidiInputEvent::AllNotesOff { .. })
                || Self::track_midi_node(slot.track).ok().is_some_and(|node| routed.node == Some(node)))
        });
        let frame = if !slot_event {
            None
        } else if let Some(plan) = self.midi_take.as_ref().and_then(|take| take.timing) {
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
        // Hardware throw: a live message to a track with a MIDI out route is
        // sent to the external instrument. Remember the output that received a
        // note so its release follows the same route even if the track
        // selection or route changes before the key comes up.
        match routed.event {
            MidiInputEvent::NoteOn { channel, note, .. } => {
                if let Some(track_id) = self.midi_track_for_node(routed.node)
                    && let Some(route) = self.midi_track_out(track_id)
                    && self.midi_send_hardware(&route, routed.event)
                {
                    self.midi_external_held.insert(
                        (Arc::clone(&routed.port), channel, note),
                        (route.port, route.channel.min(15)),
                    );
                }
            }
            MidiInputEvent::NoteOff { channel, note, .. } => {
                if let Some((port, output_channel)) =
                    self.midi_external_held.remove(&(Arc::clone(&routed.port), channel, note))
                {
                    self.midi_send_to(&port, output_channel, routed.event);
                }
            }
            MidiInputEvent::PolyPressure { channel, note, .. } => {
                if let Some((port, output_channel)) = self.midi_external_held.get(&(Arc::clone(&routed.port), channel, note)).cloned() {
                    self.midi_send_to(&port, output_channel, routed.event);
                }
            }
            MidiInputEvent::AllNotesOff { .. } => {
                // A controller panic must silence external instruments too.
                self.midi_close_outputs();
            }
            _ if !matches!(routed.event, MidiInputEvent::ProgramChange { .. }) => {
                if let Some(track_id) = self.midi_track_for_node(routed.node)
                    && let Some(route) = self.midi_track_out(track_id)
                {
                    self.midi_send_hardware(&route, routed.event);
                }
            }
            _ => {}
        }
        match routed.event {
            MidiInputEvent::NoteOn { channel, note, velocity } => {
                if !session_take {
                    self.midi_held.remove(&(channel, note));
                }
                if let (Some(node), true) = (routed.node, routed.delivered) {
                    self.midi_held.insert((channel, note), node);
                    if let Some(take) = self.midi_take.as_mut() && let Some(frame) = frame {
                        if session_take {
                            take.note_on_from_port(channel, note, velocity, frame, Arc::clone(&routed.port));
                        } else {
                            take.note_on(channel, note, velocity, frame);
                        }
                    }
                }
            }
            MidiInputEvent::NoteOff { channel, note } => {
                let released = if session_take {
                    if routed.node.is_some_and(|node| self.midi_held.get(&(channel, note)) == Some(&node)) {
                        self.midi_held.remove(&(channel, note));
                    }
                    self.midi_take.as_ref().is_some_and(|take| take.holds_port_note(&routed.port, channel, note))
                } else {
                    self.midi_held.remove(&(channel, note)).is_some()
                };
                if released
                    && let Some(take) = self.midi_take.as_mut()
                    && let Some(frame) = frame
                {
                    take.note_off(channel, note, frame);
                }
            }
            MidiInputEvent::AllNotesOff { channel } => {
                if session_take {
                    if let Some(take) = self.midi_take.as_mut() && let Some(frame) = frame {
                        for note in 0..128 {
                            if take.holds_port_note(&routed.port, channel, note) {
                                take.note_off(channel, note, frame);
                                self.midi_held.remove(&(channel, note));
                            }
                        }
                    }
                    return;
                }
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
            // The clip model has no approved note-owned curve field yet.
            MidiInputEvent::PolyPressure { .. } => {}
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

    /// Per-port Track/Remote rows for Settings > DEVICES. Sync is stored for
    /// the clock slice and appears there when clock input ships.
    fn midi_device_editor(&mut self, ui: &mut egui::Ui, in_settings: bool) {
        ui.separator();
        eg_group_row(ui, "hardware midi", None);
        ui.weak("enable track for notes to the selected track and remote for midi learn. ports reconnect when plugged back in.");
        let ports = Self::midi_input_ports();
        let mut change: Option<(String, bool, bool, bool)> = None;
        for name in &ports {
            let setting = self.midi_port_setting(name);
            let connected = self.midi_connections.contains_key(name);
            ui.horizontal(|ui| {
                let label = if connected { format!("{name} · on") } else { format!("{name} · off") };
                ui.add_sized(Vec2::new(260.0, 18.0), egui::Label::new(egui::RichText::new(label).font(eg_mono(10.0))))
                    .help("MIDI PORT", "stable alsa port name. settings follow the name across reconnects.");
                let mut track = setting.track;
                let mut remote = setting.remote;
                let mut sync = setting.sync;
                if ui.checkbox(&mut track, eg_legend("TRACK")).help("TRACK", "play this port's notes on the selected midi track, honouring its port and channel filter.").changed()
                    | ui.checkbox(&mut remote, eg_legend("REMOTE")).help("REMOTE", "send this port to midi learn and the saved mappings.").changed()
                    | ui.checkbox(&mut sync, eg_legend("CLOCK IN")).help("CLOCK IN", "follow this port’s tempo and transport.").changed()
                {
                    change = Some((name.clone(), track, remote, sync));
                }
            });
        }
        if let Some((name, track, remote, sync)) = change {
            self.midi_set_port_flag(&name, track, remote, sync);
        }
        if let Some(bpm) = self.clock_input_bpm { ui.small(format!("incoming clock {bpm:.2} BPM")); }
        if ports.is_empty() {
            ui.weak("no alsa midi input ports found. plug a controller in and it appears within a second.");
        }
        if let Some(name) = self.midi_port_targets.keys().next() {
            let held = if self.midi_held.is_empty() {
                "no notes held".to_owned()
            } else {
                format!("{} notes held", self.midi_held.len())
            };
            ui.small(format!("{} listening · {held}", name));
        }
        if in_settings && ui.button("all notes off").help("ALL NOTES OFF", "release every held midi note.").clicked() {
            self.midi_release_held_notes();
        }
        ui.separator();
        eg_group_row(ui, "midi clock out", None);
        let mut outputs = Self::midi_output_ports();
        for name in self.midi_clock_outputs.keys() {
            if !outputs.contains(name) { outputs.push(name.clone()); }
        }
        for name in outputs {
            ui.horizontal(|ui| {
                let mut enabled = self.midi_clock_outputs.contains_key(&name);
                if ui.checkbox(&mut enabled, &name).changed() {
                    if enabled {
                        match crate::midi_clock_out::ClockPort::open(name.clone()) {
                            Ok(mut output) => {
                                output.offset_ms = self.midi_clock_offsets.get(&name).copied().unwrap_or(0);
                                self.midi_clock_outputs.insert(name.clone(), output);
                            }
                            Err(error) => { self.error = Some(error); }
                        }
                    } else { self.midi_clock_outputs.remove(&name); }
                }
                if let Some(output) = self.midi_clock_outputs.get_mut(&name)
                    && ui.add(egui::DragValue::new(&mut output.offset_ms)
                        .range(-250..=250).prefix("offset ").suffix(" ms")).changed()
                {
                    self.midi_clock_offsets.insert(name.clone(), output.offset_ms);
                }
            });
        }
        self.midi_track_input_editor(ui);
        ui.separator();
        self.midi_out_editor(ui);
    }

    /// Per-track MIDI input selector: All / a port / a channel.
    fn midi_track_input_editor(&mut self, ui: &mut egui::Ui) {
        let Some(track_id) = self.selected_track.filter(|id| {
            self.project.tracks.iter().any(|track| track.id == *id && track.kind == TrackKind::Midi)
        }) else {
            ui.weak("select a midi track to set its input port and channel.");
            return;
        };
        eg_group_row(ui, "track midi input", None);
        let ports = Self::midi_input_ports();
        let current = self.project.tracks.iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.midi_input.clone())
            .unwrap_or_default();
        let mut next = current.clone();
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("rustie_track_midi_port")
                .selected_text(current.port.as_deref().unwrap_or("all ports"))
                .width(240.0)
                .show_ui(ui, |ui| { eg_menu_body(ui);
                    if ui.selectable_label(current.port.is_none(), "all ports").clicked() {
                        next.port = None;
                    }
                    for name in &ports {
                        if ui.selectable_label(current.port.as_deref() == Some(name), name).clicked() {
                            next.port = Some(name.clone());
                        }
                    }
                });
            let channel_text = current.channel
                .map_or_else(|| "all channels".to_owned(), |channel| format!("channel {}", channel + 1));
            egui::ComboBox::from_id_salt("rustie_track_midi_channel")
                .selected_text(channel_text)
                .width(150.0)
                .show_ui(ui, |ui| { eg_menu_body(ui);
                    if ui.selectable_label(current.channel.is_none(), "all channels").clicked() {
                        next.channel = None;
                    }
                    for channel in 0..16u8 {
                        let label = format!("channel {}", channel + 1);
                        if ui.selectable_label(current.channel == Some(channel), label).clicked() {
                            next.channel = Some(channel);
                        }
                    }
                });
        });
        if next != current
            && let Some(track) = self.project.track_mut(track_id)
        {
            track.midi_input = (next.port.is_some() || next.channel.is_some()).then_some(next);
            self.dirty = true;
        }
    }

    /// MIDI out and external instrument return for the selected MIDI track.
    fn midi_out_editor(&mut self, ui: &mut egui::Ui) {
        let Some(track_id) = self.selected_track.filter(|id| {
            self.project.tracks.iter().any(|track| track.id == *id && track.kind == TrackKind::Midi)
        }) else {
            return;
        };
        eg_group_row(ui, "midi out · external instrument", None);
        let outputs = Self::midi_output_ports();
        let current = self.project.tracks.iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.midi_out.clone());
        let mut next = current.clone().unwrap_or(MidiOutRoute {
            port: String::new(),
            channel: 0,
            return_input: None,
            return_offset_ms: 0.0,
        });
        let mut changed = false;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("rustie_midi_out_port")
                .selected_text(if next.port.is_empty() { "no midi out" } else { &next.port })
                .width(240.0)
                .show_ui(ui, |ui| { eg_menu_body(ui);
                    if ui.selectable_label(next.port.is_empty(), "no midi out").clicked() {
                        next.port.clear();
                        changed = true;
                    }
                    for name in &outputs {
                        if ui.selectable_label(next.port == *name, name).clicked() {
                            next.port = name.clone();
                            changed = true;
                        }
                    }
                });
            let mut channel = u32::from(next.channel) + 1;
            if ui.add(egui::DragValue::new(&mut channel).range(1..=16).speed(0.1)
                .custom_formatter(|value, _| format!("CH {value:.0}"))).changed()
            {
                next.channel = (channel.clamp(1, 16) - 1) as u8;
                changed = true;
            }
        });
        if !next.port.is_empty() {
            let sources = self.input_devices_snapshot();
            let return_name = next.return_input.clone().unwrap_or_else(|| "no return input".to_owned());
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("rustie_external_return")
                    .selected_text(&return_name)
                    .width(240.0)
                    .show_ui(ui, |ui| { eg_menu_body(ui);
                        if ui.selectable_label(next.return_input.is_none(), "no return input").clicked() {
                            next.return_input = None;
                            changed = true;
                        }
                        if let Some(Ok(sources)) = sources.as_ref() {
                            for source in sources {
                                let id = source.saved_id().into_owned();
                                if ui.selectable_label(next.return_input.as_deref() == Some(id.as_str()), &source.label).clicked() {
                                    next.return_input = Some(id);
                                    changed = true;
                                }
                            }
                        }
                    });
                let mut offset = next.return_offset_ms;
                if ui.add(egui::DragValue::new(&mut offset).range(0.0..=500.0).speed(0.5).suffix(" ms")
                    .custom_formatter(|value, _| format!("{value:.1} ms"))).changed()
                {
                    next.return_offset_ms = offset.clamp(0.0, 500.0);
                    changed = true;
                }
            });
            ui.small("latency trims the external synth's audio return when it is recorded.");
            if ui.button("create external return track").help("RETURN", "add the audio track that records the external instrument and applies this latency.").clicked() {
                self.create_external_return_track(track_id, &next);
            }
        }
        if changed {
            let previous = current.clone().filter(|route| !route.port.is_empty());
            if let Some(track) = self.project.track_mut(track_id) {
                track.midi_out = (!next.port.is_empty()).then_some(next);
                self.dirty = true;
            }
            if let Some(previous) = previous
                && self.project.tracks.iter()
                    .find(|track| track.id == track_id)
                    .and_then(|track| track.midi_out.as_ref())
                    .is_none_or(|route| {
                        route.port != previous.port || route.channel != previous.channel
                    })
            {
                self.midi_panic_output(&previous.port);
            }
        }
    }

    /// Add or update the audio return track for an external instrument. It
    /// records the chosen input and carries the latency offset as a manual
    /// input calibration, so the existing recording path aligns the take.
    fn create_external_return_track(&mut self, midi_track_id: u64, route: &MidiOutRoute) {
        let Some(source) = route.return_input.clone() else {
            self.error = Some("choose the external instrument's return input first".into());
            return;
        };
        let name = self.project.tracks.iter()
            .find(|track| track.id == midi_track_id)
            .map_or("external".to_owned(), |track| track.name.clone());
        let return_name = format!("{name} return");
        let existing = self.project.tracks.iter()
            .find(|track| track.kind == TrackKind::Audio && track.name == return_name)
            .map(|track| track.id);
        let id = existing.unwrap_or_else(|| self.add_audio_track_named(&return_name));
        if let Some(track) = self.project.track_mut(id) {
            track.record_input = Some(source.clone());
            track.record_input_id = Some(source.clone());
            self.dirty = true;
        }
        self.apply_manual_input_offset(&source, route.return_offset_ms, id);
        self.selected_track = Some(id);
        self.status = format!("{return_name} records the external instrument with {:.1} ms offset", route.return_offset_ms);
    }

    fn add_audio_track_named(&mut self, name: &str) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        self.project
            .tracks
            .push(Track::new(id, name, TrackKind::Audio));
        self.dirty = true;
        id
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

    fn table(entries: &[(u8, u32, u64)]) -> PortTargets {
        let mut table = [(NO_MIDI_NODE, 0u64); 16];
        for &(channel, node, track) in entries {
            table[usize::from(channel)] = (node, track);
        }
        Arc::new(Mutex::new(table))
    }

    #[test]
    fn notes_follow_the_selected_track_and_release_where_they_started() {
        let shared = LiveMidiShared::default();
        let targets = table(&[]);
        let enabled = Arc::new(AtomicBool::new(true));
        let mut router = LiveMidiRouter::with_port(shared.clone(), "Keys".into(), Arc::clone(&targets), Arc::clone(&enabled));
        let on = MidiInputEvent::NoteOn { channel: 0, note: 60, velocity: 100 };
        let off = MidiInputEvent::NoteOff { channel: 0, note: 60 };
        // No track selected: nothing is routed.
        assert_eq!(router.route(on, 1).node, None);
        // A track but no engine: routed, not delivered, not held.
        targets.lock().unwrap()[0] = (2, 2);
        let routed = router.route(on, 2);
        assert_eq!((routed.node, routed.delivered), (Some(2), false));
        assert_eq!(router.route(off, 3).node, None);
        *shared.sender.lock().unwrap() = Some(engine_sender());
        let routed = router.route(on, 4);
        assert_eq!((routed.port.as_ref(), routed.node, routed.delivered, routed.time_ns), ("Keys", Some(2), true, 4));
        // Selecting another track keeps the held note's release on node 2.
        targets.lock().unwrap()[0] = (3, 3);
        let routed = router.route(off, 5);
        assert_eq!((routed.node, routed.delivered), (Some(2), true));
        let sustain = MidiInputEvent::Sustain { channel: 0, value: 127 };
        assert_eq!(router.route(sustain, 6).node, Some(3));
        targets.lock().unwrap()[0] = (2, 2);
        let release = MidiInputEvent::Sustain { channel: 0, value: 0 };
        assert_eq!(router.route(release, 7).node, Some(3), "sustain-off follows sustain-on");
        // A UI reset forgets held notes.
        router.route(on, 8);
        shared.reset.fetch_add(1, Ordering::Release);
        assert_eq!(router.route(off, 9).node, None);
        // Disabling Track stops notes while Remote keeps its copy.
        enabled.store(false, Ordering::Release);
        assert_eq!(router.route(on, 10).node, None);
    }

    #[test]
    fn poly_pressure_follows_the_held_key_after_a_track_change() {
        let shared = LiveMidiShared::default();
        *shared.sender.lock().unwrap() = Some(engine_sender());
        let targets = table(&[(1, 21, 21), (2, 22, 22)]);
        let mut router = LiveMidiRouter::with_port(shared, "keys".into(), Arc::clone(&targets), Arc::new(AtomicBool::new(true)));
        for channel in [1, 2] {
            let on = decode_midi_message(&[0x90 | channel, 60, 100]).unwrap();
            assert!(router.route(on, 1).delivered);
            targets.lock().unwrap()[usize::from(channel)] = (99, 99);
        }
        for (status,note,owner) in [(0xa1,60,Some(21)), (0xa2,60,Some(22)), (0xa1,61,None)] {
            let event = decode_midi_message(&[status,note,93]).unwrap();
            let routed = router.route(event, 37);
            assert_eq!((routed.node,routed.delivered,routed.time_ns),(owner,owner.is_some(),37));
        }
    }

    #[test]
    fn channels_and_ports_isolate_their_routes() {
        let shared = LiveMidiShared::default();
        let targets = table(&[(0, 2, 2), (3, 3, 3)]);
        let enabled = Arc::new(AtomicBool::new(true));
        *shared.sender.lock().unwrap() = Some(engine_sender());
        let mut router = LiveMidiRouter::with_port(shared, "Keys".into(), targets, enabled);
        let on = |channel| MidiInputEvent::NoteOn { channel, note: 64, velocity: 90 };
        // Channel 0 goes to node 2, channel 3 to node 3; other channels do not.
        assert_eq!(router.route(on(0), 1).node, Some(2));
        assert_eq!(router.route(on(3), 2).node, Some(3));
        assert_eq!(router.route(on(2), 3).node, None);
        assert_eq!(router.route(MidiInputEvent::NoteOff { channel: 0, note: 64 }, 4).node, Some(2));
        assert_eq!(router.route(MidiInputEvent::NoteOff { channel: 3, note: 64 }, 5).node, Some(3));
        // The port label travels with every message for mapping isolation.
        assert_eq!(router.route(on(0), 6).port.as_ref(), "Keys");
    }

    #[test]
    fn a_reset_generation_clears_every_open_port() {
        let shared = LiveMidiShared::default();
        *shared.sender.lock().unwrap() = Some(engine_sender());
        let enabled = Arc::new(AtomicBool::new(true));
        let mut first = LiveMidiRouter::with_port(
            shared.clone(),
            "First".into(),
            table(&[(0, 2, 2)]),
            Arc::clone(&enabled),
        );
        let mut second = LiveMidiRouter::with_port(
            shared.clone(),
            "Second".into(),
            table(&[(0, 3, 3)]),
            enabled,
        );
        let on = MidiInputEvent::NoteOn { channel: 0, note: 60, velocity: 100 };
        let off = MidiInputEvent::NoteOff { channel: 0, note: 60 };
        assert!(first.route(on, 1).delivered);
        assert!(second.route(on, 2).delivered);
        shared.reset.fetch_add(1, Ordering::Release);
        assert_eq!(first.route(off, 3).node, None);
        assert_eq!(second.route(off, 4).node, None);
    }
}

#[cfg(test)]
mod clock_input_route_tests {
    use super::*;
    use daw_engine::midi_clock::ClockMessage;

    #[test]
    fn clock_input_routes_selected_port_timestamps_and_song_position() {
        let mut studio = Studio::with_sample_rate(48_000);
        let port = String::from("fixture");
        let (send, receive) = std::sync::mpsc::sync_channel(256);
        studio.clock_receivers.insert(port.clone(), receive);
        studio.midi_ports.insert(port.clone(), MidiPortSetting { sync: true, ..Default::default() });
        let (other, receive) = std::sync::mpsc::sync_channel(4);
        studio.clock_receivers.insert("inactive".into(), receive);
        other.send((ClockMessage::SongPosition(99), 0)).unwrap();
        for pulse in 0..=48 { send.send((ClockMessage::Pulse, pulse * 20_833_333)).unwrap(); }
        send.send((ClockMessage::SongPosition(8), 1_000_000_000)).unwrap();
        studio.poll_incoming_clock();
        assert!((studio.clock_input_bpm.unwrap() - 120.).abs() < 0.1);
        assert_eq!(studio.playhead_frame, studio.tick_to_frame(2 * PPQ));
        assert!(!studio.playing);
        studio.reset_incoming_clock();
        assert_eq!(studio.clock_input_bpm, None);
    }
}
