// SPDX-License-Identifier: GPL-3.0-or-later
// ALSA-backed live MIDI input. Every enabled port gets its own input thread
// connection; each message is stamped on the engine's live clock, routed to
// the track(s) that accept its port and channel, and pushed straight into the
// engine (`LiveMidiRouter`), so it plays one audio buffer after it arrived.
// Remote-enabled ports also reach MIDI learn and mappings. The UI mirrors held
// notes and records takes at the stamped frame.
use daw_engine::midi_capture::{CapturePosition, CaptureTarget, CapturedMidi, MidiCaptureHistory};
use daw_engine::{LiveMidiSender, TimedLiveMidi, live_clock_ns};
use midir::{Ignore, MidiInput};
use std::sync::mpsc::{Receiver, TryRecvError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MidiInputEvent {
    NoteOn {
        channel: u8,
        note: u8,
        velocity: u8,
    },
    NoteOff {
        channel: u8,
        note: u8,
    },
    AllNotesOff {
        channel: u8,
    },
    Sustain {
        channel: u8,
        value: u8,
    },
    PitchBend {
        channel: u8,
        value: u16,
    },
    ControlChange {
        channel: u8,
        controller: u8,
        value: u8,
    },
    ProgramChange {
        channel: u8,
        program: u8,
    },
    ChannelPressure {
        channel: u8,
        value: u8,
    },
    PolyPressure {
        channel: u8,
        note: u8,
        value: u8,
    },
}

#[derive(Clone, Copy)]
enum MidiExpressionChange {
    Pitch(u16),
    Pressure(u8),
    Timbre(u8),
}

impl MidiExpressionChange {
    fn apply(self, state: &mut MidiSnapshotState) {
        match self {
            Self::Pitch(value) => state.0 = value.min(16_383),
            Self::Pressure(value) => state.1 = value.min(127),
            Self::Timbre(value) => state.2 = value.min(127),
        }
    }
}

struct PendingMidiExpression {
    key: MidiSnapshotKey,
    previous: Option<MidiSnapshotState>,
    change: MidiExpressionChange,
    status: Option<daw_engine::live_midi::TakeDeliveryStatus>,
}

/// No MIDI track selected.
const NO_MIDI_NODE: u32 = u32::MAX;
/// Sentinel note slot in midi_external_held for an external track's pedal.
const EXTERNAL_SUSTAIN_KEY: u8 = 255;

/// One octave of computer-keyboard notes, C at index 0.
const COMPUTER_KEY_NOTES: usize = 13;

/// The familiar layout the owner asked to keep: white A S D F G H J K and
/// black W E T Y U. The index is the semitone above the current octave's C.
const DEFAULT_COMPUTER_KEY_MAP: [egui::Key; COMPUTER_KEY_NOTES] = [
    egui::Key::A, // C
    egui::Key::W, // C#
    egui::Key::S, // D
    egui::Key::E, // D#
    egui::Key::D, // E
    egui::Key::F, // F
    egui::Key::T, // F#
    egui::Key::G, // G
    egui::Key::Y, // G#
    egui::Key::H, // A
    egui::Key::U, // A#
    egui::Key::J, // B
    egui::Key::K, // C, one octave up
];

const COMPUTER_KEYBOARD_FILE: &str = "computer-keyboard";

/// One OS-visible MIDI input. The live name carries the current ALSA
/// `client:port` address (e.g. `"UX18 virtual A:Keys 128:0"`) and is the
/// runtime key for connections and held notes. The stable name without the
/// address is the persistent identity the user's settings follow across
/// reconnects.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MidiPortEntry {
    live: String,
    stable: String,
}

fn midi_port_entries(names: impl IntoIterator<Item = String>) -> Vec<MidiPortEntry> {
    names
        .into_iter()
        .map(|live| {
            let stable = daw_core::midi_map::stable_midi_port_name(&live).to_owned();
            MidiPortEntry { stable, live }
        })
        .collect()
}

/// ALSA's standard software loopback. It is a known system port, not a guess
/// at a device model.
fn is_virtual_midi_loop(stable_name: &str) -> bool {
    stable_name.to_ascii_lowercase().contains("midi through")
}

/// App-level computer keyboard state, persisted in ~/.config/rustie so the
/// same keys, octave and velocity return after a restart.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ComputerKeyboardPrefs {
    enabled: bool,
    octave: i8,
    velocity: u8,
    layout: [egui::Key; COMPUTER_KEY_NOTES],
}

impl Default for ComputerKeyboardPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            octave: 0,
            velocity: 100,
            layout: DEFAULT_COMPUTER_KEY_MAP,
        }
    }
}

impl ComputerKeyboardPrefs {
    fn load(dir: Option<&Path>) -> Self {
        read_pref(dir, COMPUTER_KEYBOARD_FILE).map_or_else(Self::default, |text| Self::parse(&text))
    }

    /// Tolerant line parser: unknown lines, keys and out-of-range values are
    /// ignored so a future version's file still loads.
    fn parse(text: &str) -> Self {
        let mut prefs = Self::default();
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            match fields.next() {
                Some("enabled") => prefs.enabled = fields.next() == Some("1"),
                Some("octave") => {
                    if let Some(value) = fields.next().and_then(|value| value.parse().ok()) {
                        prefs.octave = i8::clamp(value, -2, 3);
                    }
                }
                Some("velocity") => {
                    if let Some(value) = fields.next().and_then(|value| value.parse().ok()) {
                        prefs.velocity = u8::clamp(value, 1, 127);
                    }
                }
                Some("map") => {
                    let index = fields.next().and_then(|value| value.parse::<usize>().ok());
                    let key = fields.next().and_then(egui::Key::from_name);
                    if let (Some(index), Some(key)) = (index, key)
                        && index < COMPUTER_KEY_NOTES
                        && !matches!(
                            key,
                            egui::Key::Z | egui::Key::X | egui::Key::C | egui::Key::V
                        )
                        && !prefs.layout.contains(&key)
                    {
                        prefs.layout[index] = key;
                    }
                }
                _ => {}
            }
        }
        prefs
    }

    fn text(&self) -> String {
        let mut text = format!(
            "enabled {}\noctave {}\nvelocity {}\n",
            u8::from(self.enabled),
            self.octave,
            self.velocity
        );
        for (semitone, key) in self.layout.iter().enumerate() {
            text.push_str(&format!("map {semitone} {}\n", key.name()));
        }
        text
    }
}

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
    /// A retrigger releases its old node in the same delivery as its new
    /// attack. The callback silences the old node if that group is rejected.
    retrigger_release: Option<u32>,
    /// Route transaction identity shared with the engine live event so
    /// callback-side admission rejection can invalidate capture/take state.
    delivery_id: u64,
}

#[derive(Default)]
struct MidiCaptureInput {
    targets: Arc<[u32]>,
    seek_revision: u64,
    loop_range: Option<(u64, u64)>,
    history: MidiCaptureHistory,
}

impl MidiInputEvent {
    /// Short line for the port activity display.
    fn label(&self) -> String {
        match *self {
            Self::NoteOn { note, velocity, .. } => {
                format!("note {} · {}", midi_note_name(note), velocity)
            }
            Self::NoteOff { note, .. } => format!("off {}", midi_note_name(note)),
            Self::AllNotesOff { .. } => "panic".into(),
            Self::Sustain { value, .. } => format!("sustain {value}"),
            Self::PitchBend { value, .. } => format!("bend {value}"),
            Self::ControlChange {
                controller, value, ..
            } => format!("cc{controller} {value}"),
            Self::ProgramChange { program, .. } => format!("program {program}"),
            Self::ChannelPressure { value, .. } => format!("pressure {value}"),
            Self::PolyPressure { note, value, .. } => {
                format!("{} pressure {value}", midi_note_name(note))
            }
        }
    }

    fn capture_message(self) -> Option<(u8, LiveMidiMessage)> {
        let message = match self {
            Self::NoteOn {
                channel,
                note,
                velocity,
            } => (channel, LiveMidiMessage::NoteOn(note, velocity)),
            Self::NoteOff { channel, note } => (channel, LiveMidiMessage::NoteOff(note)),
            Self::AllNotesOff { channel } => (channel, LiveMidiMessage::ChannelPanic),
            Self::Sustain { channel, value } => (channel, LiveMidiMessage::Sustain(value)),
            Self::PitchBend { channel, value } => (channel, LiveMidiMessage::PitchBend(value)),
            Self::ControlChange {
                channel,
                controller,
                value,
            } => (channel, LiveMidiMessage::ControlChange(controller, value)),
            Self::PolyPressure {
                channel,
                note,
                value,
            } => (channel, LiveMidiMessage::PolyPressure(note, value)),
            Self::ChannelPressure { channel, value } => {
                (channel, LiveMidiMessage::ChannelPressure(value))
            }
            Self::ProgramChange { .. } => return None,
        };
        Some(message)
    }
}

impl MidiCaptureInput {
    fn position(&self, time_ns: u64, sender: Option<&LiveMidiSender>) -> CapturePosition {
        sender
            .and_then(LiveMidiSender::clock_snapshot)
            .filter(|clock| clock.playing)
            .map_or(CapturePosition::Stopped, |clock| {
                let projected = clock.project_frame_at(time_ns);
                let frame = Studio::fold_timeline(projected, clock.project_frame, self.loop_range);
                // The engine frame is monotonic. Its offset from project time
                // changes on a wrap even if no key was struck near the seam.
                let clock_origin = i128::from(clock.project_frame)
                    - i128::from(clock.clock.ref_frame)
                    - i128::from(projected - frame);
                CapturePosition::Playing {
                    frame,
                    sample_rate: clock.clock.sample_rate,
                    seek_revision: self.seek_revision,
                    clock_origin,
                }
            })
    }

    fn feed_synthetic_panic(
        &mut self,
        time_ns: u64,
        sender: Option<&LiveMidiSender>,
        sequence: u64,
    ) {
        let targets: Vec<CaptureTarget> = self
            .targets
            .iter()
            .map(|&node| CaptureTarget {
                node,
                effective: None,
                delivered: true,
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        let position = self.position(time_ns, sender);
        self.history.push_routed_with_rejections(
            CapturedMidi {
                time_ns,
                channel: 0,
                message: daw_engine::live_plugin::LiveMidiMessage::Panic,
                position,
                port: Arc::from("Rusty recovery"),
                effective_channel: None,
                sequence,
                restore: true,
                delivery_id: 0,
            },
            Arc::from(targets),
            sender.map(LiveMidiSender::delivery_rejections),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn feed_synthetic(
        &mut self,
        message: daw_engine::live_plugin::LiveMidiMessage,
        time_ns: u64,
        sender: Option<&LiveMidiSender>,
        port: Arc<str>,
        source_channel: u8,
        effective: u8,
        node: u32,
        sequence: u64,
        broadcast_to_targets: bool,
        delivery_id: u64,
    ) {
        let position = self.position(time_ns, sender);
        let mut targets: std::collections::BTreeMap<u32, CaptureTarget> =
            std::collections::BTreeMap::new();
        if broadcast_to_targets {
            targets.extend(self.targets.iter().map(|&target| {
                (
                    target,
                    CaptureTarget {
                        node: target,
                        effective: Some(effective),
                        delivered: target == node,
                    },
                )
            }));
        }
        targets.insert(
            node,
            CaptureTarget {
                node,
                effective: Some(effective),
                delivered: true,
            },
        );
        self.history.push_routed_with_rejections(
            CapturedMidi {
                time_ns,
                channel: source_channel,
                message,
                position,
                port,
                effective_channel: Some(effective),
                sequence,
                restore: true,
                delivery_id,
            },
            Arc::from(targets.into_values().collect::<Vec<_>>()),
            sender.map(LiveMidiSender::delivery_rejections),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn feed(
        &mut self,
        event: MidiInputEvent,
        delivery_ns: u64,
        sender: Option<&LiveMidiSender>,
        port: Arc<str>,
        effective_channel: Option<u8>,
        sequence: u64,
        destinations: Arc<[(u32, Option<u8>)]>,
        delivery_id: u64,
    ) {
        let Some((channel, message)) = event.capture_message() else {
            return;
        };
        let position = self.position(delivery_ns, sender);
        let mut targets: std::collections::BTreeMap<u32, CaptureTarget> = self
            .targets
            .iter()
            .map(|&node| {
                (
                    node,
                    CaptureTarget {
                        node,
                        effective: effective_channel,
                        delivered: false,
                    },
                )
            })
            .collect();
        for &(node, effective) in destinations.iter() {
            if let Some(existing) = targets.get_mut(&node) {
                existing.delivered = true;
                if effective.is_some() {
                    existing.effective = effective;
                }
            } else {
                targets.insert(
                    node,
                    CaptureTarget {
                        node,
                        effective,
                        delivered: true,
                    },
                );
            }
        }
        self.history.push_routed_with_rejections(
            CapturedMidi {
                time_ns: delivery_ns,
                channel,
                message,
                position,
                port,
                effective_channel,
                sequence,
                restore: false,
                delivery_id,
            },
            Arc::from(targets.into_values().collect::<Vec<_>>()),
            sender.map(LiveMidiSender::delivery_rejections),
        );
    }
}

type MemberExpressionMap = std::collections::HashMap<(u32, Arc<str>, u8), MemberExpressionState>;
type MemberPortControllers =
    std::collections::HashMap<(u32, Arc<str>, u8), std::collections::BTreeMap<u8, u8>>;
type MemberChannelControllers =
    std::collections::HashMap<(u32, u8), std::collections::BTreeMap<u8, u8>>;
#[cfg(test)]
type RouteHook = Box<dyn FnMut(&'static str) + Send>;

type RouteDestination = (u32, Option<u8>);
type RouteDestinationList = Arc<Mutex<Vec<RouteDestination>>>;

/// State the UI shares with every MIDI input thread.
#[derive(Clone)]
struct LiveMidiShared {
    /// Running engine's sender; swapped when the stream changes.
    sender: Arc<std::sync::Mutex<Option<LiveMidiSender>>>,
    /// Incremented after the UI released every note: each router remembers
    /// the generation it last cleared, so every port resets.
    reset: Arc<std::sync::atomic::AtomicU64>,
    capture: Arc<Mutex<MidiCaptureInput>>,
    /// MPE member-channel recording setting shared with input threads.
    mpe_recording: Arc<std::sync::atomic::AtomicBool>,
    /// Live member-channel reservations shared across input ports and frames.
    member_channels: Arc<Mutex<MemberChannelBook>>,
    /// Serializes complete routing transactions (ownership transitions,
    /// controller restoration and engine enqueueing) across input ports.
    route_lock: Arc<Mutex<()>>,
    /// Last delivery timestamp per (destination, effective channel), so a
    /// thread that stamped an event earlier but acquires the route lock later
    /// cannot sort ahead of ownership transitions already enqueued.
    delivery_times: Arc<Mutex<std::collections::HashMap<(u32, u8), u64>>>,
    /// Authoritative destinations that received live engine input since the
    /// last release/overflow reset. Used for panic even when the UI notice
    /// queue overflowed or was never drained.
    active_destinations: Arc<Mutex<std::collections::HashSet<u32>>>,
    /// Last effective expression snapshot per destination, port and source
    /// channel. Persists across playback-start routing resets so live state
    /// matches a take seeded from these snapshots.
    member_expression: Arc<Mutex<MemberExpressionMap>>,
    /// Last non-neutral ordinary member controllers owned by each
    /// (destination node, port, source channel) group.
    member_port_controllers: Arc<Mutex<MemberPortControllers>>,
    /// Current ordinary member-controller state applied to each
    /// (destination node, effective channel).
    member_channel_controllers: Arc<Mutex<MemberChannelControllers>>,
    /// Effective channel (or rejection) of each routed NoteOn, consumed by
    /// the UI thread without changing `RoutedMidi`'s public shape.
    note_on_routes: Arc<Mutex<Vec<NoteOnRouteNotice>>>,
    /// Effective channel and destination node of routed sustain/CC events.
    control_routes: Arc<Mutex<Vec<ControlRouteNotice>>>,
    /// Monotonic recording timestamp and authoritative cross-port sequence.
    notice_clock: Arc<Mutex<(u64, u64)>>,
    /// Ordered UI notifications. Unlike independent per-port queues, this
    /// preserves the route-lock transaction sequence across ports.
    ordered_notices: Arc<Mutex<std::collections::VecDeque<OrderedNotice>>>,
    /// Destination nodes touched by the current routing transaction.
    route_destinations: RouteDestinationList,
    /// Engine messages of the current routing transaction, published together
    /// when it ends. Only used under `route_lock`.
    route_transaction: Arc<Mutex<Option<RouteTransaction>>>,
    /// Nodes whose live engine send failed; UI drains them into the normal
    /// retry-panic set even when a routed notification is not delivered.
    failed_engine_destinations: Arc<Mutex<std::collections::HashSet<u32>>>,
    /// Callback admission-failure tracker of the active engine sender,
    /// retained even when the UI temporarily clears its sender handle.
    delivery_rejections: Arc<Mutex<Option<Arc<daw_engine::live_midi::LiveDeliveryRejections>>>>,
    /// Default destination table, used by test routers and as the fallback
    /// for a selected track on every channel.
    targets: PortTargets,
    /// Test-only deterministic interleaving hook. Production builds do not
    /// compile this field or its call sites into work.
    #[cfg(test)]
    route_hook: Arc<Mutex<Option<RouteHook>>>,
}

impl Default for LiveMidiShared {
    fn default() -> Self {
        Self {
            sender: Arc::default(),
            reset: Arc::default(),
            capture: Arc::default(),
            mpe_recording: Arc::default(),
            member_channels: Arc::new(Mutex::new(MemberChannelBook::default())),
            route_lock: Arc::new(Mutex::new(())),
            delivery_times: Arc::new(Mutex::new(std::collections::HashMap::new())),
            active_destinations: Arc::new(Mutex::new(std::collections::HashSet::new())),
            member_expression: Arc::new(Mutex::new(std::collections::HashMap::new())),
            member_port_controllers: Arc::new(Mutex::new(std::collections::HashMap::new())),
            member_channel_controllers: Arc::new(Mutex::new(std::collections::HashMap::new())),
            note_on_routes: Arc::new(Mutex::new(Vec::new())),
            control_routes: Arc::new(Mutex::new(Vec::new())),
            notice_clock: Arc::new(Mutex::new((0, 0))),
            ordered_notices: Arc::new(Mutex::new(std::collections::VecDeque::new())),
            route_destinations: Arc::new(Mutex::new(Vec::new())),
            route_transaction: Arc::new(Mutex::new(None)),
            failed_engine_destinations: Arc::new(Mutex::new(std::collections::HashSet::new())),
            delivery_rejections: Arc::new(Mutex::new(None)),
            targets: Arc::new(Mutex::new([(NO_MIDI_NODE, 0); 16])),
            #[cfg(test)]
            route_hook: Arc::new(Mutex::new(None)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RoutedMemberOutcome {
    Channel(u8),
    Rejected,
}

#[derive(Clone)]
struct NoteOnRouteNotice {
    port: Arc<str>,
    time_ns: u64,
    sequence: u64,
    channel: u8,
    note: u8,
    outcome: RoutedMemberOutcome,
}

#[derive(Clone)]
struct ControlRouteNotice {
    port: Arc<str>,
    time_ns: u64,
    sequence: u64,
    channel: u8,
    /// 0 = Sustain, 1 = ControlChange, 2 = panic.
    kind: u8,
    controller: u8,
    node: u32,
    effective: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RouteStamp {
    delivery_ns: u64,
    sequence: u64,
}

#[derive(Clone)]
struct QueuedRoute {
    stamp: RouteStamp,
    routed: RoutedMidi,
}

#[derive(Clone)]
struct SyntheticRestoreNotice {
    stamp: RouteStamp,
    port: Arc<str>,
    source_channel: u8,
    effective: u8,
    node: u32,
    message: daw_engine::live_plugin::LiveMidiMessage,
}

#[derive(Clone)]
enum OrderedNotice {
    Routed(QueuedRoute),
    Restore(SyntheticRestoreNotice),
}

/// One routed event's engine messages. They share a delivery ID, so the engine
/// must receive all of them or none.
struct RouteTransaction {
    /// `None` when the ring or member journal cannot admit the whole route.
    /// Every send then fails before any optimistic edit or restore.
    group: Option<daw_engine::live_midi::LiveMidiGroup>,
    /// Routing generation the route started in, so a reset during the route
    /// fences all of its messages.
    generation: u64,
    /// A message found no room despite the reservation; publish nothing.
    incomplete: bool,
    /// UI notices held back until their messages are really in the queue.
    restores: Vec<SyntheticRestoreNotice>,
    /// Independent of UI mirroring, which is optional. A route acquires
    /// at most one new member binding.
    restored_member: Option<(u32, u8)>,
    member_edit: Option<MemberEdit>,
}

impl LiveMidiShared {
    fn begin_route_transaction(
        &self,
        sender: &LiveMidiSender,
        len: Option<usize>,
        generation: u64,
    ) {
        let transaction = RouteTransaction {
            group: len.and_then(|count| sender.reserve_group(count)),
            generation,
            incomplete: false,
            restores: Vec::new(),
            restored_member: None,
            member_edit: None,
        };
        *self
            .route_transaction
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(transaction);
    }

    /// Publish the staged route. False when messages the router already
    /// counted as sent never reached the engine. Only lost releases need
    /// a recovery panic.
    fn finish_route_transaction(&self, delivery_id: u64) -> bool {
        let transaction = self
            .route_transaction
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let Some(RouteTransaction {
            group: Some(group),
            incomplete,
            restores,
            restored_member,
            member_edit,
            generation,
        }) = transaction
        else {
            // Nothing was staged: every send already reported its failure.
            return true;
        };
        let releases: Vec<_> = group.release_nodes().collect();
        if !incomplete && group.publish() {
            if (member_edit.is_some()
                || restored_member.is_some()
                || (!releases.is_empty() && self.mpe_recording.load(Ordering::Acquire)))
                && let Some(registry) = self
                    .delivery_rejections
                    .lock()
                    .ok()
                    .and_then(|slot| slot.clone())
                && let Ok(mut book) = self.member_channels.lock()
                && book.generation == generation
            {
                // route_lock serializes all producers from preflight to here.
                // One route needs at most one receipt, even for a retrigger.
                debug_assert!(book.pending.len() < TAKE_EDIT_LIMIT);
                book.pending.push_back(MemberDelivery {
                    status: registry.track_take(delivery_id),
                    restored_member,
                    releases,
                    member_edit,
                });
            }
            for restore in restores {
                self.push_ordered_restore(restore);
            }
            return true;
        }
        for node in releases {
            self.record_failed_destination(node);
        }
        if let Ok(slot) = self.delivery_rejections.lock()
            && let Some(rejections) = slot.as_ref()
        {
            rejections.reject_unpublished(delivery_id);
        }
        false
    }

    /// Queue a restore notice for the UI once its transaction is published.
    fn stage_ordered_restore(&self, restore: SyntheticRestoreNotice) {
        let mut slot = self
            .route_transaction
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(transaction) = slot.as_mut() {
            transaction.restores.push(restore);
        } else {
            drop(slot);
            self.push_ordered_restore(restore);
        }
    }

    fn begin_route_stamp(&self, time_ns: u64) -> RouteStamp {
        let Ok(mut clock) = self.notice_clock.lock() else {
            return RouteStamp {
                delivery_ns: time_ns,
                sequence: 0,
            };
        };
        let delivery_ns = time_ns.max(clock.0);
        let sequence = clock.1;
        clock.0 = delivery_ns;
        clock.1 = clock.1.saturating_add(1);
        RouteStamp {
            delivery_ns,
            sequence,
        }
    }

    fn next_capture_sequence(&self) -> u64 {
        let Ok(mut clock) = self.notice_clock.lock() else {
            return 0;
        };
        let sequence = clock.1;
        clock.1 = clock.1.saturating_add(1);
        sequence
    }

    fn record_route_destination(&self, node: u32, effective: Option<u8>) {
        if let Ok(mut nodes) = self.route_destinations.lock() {
            if let Some((_, saved)) = nodes.iter_mut().find(|(target, _)| *target == node) {
                if saved.is_none() && effective.is_some() {
                    *saved = effective;
                }
            } else {
                nodes.push((node, effective));
            }
        }
    }

    fn take_route_destinations(&self) -> Vec<(u32, Option<u8>)> {
        self.route_destinations
            .lock()
            .ok()
            .map(|mut nodes| std::mem::take(&mut *nodes))
            .unwrap_or_default()
    }

    fn push_ordered_notice(&self, notice: OrderedNotice) -> bool {
        let Ok(mut notices) = self.ordered_notices.lock() else {
            return false;
        };
        if notices.len() >= 2048 {
            return false;
        }
        notices.push_back(notice);
        true
    }

    fn push_ordered_route(&self, stamp: RouteStamp, routed: RoutedMidi) -> bool {
        self.push_ordered_notice(OrderedNotice::Routed(QueuedRoute { stamp, routed }))
    }

    fn push_ordered_restore(&self, restore: SyntheticRestoreNotice) {
        let _ = self.push_ordered_notice(OrderedNotice::Restore(restore));
    }

    fn take_ordered_notices(&self, limit: usize) -> Vec<OrderedNotice> {
        let Ok(mut notices) = self.ordered_notices.lock() else {
            return Vec::new();
        };
        let count = notices.len().min(limit);
        notices.drain(..count).collect()
    }

    /// Next ordered-notice sequence. Everything stamped below it has already
    /// been produced and is superseded by a routing reset.
    fn current_sequence(&self) -> u64 {
        self.notice_clock
            .lock()
            .map(|clock| clock.1)
            .unwrap_or_default()
    }

    fn clear_ordered_routes(&self, port: Option<&str>) {
        if let Ok(mut notices) = self.ordered_notices.lock() {
            if let Some(port) = port {
                notices.retain(|notice| match notice {
                    OrderedNotice::Routed(queued) => queued.routed.port.as_ref() != port,
                    OrderedNotice::Restore(restore) => restore.port.as_ref() != port,
                });
            } else {
                notices.clear();
            }
        }
    }

    fn record_failed_destination(&self, node: u32) {
        if let Ok(mut nodes) = self.failed_engine_destinations.lock() {
            nodes.insert(node);
        }
    }

    fn take_failed_destinations(&self) -> Vec<u32> {
        self.failed_engine_destinations
            .lock()
            .ok()
            .map(|mut nodes| nodes.drain().collect())
            .unwrap_or_default()
    }

    fn ordered_delivery_ns(&self, node: u32, channel: u8, time_ns: u64) -> u64 {
        let Ok(mut times) = self.delivery_times.lock() else {
            return time_ns;
        };
        let slot = times.entry((node, channel)).or_insert(time_ns);
        if time_ns < *slot {
            *slot
        } else {
            *slot = time_ns;
            time_ns
        }
    }

    fn mark_active_destination(&self, node: u32) {
        if let Ok(mut active) = self.active_destinations.lock() {
            active.insert(node);
        }
    }

    fn send_timed(
        &self,
        sender: Option<&LiveMidiSender>,
        node: u32,
        channel: u8,
        message: LiveMidiMessage,
        time_ns: u64,
        delivery_id: u64,
    ) -> bool {
        let Some(sender) = sender else {
            return false;
        };
        if let Ok(mut slot) = self.delivery_rejections.lock() {
            *slot = Some(sender.delivery_rejections());
        }
        let time_ns = self.ordered_delivery_ns(node, channel, time_ns);
        let mut event = TimedLiveMidi {
            time_ns,
            node,
            channel,
            message,
            generation: self.reset.load(Ordering::Acquire),
            delivery_id,
        };
        let mut slot = self
            .route_transaction
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let sent = match slot.as_mut() {
            Some(transaction) => {
                event.generation = transaction.generation;
                match transaction.group.as_mut() {
                    Some(group) => {
                        let staged = !transaction.incomplete && group.push(event);
                        transaction.incomplete |= !staged;
                        staged
                    }
                    None => false,
                }
            }
            None => sender.send(event),
        };
        drop(slot);
        if sent {
            self.mark_active_destination(node);
            true
        } else {
            if let Some(release) = event.release_node() {
                self.record_failed_destination(release);
            }
            false
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_note_route(
        &self,
        port: &Arc<str>,
        time_ns: u64,
        sequence: u64,
        channel: u8,
        note: u8,
        outcome: RoutedMemberOutcome,
    ) {
        let Ok(mut routes) = self.note_on_routes.lock() else {
            return;
        };
        // Keep unread transports bounded if a UI thread stalls.
        if routes.len() >= 4096 {
            let drop = routes.len() - 4095;
            routes.drain(..drop);
        }
        routes.push(NoteOnRouteNotice {
            port: Arc::clone(port),
            time_ns,
            sequence,
            channel,
            note,
            outcome,
        });
    }

    #[cfg(test)]
    fn take_note_route(
        &self,
        port: &Arc<str>,
        time_ns: u64,
        channel: u8,
        note: u8,
    ) -> Option<RoutedMemberOutcome> {
        self.take_note_route_at(port, time_ns, None, channel, note)
    }

    fn take_note_route_at(
        &self,
        port: &Arc<str>,
        time_ns: u64,
        sequence: Option<u64>,
        channel: u8,
        note: u8,
    ) -> Option<RoutedMemberOutcome> {
        let mut routes = self.note_on_routes.lock().ok()?;
        let index = routes.iter().position(|route| {
            route.port.as_ref() == port.as_ref()
                && route.time_ns == time_ns
                && sequence.is_none_or(|sequence| route.sequence == sequence)
                && route.channel == channel
                && route.note == note
        })?;
        Some(routes.remove(index).outcome)
    }

    #[allow(clippy::too_many_arguments)]
    fn record_control_route(
        &self,
        port: &Arc<str>,
        time_ns: u64,
        sequence: u64,
        channel: u8,
        kind: u8,
        controller: u8,
        node: u32,
        effective: u8,
    ) {
        let Ok(mut routes) = self.control_routes.lock() else {
            return;
        };
        if routes.len() >= 4096 {
            let drop = routes.len() - 4095;
            routes.drain(..drop);
        }
        routes.push(ControlRouteNotice {
            port: Arc::clone(port),
            time_ns,
            sequence,
            channel,
            kind,
            controller,
            node,
            effective,
        });
    }

    fn take_control_route_at(
        &self,
        port: &Arc<str>,
        time_ns: u64,
        sequence: Option<u64>,
        channel: u8,
        kind: u8,
        controller: u8,
    ) -> Option<u8> {
        let mut routes = self.control_routes.lock().ok()?;
        let index = routes.iter().position(|route| {
            route.port.as_ref() == port.as_ref()
                && route.time_ns == time_ns
                && sequence.is_none_or(|sequence| route.sequence == sequence)
                && route.channel == channel
                && route.kind == kind
                && route.controller == controller
        })?;
        Some(routes.remove(index).effective)
    }

    #[cfg(test)]
    fn take_control_routes(
        &self,
        port: &Arc<str>,
        time_ns: u64,
        channel: u8,
        kind: u8,
        controller: u8,
    ) -> Vec<(u32, u8)> {
        self.take_control_routes_at(port, time_ns, None, channel, kind, controller)
    }

    fn take_control_routes_at(
        &self,
        port: &Arc<str>,
        time_ns: u64,
        sequence: Option<u64>,
        channel: u8,
        kind: u8,
        controller: u8,
    ) -> Vec<(u32, u8)> {
        let Ok(mut routes) = self.control_routes.lock() else {
            return Vec::new();
        };
        let mut matched = Vec::new();
        let mut index = 0;
        while index < routes.len() {
            let route = &routes[index];
            if route.port.as_ref() == port.as_ref()
                && route.time_ns == time_ns
                && sequence.is_none_or(|sequence| route.sequence == sequence)
                && route.channel == channel
                && route.kind == kind
                && route.controller == controller
            {
                matched.push((route.node, route.effective));
                routes.remove(index);
            } else {
                index += 1;
            }
        }
        matched
    }

    fn clear_note_routes(&self, port: Option<&str>) {
        if let Ok(mut routes) = self.note_on_routes.lock() {
            if let Some(port) = port {
                routes.retain(|route| route.port.as_ref() != port);
            } else {
                routes.clear();
            }
        }
        if let Ok(mut routes) = self.control_routes.lock() {
            if let Some(port) = port {
                routes.retain(|route| route.port.as_ref() != port);
            } else {
                routes.clear();
            }
        }
    }

    fn clear_member_expression(&self) {
        if let Ok(mut book) = self.member_channels.lock() {
            book.forget_edits(|e| !matches!(e.before, MemberField::Controller(..)));
        }
        if let Ok(mut states) = self.member_expression.lock() {
            states.clear();
        }
        // Ordinary destination controller state is independent of the visible
        // selection/route. Keep it so the next owner can still neutralize it.
    }

    fn clear_member_expression_port(&self, port: &str) {
        if let Ok(mut book) = self.member_channels.lock() {
            book.forget_edits(|e| e.key.1.as_ref() == port);
        }
        if let Ok(mut states) = self.member_expression.lock() {
            states.retain(|(_, stored_port, _), _| stored_port.as_ref() != port);
        }
        if let Ok(mut states) = self.member_port_controllers.lock() {
            states.retain(|(_, stored_port, _), _| stored_port.as_ref() != port);
        }
    }

    #[cfg(test)]
    fn test_route_hook(&self, point: &'static str) {
        let Ok(mut slot) = self.route_hook.lock() else {
            return;
        };
        if let Some(hook) = slot.as_mut() {
            hook(point);
        }
    }

    #[cfg(not(test))]
    #[inline]
    fn test_route_hook(&self, _point: &'static str) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MemberExpressionState {
    pitch: u16,
    pressure: u8,
    timbre: u8,
}

impl Default for MemberExpressionState {
    fn default() -> Self {
        Self {
            pitch: 8192,
            pressure: 0,
            timbre: 64,
        }
    }
}

#[derive(Clone, Copy)]
struct MemberChannelEntry {
    token: u64,
    node: u32,
    source: u8,
    effective: u8,
    strong: bool,
    /// Destination ledger changed outside this owner (for example an armed
    /// capture mirror), so the next strong owner must run controller restore
    /// even though the channel binding itself is retained.
    restore_pending: bool,
}

/// Control-side receipt for a restore or a possible node-wide silence.
/// The status remains valid even when another reader drains the notices.
struct MemberDelivery {
    status: daw_engine::live_midi::TakeDeliveryStatus,
    restored_member: Option<(u32, u8)>,
    releases: Vec<u32>,
    member_edit: Option<MemberEdit>,
}

// Only the field changed by this transaction is reversible. An accepted
// pressure update, for example, must not resurrect an earlier rejected bend.
struct MemberEdit {
    key: (u32, Arc<str>, u8),
    before: MemberField,
}

enum MemberField {
    Pitch(u16),
    Pressure(u8),
    Timbre(u8),
    Controller(u8, Option<u8>),
}

impl MemberEdit {
    // Undo in reverse delivery order, then swap surviving edits back in
    // forward order. That also updates each survivor's rollback value.
    fn swap(&mut self, shared: &LiveMidiShared) {
        use std::mem::swap;
        if let MemberField::Controller(cc, previous) = &mut self.before {
            let mut snapshots = shared
                .member_port_controllers
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let snapshot = snapshots.entry(self.key.clone()).or_default();
            *previous = match *previous {
                Some(value) => snapshot.insert(*cc, value),
                None => snapshot.remove(cc),
            };
            return;
        }
        let mut states = shared
            .member_expression
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let state = states.entry(self.key.clone()).or_default();
        match &mut self.before {
            MemberField::Pitch(v) => swap(v, &mut state.pitch),
            MemberField::Pressure(v) => swap(v, &mut state.pressure),
            MemberField::Timbre(v) => swap(v, &mut state.timbre),
            MemberField::Controller(..) => unreachable!(),
        }
    }
}

/// Per-destination live member-channel ownership. Strong entries have at
/// least one held note or sustain obligation; ephemeral entries retain only
/// controller state and can be reclaimed when another group needs a channel.
#[derive(Default)]
struct MemberChannelBook {
    generation: u64,
    entries: Vec<MemberChannelEntry>,
    pending: std::collections::VecDeque<MemberDelivery>,
    rejection_serial: u64,
    registry: std::sync::Weak<daw_engine::live_midi::LiveDeliveryRejections>,
}

impl MemberChannelBook {
    fn sync(&mut self, generation: u64) {
        if self.generation != generation {
            self.generation = generation;
            self.entries.clear();
            self.pending.clear();
        }
    }

    // Before sizing the next route, account for any restores or releases
    // dropped by the callback. A new engine cannot inherit the last one's
    // controller values. Keep known CC keys so even rests are sent explicitly.
    fn reconcile(&mut self, generation: u64, sender: &LiveMidiSender, shared: &LiveMidiShared) {
        self.sync(generation);
        let registry = sender.delivery_rejections();
        if self.registry.as_ptr() != Arc::as_ptr(&registry) {
            self.registry = Arc::downgrade(&registry);
            self.pending.clear();
            for entry in &mut self.entries {
                entry.restore_pending = true;
            }
        }
        self.reconcile_pending(shared);
    }

    fn reconcile_pending(&mut self, shared: &LiveMidiShared) {
        if self.pending.is_empty() {
            return;
        }
        let Some(registry) = self.registry.upgrade() else {
            return;
        };
        // Usually retire just the settled prefix. Only scan past an
        // unresolved future event when a rejection has actually arrived.
        while self
            .pending
            .front()
            .is_some_and(|entry| entry.status.outcome() == Some(true))
        {
            self.pending.pop_front();
        }
        let serial = registry.rejection_serial();
        if serial == self.rejection_serial && !registry.overflowed() {
            return;
        }
        self.rejection_serial = serial;
        for edit in self
            .pending
            .iter_mut()
            .rev()
            .filter_map(|d| d.member_edit.as_mut())
        {
            edit.swap(shared);
        }
        self.pending
            .retain_mut(|delivery| match delivery.status.outcome() {
                Some(false) => {
                    for entry in &mut self.entries {
                        if delivery.restored_member == Some((entry.node, entry.effective))
                            || delivery.releases.contains(&entry.node)
                        {
                            entry.restore_pending = true;
                        }
                    }
                    false
                }
                Some(true) | None => {
                    if let Some(edit) = delivery.member_edit.as_mut() {
                        edit.swap(shared);
                    }
                    // Keep the accepted suffix until the prefix settles.
                    // An earlier event may still be evicted.
                    true
                }
            });
    }

    fn forget_edits(&mut self, matches: impl Fn(&MemberEdit) -> bool) {
        for delivery in &mut self.pending {
            if delivery.member_edit.as_ref().is_some_and(&matches) {
                delivery.member_edit = None;
            }
        }
    }

    fn acquire(
        &mut self,
        generation: u64,
        token: u64,
        node: u32,
        source: u8,
        strong: bool,
    ) -> Option<(u8, bool)> {
        self.sync(generation);
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.token == token && entry.node == node && entry.source == source)
        {
            if strong {
                entry.strong = true;
            }
            return Some((entry.effective, entry.restore_pending));
        }
        let effective = self.free_channel(node, source)?;
        // Evict only an ephemeral owner; its controller state remains in the
        // router and is restored if it plays again.
        self.entries
            .retain(|entry| !(entry.node == node && entry.effective == effective));
        self.entries.push(MemberChannelEntry {
            token,
            node,
            source,
            effective,
            strong,
            restore_pending: false,
        });
        Some((effective, true))
    }

    /// Prefer the source member channel when its owner is only ephemeral;
    /// otherwise use an unowned channel. Capacity is per destination node.
    fn free_channel(&self, node: u32, source: u8) -> Option<u8> {
        let strong_used = |effective: u8| {
            self.entries
                .iter()
                .any(|entry| entry.node == node && entry.effective == effective && entry.strong)
        };
        (1..16)
            .contains(&source)
            .then_some(source)
            .filter(|&effective| !strong_used(effective))
            .or_else(|| (1..16).find(|&candidate| !strong_used(candidate)))
    }

    /// What [`Self::acquire`] would return, without reserving anything.
    fn peek(&mut self, generation: u64, token: u64, node: u32, source: u8) -> Option<(u8, bool)> {
        self.sync(generation);
        self.entries
            .iter()
            .find(|entry| entry.token == token && entry.node == node && entry.source == source)
            .map(|entry| (entry.effective, entry.restore_pending))
            .or_else(|| Some((self.free_channel(node, source)?, true)))
    }

    fn invalidate_destination_controllers(&mut self, node: u32, effective: u8) {
        for entry in &mut self.entries {
            if entry.node == node && entry.effective == effective {
                entry.restore_pending = true;
            }
        }
    }

    fn clear_restore_pending(&mut self, generation: u64, token: u64, node: u32, source: u8) {
        self.sync(generation);
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.token == token && entry.node == node && entry.source == source)
        {
            entry.restore_pending = false;
        }
    }

    fn downgrade(&mut self, generation: u64, token: u64, node: u32, source: u8) {
        self.sync(generation);
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.token == token && entry.node == node && entry.source == source)
        {
            entry.strong = false;
        }
    }

    fn release(&mut self, generation: u64, token: u64, node: u32, source: u8) {
        self.sync(generation);
        self.entries.retain(|entry| {
            !(entry.token == token && entry.node == node && entry.source == source)
        });
    }

    fn entries_for(&mut self, generation: u64, token: u64, source: u8) -> Vec<(u32, u8)> {
        self.sync(generation);
        self.entries
            .iter()
            .filter(|entry| entry.token == token && entry.source == source)
            .map(|entry| (entry.node, entry.effective))
            .collect()
    }

    fn release_source(&mut self, generation: u64, token: u64, source: u8) {
        self.sync(generation);
        self.entries
            .retain(|entry| !(entry.token == token && entry.source == source));
    }
}

/// Destination for each MIDI channel on one port: `(node, track)` or
/// `(NO_MIDI_NODE, 0)`. The UI rebuilds it whenever the selection or track
/// filter changes; the input thread only reads it.
type PortTargets = Arc<Mutex<[(u32, u64); 16]>>;

#[derive(Clone, Copy, Default)]
struct RouterMemberGroup {
    held: u16,
    sustain_down: bool,
}

/// Explicit backend-neutral controller rests expanded for live CC121. VST3
/// ignores an unmapped CC121; these rests reach every mapped parameter that
/// Reset All Controllers must neutralize on master/member channels.
const MASTER_CC121_RESTS: [LiveMidiMessage; 5] = [
    LiveMidiMessage::PitchBend(8192),
    LiveMidiMessage::ControlChange(1, 0),
    LiveMidiMessage::ChannelPressure(0),
    LiveMidiMessage::Sustain(0),
    LiveMidiMessage::ControlChange(11, 127),
];
const MEMBER_CC121_RESTS: [LiveMidiMessage; 6] = [
    LiveMidiMessage::PitchBend(8192),
    LiveMidiMessage::ControlChange(1, 0),
    LiveMidiMessage::ChannelPressure(0),
    LiveMidiMessage::Sustain(0),
    LiveMidiMessage::ControlChange(11, 127),
    LiveMidiMessage::ControlChange(74, 64),
];

/// Routes one port's hardware MIDI on its input thread: notes to the track(s)
/// that accept the port and channel, each NoteOff to the node that holds the
/// note, sustain-off to the node that got sustain-on.
struct LiveMidiRouter {
    shared: LiveMidiShared,
    port: Arc<str>,
    targets: PortTargets,
    /// This port sends notes into tracks (Track flag).
    track_enabled: Arc<AtomicBool>,
    /// Unique reservation identity for this live router.
    token: u64,
    /// Node holding each (channel, note), or `NO_MIDI_NODE`.
    held: Vec<u32>,
    /// Effective playback channel assigned to each held (source channel, note).
    held_effective: Vec<u8>,
    sustain: [u32; 16],
    sustain_effective: [u8; 16],
    /// Per-(destination node, source member channel) expression snapshot and
    /// live obligations. Kept after release so returning owners restore state.
    groups: std::collections::HashMap<(u32, u8), RouterMemberGroup>,
    /// Last `shared.reset` generation this router applied.
    reset_seen: u64,
    /// Effective member channel of the most recent delivered event, fed to
    /// capture history so retrospective playback preserves live ownership.
    last_effective: Option<u8>,
    /// Ordered delivery stamp of the latest routed event.
    last_stamp: Option<RouteStamp>,
}

impl LiveMidiRouter {
    /// A router over the shared default table (tests and the fallback path).
    #[cfg(test)]
    fn new(shared: LiveMidiShared) -> Self {
        let targets = Arc::clone(&shared.targets);
        Self::with_port(
            shared,
            Arc::from(""),
            targets,
            Arc::new(AtomicBool::new(true)),
        )
    }

    fn with_port(
        shared: LiveMidiShared,
        port: Arc<str>,
        targets: PortTargets,
        track_enabled: Arc<AtomicBool>,
    ) -> Self {
        static NEXT_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            shared,
            port,
            targets,
            track_enabled,
            token: NEXT_TOKEN.fetch_add(1, Ordering::Relaxed),
            held: vec![NO_MIDI_NODE; 16 * 128],
            held_effective: vec![0; 16 * 128],
            sustain: [NO_MIDI_NODE; 16],
            sustain_effective: [0; 16],
            groups: std::collections::HashMap::new(),
            reset_seen: 0,
            last_effective: None,
            last_stamp: None,
        }
    }

    fn target(&self, channel: u8) -> Option<(u32, u64)> {
        if !self.track_enabled.load(Ordering::Acquire) {
            return None;
        }
        let target = self.targets.lock().ok()?[usize::from(channel & 15)];
        (target.0 != NO_MIDI_NODE).then_some(target)
    }

    fn member_enabled(&self, channel: u8) -> bool {
        self.shared.mpe_recording.load(Ordering::Acquire) && (1..16).contains(&channel)
    }

    fn member_controller_rest(controller: u8) -> u8 {
        match controller {
            7 => 100,
            10 => 64,
            11 => 127,
            _ => 0,
        }
    }

    /// Controllers that select stateful MIDI protocols or channel modes rather
    /// than scalar continuous values. Snapshot restoration must not replay
    /// bank select, data entry, RPN/NRPN selectors or channel-mode messages:
    /// sending Data Entry 0 with RPN 0 still selected would reprogram pitch-bend
    /// sensitivity as a side effect of ownership reassignment.
    fn is_stateful_member_controller(controller: u8) -> bool {
        matches!(controller, 0 | 6 | 32 | 38 | 96..=101 | 120..=127)
    }

    fn remember_member_controller(
        &self,
        node: u32,
        source: u8,
        effective: u8,
        controller: u8,
        value: u8,
    ) {
        if controller == 74
            || controller == 121
            || controller == 64
            || Self::is_stateful_member_controller(controller)
        {
            return;
        }
        let rest = Self::member_controller_rest(controller);
        if let Ok(mut snapshots) = self.shared.member_port_controllers.lock() {
            let snapshot = snapshots
                .entry((node, Arc::clone(&self.port), source))
                .or_default();
            if value == rest {
                snapshot.remove(&controller);
            } else {
                snapshot.insert(controller, value);
            }
        }
        self.remember_member_channel_controller(node, effective, controller, value);
    }

    /// Keep known controller identities even at their rest value: a later
    /// fenced restoration may have been discarded after the optimistic ledger
    /// update, so every future owner must still emit an explicit rest.
    fn remember_member_channel_controller(
        &self,
        node: u32,
        effective: u8,
        controller: u8,
        value: u8,
    ) {
        if controller == 74
            || controller == 121
            || controller == 64
            || Self::is_stateful_member_controller(controller)
        {
            return;
        }
        if let Ok(mut states) = self.shared.member_channel_controllers.lock() {
            states
                .entry((node, effective))
                .or_default()
                .insert(controller, value);
        }
    }

    fn remember_capture_targets_controller(
        &self,
        controller: u8,
        value: u8,
        effective: u8,
        excluded: Option<u32>,
    ) {
        if controller == 74
            || controller == 121
            || controller == 64
            || Self::is_stateful_member_controller(controller)
        {
            return;
        }
        let targets = self
            .shared
            .capture
            .lock()
            .ok()
            .map(|capture| Arc::clone(&capture.targets))
            .unwrap_or_default();
        if targets.is_empty() {
            return;
        }
        if let Ok(mut states) = self.shared.member_channel_controllers.lock() {
            for &target in targets.iter() {
                if Some(target) == excluded {
                    continue;
                }
                states
                    .entry((target, effective))
                    .or_default()
                    .insert(controller, value);
            }
        }
        let generation = self.shared.reset.load(Ordering::Acquire);
        if let Ok(mut book) = self.shared.member_channels.lock() {
            book.sync(generation);
            for &target in targets.iter() {
                if Some(target) == excluded {
                    continue;
                }
                book.invalidate_destination_controllers(target, effective);
            }
        }
    }

    fn clear_neutralized_member_controllers(
        &self,
        node: u32,
        source: u8,
        effective: u8,
        neutralized: &[u8],
    ) {
        if let Ok(mut snapshots) = self.shared.member_port_controllers.lock() {
            let key = (node, Arc::clone(&self.port), source);
            if let Some(snapshot) = snapshots.get_mut(&key) {
                for controller in neutralized {
                    snapshot.remove(controller);
                }
                if snapshot.is_empty() {
                    snapshots.remove(&key);
                }
            }
        }
        if let Ok(mut states) = self.shared.member_channel_controllers.lock()
            && let Some(state) = states.get_mut(&(node, effective))
        {
            for &controller in neutralized {
                if state.contains_key(&controller) {
                    state.insert(controller, Self::member_controller_rest(controller));
                }
            }
        }
    }

    fn member_state(&self, node: u32, source: u8) -> MemberExpressionState {
        self.shared
            .member_expression
            .lock()
            .ok()
            .and_then(|states| states.get(&(node, Arc::clone(&self.port), source)).copied())
            .unwrap_or_default()
    }

    fn set_member_state(&self, node: u32, source: u8, state: MemberExpressionState) {
        if let Ok(mut states) = self.shared.member_expression.lock() {
            states.insert((node, Arc::clone(&self.port), source), state);
        }
    }

    fn remove_member_state(&self, node: u32, source: u8) {
        if let Ok(mut states) = self.shared.member_expression.lock() {
            states.remove(&(node, Arc::clone(&self.port), source));
        }
    }

    fn acquire_binding(&mut self, node: u32, source: u8, strong: bool) -> Option<(u8, bool)> {
        let generation = self.shared.reset.load(Ordering::Acquire);
        self.shared
            .member_channels
            .lock()
            .ok()?
            .acquire(generation, self.token, node, source, strong)
    }

    fn downgrade_binding(&mut self, node: u32, source: u8) {
        let generation = self.shared.reset.load(Ordering::Acquire);
        if let Ok(mut book) = self.shared.member_channels.lock() {
            book.downgrade(generation, self.token, node, source);
        }
    }

    fn release_binding(&mut self, node: u32, source: u8) {
        let generation = self.shared.reset.load(Ordering::Acquire);
        if let Ok(mut book) = self.shared.member_channels.lock() {
            book.release(generation, self.token, node, source);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn send_restore_message(
        &self,
        sender: Option<&LiveMidiSender>,
        node: u32,
        source: u8,
        effective: u8,
        message: daw_engine::live_plugin::LiveMidiMessage,
        time_ns: u64,
        sequence: u64,
        ordered: bool,
    ) -> bool {
        if !self.shared.send_timed(
            sender,
            node,
            effective,
            message,
            time_ns,
            sequence.saturating_add(1),
        ) {
            return false;
        }
        if self.track_enabled.load(Ordering::Acquire) {
            let capture_sequence = self.shared.next_capture_sequence();
            if let Ok(mut capture) = self.shared.capture.lock() {
                capture.feed_synthetic(
                    message,
                    time_ns,
                    sender,
                    Arc::clone(&self.port),
                    source,
                    effective,
                    node,
                    capture_sequence,
                    true,
                    sequence.saturating_add(1),
                );
            }
            if let daw_engine::live_plugin::LiveMidiMessage::ControlChange(controller, value) =
                message
                && (1..16).contains(&effective)
            {
                self.remember_capture_targets_controller(controller, value, effective, Some(node));
            }
        }
        if ordered {
            self.shared.stage_ordered_restore(SyntheticRestoreNotice {
                stamp: RouteStamp {
                    delivery_ns: time_ns,
                    sequence,
                },
                port: Arc::clone(&self.port),
                source_channel: source,
                effective,
                node,
                message,
            });
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn send_restore(
        &self,
        state: MemberExpressionState,
        node: u32,
        source: u8,
        effective: u8,
        time_ns: u64,
        sender: Option<&LiveMidiSender>,
        sequence: u64,
        ordered: bool,
    ) -> bool {
        let send = |message| {
            self.send_restore_message(
                sender, node, source, effective, message, time_ns, sequence, ordered,
            )
        };
        let controllers = self.restore_controllers(node, source, effective);
        // The route is rejected as a whole. Conservatively remember every
        // controller it would have restored, so a later owner still emits an
        // explicit value. A known entry keeps what the channel really holds.
        let remember_unsent = |controllers: &[(u8, u8)]| {
            if let Ok(mut states) = self.shared.member_channel_controllers.lock() {
                let channel = states.entry((node, effective)).or_default();
                for &(controller, _) in controllers {
                    channel
                        .entry(controller)
                        .or_insert_with(|| Self::member_controller_rest(controller));
                }
            }
        };
        if !send(LiveMidiMessage::PitchBend(state.pitch)) {
            remember_unsent(&controllers);
            return false;
        }
        self.shared.test_route_hook("restore_after_first");
        if !send(LiveMidiMessage::ChannelPressure(state.pressure))
            || !send(LiveMidiMessage::ControlChange(74, state.timbre))
        {
            remember_unsent(&controllers);
            return false;
        }
        for (index, &(controller, value)) in controllers.iter().enumerate() {
            if !send(LiveMidiMessage::ControlChange(controller, value)) {
                remember_unsent(&controllers[index..]);
                return false;
            }
            // Update the destination ledger with each staged controller: once
            // the route is published this channel holds that value.
            if let Ok(mut states) = self.shared.member_channel_controllers.lock() {
                states
                    .entry((node, effective))
                    .or_default()
                    .insert(controller, value);
            }
        }
        let generation = self.shared.reset.load(Ordering::Acquire);
        if let Ok(mut book) = self.shared.member_channels.lock() {
            book.clear_restore_pending(generation, self.token, node, source);
        }
        if let Ok(mut slot) = self.shared.route_transaction.lock()
            && let Some(transaction) = slot.as_mut()
        {
            transaction.restored_member = Some((node, effective));
        }
        true
    }

    /// Ordinary controllers a restoration of `source` on `effective` sends
    /// after pitch bend, pressure and timbre, with their desired values.
    fn restore_controllers(&self, node: u32, source: u8, effective: u8) -> Vec<(u8, u8)> {
        let owner = self
            .shared
            .member_port_controllers
            .lock()
            .ok()
            .and_then(|states| states.get(&(node, Arc::clone(&self.port), source)).cloned())
            .unwrap_or_default();
        let current = self
            .shared
            .member_channel_controllers
            .lock()
            .ok()
            .and_then(|states| states.get(&(node, effective)).cloned())
            .unwrap_or_default();
        let keys: std::collections::BTreeSet<u8> = owner
            .keys()
            .copied()
            .chain(current.keys().copied())
            .filter(|controller| !Self::is_stateful_member_controller(*controller))
            .collect();
        let mut controllers = Vec::new();
        for controller in keys {
            let rest = Self::member_controller_rest(controller);
            let desired = owner.get(&controller).copied().unwrap_or(rest);
            // Always emit the controller's desired value (including rest):
            // the optimistic destination ledger cannot know whether an earlier
            // queued restoration survived a recovery fence.
            controllers.push((controller, desired));
        }
        controllers
    }

    /// Messages for one event on a member channel: the event itself, after a
    /// restoration if its binding is new. Zero when no channel is free.
    fn member_len(&self, node: u32, source: u8) -> usize {
        let generation = self.shared.reset.load(Ordering::Acquire);
        let binding = self
            .shared
            .member_channels
            .lock()
            .ok()
            .and_then(|mut book| book.peek(generation, self.token, node, source));
        match binding {
            Some((effective, true)) => {
                3 + self.restore_controllers(node, source, effective).len() + 1
            }
            Some((_, false)) => 1,
            None => 0,
        }
    }

    /// How many engine messages [`Self::send`] produces for `event`, so room
    /// for all of them is reserved before the first one. Keep the two in step:
    /// too high a count rejects a route that fits, too low a count makes a
    /// full queue discard the finished route (see `RouteTransaction`).
    fn route_len(&self, event: MidiInputEvent) -> usize {
        let held =
            |channel: u8, note: u8| usize::from(channel & 15) * 128 + usize::from(note & 127);
        match event {
            MidiInputEvent::NoteOn { channel, note, .. } => {
                let Some((node, _)) = self.target(channel) else {
                    return 0;
                };
                let retrigger = usize::from(self.held[held(channel, note)] != NO_MIDI_NODE);
                retrigger
                    + if self.member_enabled(channel) {
                        self.member_len(node, channel)
                    } else {
                        1
                    }
            }
            MidiInputEvent::NoteOff { channel, note }
            | MidiInputEvent::PolyPressure { channel, note, .. } => {
                usize::from(self.held[held(channel, note)] != NO_MIDI_NODE)
            }
            MidiInputEvent::AllNotesOff { channel } => {
                let index = usize::from(channel & 15);
                let mut targets: Vec<(u32, u8)> = Vec::new();
                if self.sustain[index] != NO_MIDI_NODE {
                    targets.push((self.sustain[index], self.sustain_effective[index]));
                }
                let mut len = 0;
                for note in 0..128 {
                    let slot = held(channel, note);
                    if self.held[slot] == NO_MIDI_NODE {
                        continue;
                    }
                    len += 1;
                    let target = (self.held[slot], self.held_effective[slot]);
                    if !targets.contains(&target) {
                        targets.push(target);
                    }
                }
                if self.member_enabled(channel) {
                    let generation = self.shared.reset.load(Ordering::Acquire);
                    if let Ok(mut book) = self.shared.member_channels.lock() {
                        for (node, effective) in book.entries_for(generation, self.token, channel) {
                            if !targets.iter().any(|&(target, _)| target == node) {
                                targets.push((node, effective));
                            }
                        }
                    }
                    if let Ok(states) = self.shared.member_channel_controllers.lock() {
                        len += targets
                            .iter()
                            .filter_map(|target| states.get(target))
                            .flatten()
                            .filter(|&(&controller, &value)| {
                                value != Self::member_controller_rest(controller)
                            })
                            .count();
                    }
                }
                len + targets.len()
            }
            MidiInputEvent::ControlChange {
                channel,
                controller: 121,
                ..
            } => {
                let member = self.member_enabled(channel);
                let index = usize::from(channel & 15);
                let generation = self.shared.reset.load(Ordering::Acquire);
                let mut destinations: Vec<(u32, u8)> = Vec::new();
                let mut add = |node: u32, effective: u8| {
                    let effective = if member && (1..16).contains(&effective) {
                        effective
                    } else {
                        channel
                    };
                    if node != NO_MIDI_NODE && !destinations.contains(&(node, effective)) {
                        destinations.push((node, effective));
                    }
                };
                let target = self.target(channel);
                if member {
                    if let Ok(mut book) = self.shared.member_channels.lock() {
                        if let Some((node, _)) = target
                            && let Some((effective, _)) =
                                book.peek(generation, self.token, node, channel)
                        {
                            add(node, effective);
                        }
                        for (node, effective) in book.entries_for(generation, self.token, channel) {
                            add(node, effective);
                        }
                    }
                } else if let Some((node, _)) = target {
                    add(node, channel);
                }
                add(self.sustain[index], self.sustain_effective[index]);
                for note in 0..128 {
                    let slot = held(channel, note);
                    add(self.held[slot], self.held_effective[slot]);
                }
                let rests = if member {
                    MEMBER_CC121_RESTS.len()
                } else {
                    MASTER_CC121_RESTS.len()
                };
                destinations.len() * (rests + 1)
            }
            // A pedal that is already down goes to the node holding it.
            MidiInputEvent::Sustain { channel, .. }
                if self.sustain[usize::from(channel & 15)] != NO_MIDI_NODE =>
            {
                1
            }
            MidiInputEvent::Sustain { channel, .. }
            | MidiInputEvent::PitchBend { channel, .. }
            | MidiInputEvent::ChannelPressure { channel, .. }
            | MidiInputEvent::ControlChange { channel, .. } => match self.target(channel) {
                Some((node, _)) if self.member_enabled(channel) => self.member_len(node, channel),
                Some(_) => 1,
                None => 0,
            },
            MidiInputEvent::ProgramChange { .. } => 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn deliver_member_controller(
        &mut self,
        node: u32,
        source: u8,
        message: LiveMidiMessage,
        state_update: Option<MemberExpressionState>,
        time_ns: u64,
        sender: Option<&LiveMidiSender>,
        sequence: u64,
        ordered: bool,
    ) -> Option<(bool, u8)> {
        let strong = self
            .groups
            .get(&(node, source))
            .is_some_and(|group| group.held > 0 || group.sustain_down);
        let (effective, new_binding) = self.acquire_binding(node, source, strong)?;
        let state = self.member_state(node, source);
        let mut delivered = true;
        if new_binding {
            delivered = self.send_restore(
                state, node, source, effective, time_ns, sender, sequence, ordered,
            );
        }
        if delivered {
            delivered = self.shared.send_timed(
                sender,
                node,
                effective,
                message,
                time_ns,
                sequence.saturating_add(1),
            );
            if delivered {
                self.shared.record_route_destination(
                    node,
                    (1..16).contains(&effective).then_some(effective),
                );
            }
        }
        if delivered {
            let key = (node, Arc::clone(&self.port), source);
            let before = match message {
                LiveMidiMessage::PitchBend(_) => Some(MemberField::Pitch(state.pitch)),
                LiveMidiMessage::ChannelPressure(_) => Some(MemberField::Pressure(state.pressure)),
                LiveMidiMessage::ControlChange(74, _) => Some(MemberField::Timbre(state.timbre)),
                LiveMidiMessage::ControlChange(cc, _)
                    if cc != 64 && !Self::is_stateful_member_controller(cc) =>
                {
                    let value = self
                        .shared
                        .member_port_controllers
                        .lock()
                        .ok()
                        .and_then(|states| states.get(&key)?.get(&cc).copied());
                    Some(MemberField::Controller(cc, value))
                }
                _ => None,
            };
            if let Some(before) = before
                && let Ok(mut slot) = self.shared.route_transaction.lock()
                && let Some(transaction) = slot.as_mut()
            {
                transaction.member_edit = Some(MemberEdit { key, before });
            }
            if let Some(updated) = state_update {
                self.set_member_state(node, source, updated);
            }
        }
        if !delivered {
            self.rollback_binding_if_idle(node, source, new_binding);
        }
        Some((delivered, effective))
    }

    fn rollback_binding_if_idle(&mut self, node: u32, source: u8, new_binding: bool) {
        let obligation = self
            .groups
            .get(&(node, source))
            .is_some_and(|group| group.held > 0 || group.sustain_down);
        if !obligation {
            if new_binding {
                self.release_binding(node, source);
            } else {
                self.downgrade_binding(node, source);
            }
        }
    }

    fn clear_reset_obligations(&mut self, node: u32, source: u8) {
        let index = usize::from(source & 15);
        if self.sustain[index] == node {
            self.sustain[index] = NO_MIDI_NODE;
            self.sustain_effective[index] = 0;
        }
        let idle = if let Some(group) = self.groups.get_mut(&(node, source)) {
            group.sustain_down = false;
            group.held == 0
        } else {
            true
        };
        if idle {
            self.groups.remove(&(node, source));
            self.release_binding(node, source);
        }
    }

    fn decrement_group(&mut self, node: u32, source: u8) {
        let Some(group) = self.groups.get_mut(&(node, source)) else {
            return;
        };
        group.held = group.held.saturating_sub(1);
        if group.held == 0 && !group.sustain_down {
            self.downgrade_binding(node, source);
        }
    }

    fn reset_group_after_panic(&mut self, node: u32, source: u8) {
        self.remove_member_state(node, source);
        if let Some(group) = self.groups.get_mut(&(node, source)) {
            group.held = 0;
            group.sustain_down = false;
            self.release_binding(node, source);
        }
    }

    #[cfg(test)]
    fn route(&mut self, event: MidiInputEvent, time_ns: u64) -> RoutedMidi {
        let route_lock = Arc::clone(&self.shared.route_lock);
        let _route = route_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.route_locked(event, time_ns, false)
    }

    fn route_ordered(&mut self, event: MidiInputEvent, time_ns: u64) -> bool {
        let route_lock = Arc::clone(&self.shared.route_lock);
        let _route = route_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let routed = self.route_locked(event, time_ns, true);
        let stamp = self.last_stamp.unwrap_or(RouteStamp {
            delivery_ns: time_ns,
            sequence: 0,
        });
        self.shared.push_ordered_route(stamp, routed)
    }

    fn route_locked(&mut self, event: MidiInputEvent, time_ns: u64, ordered: bool) -> RoutedMidi {
        self.shared.test_route_hook("route_locked");
        let stamp = self.shared.begin_route_stamp(time_ns);
        self.last_stamp = Some(stamp);
        // Carry the ordered delivery timestamp through monitoring, capture
        // history and engine delivery, not only to the engine queue.
        let time_ns = stamp.delivery_ns;
        let _ = self.shared.take_route_destinations();
        let generation = self.shared.reset.load(Ordering::Acquire);
        if generation != self.reset_seen {
            self.reset_seen = generation;
            self.held.fill(NO_MIDI_NODE);
            self.held_effective.fill(0);
            self.sustain.fill(NO_MIDI_NODE);
            self.sustain_effective.fill(0);
            self.groups.clear();
        }
        let sender = self.shared.sender.lock().ok().and_then(|slot| slot.clone());
        self.last_effective = None;
        if let Some(sender) = &sender {
            // A future event can pin the oldest receipt across many ring
            // drains. Apply backpressure before staging any member state.
            // The normal ring-full path still recovers lost releases only.
            let journal_room = self.shared.member_channels.lock().is_ok_and(|mut book| {
                book.reconcile(generation, sender, &self.shared);
                book.pending.len() < TAKE_EDIT_LIMIT
            });
            // All-or-nothing: a retrigger or restoration that does not fit
            // must not leave its first messages in the engine queue.
            self.shared.begin_route_transaction(
                sender,
                journal_room.then(|| self.route_len(event)),
                generation,
            );
        }
        let (mut routed, rejected) =
            self.send(event, time_ns, sender.as_ref(), stamp.sequence, ordered);
        if sender.is_some()
            && !self
                .shared
                .finish_route_transaction(stamp.sequence.saturating_add(1))
        {
            routed.delivered = false;
            self.last_effective = None;
            let _ = self.shared.take_route_destinations();
        }
        let mut capture_nodes = self.shared.take_route_destinations();
        let no_engine_sender = sender.is_none();
        if capture_nodes.is_empty()
            && (routed.delivered || no_engine_sender)
            && let Some(node) = routed.node
        {
            capture_nodes.push((node, None));
        }
        let mut captured = false;
        if !rejected
            && (routed.delivered || no_engine_sender || !capture_nodes.is_empty())
            && self.track_enabled.load(Ordering::Acquire)
            && let Ok(mut capture) = self.shared.capture.lock()
        {
            let capture_sequence = self.shared.next_capture_sequence();
            capture.feed(
                event,
                stamp.delivery_ns,
                sender.as_ref(),
                Arc::clone(&self.port),
                self.last_effective,
                capture_sequence,
                Arc::from(capture_nodes),
                stamp.sequence.saturating_add(1),
            );
            captured = true;
        }
        if captured
            && let MidiInputEvent::ControlChange {
                channel,
                controller,
                value,
            } = event
            && self.member_enabled(channel)
            && routed.delivered
            && let Some(effective) = self.last_effective
        {
            self.remember_capture_targets_controller(controller, value, effective, routed.node);
        }
        routed
    }

    fn send(
        &mut self,
        event: MidiInputEvent,
        time_ns: u64,
        sender: Option<&LiveMidiSender>,
        sequence: u64,
        ordered: bool,
    ) -> (RoutedMidi, bool) {
        let shared = self.shared.clone();
        let send = |node: u32, channel: u8, message: LiveMidiMessage| {
            let delivered = shared.send_timed(
                sender,
                node,
                channel,
                message,
                time_ns,
                sequence.saturating_add(1),
            );
            if delivered {
                shared
                    .record_route_destination(node, (1..16).contains(&channel).then_some(channel));
            }
            delivered
        };
        let port = Arc::clone(&self.port);
        let routed = |node: Option<u32>, delivered: bool| RoutedMidi {
            port: Arc::clone(&port),
            event,
            time_ns,
            node,
            delivered,
            retrigger_release: None,
            delivery_id: sequence.saturating_add(1),
        };
        let slot =
            |channel: u8, note: u8| usize::from(channel & 15) * 128 + usize::from(note & 127);
        match event {
            MidiInputEvent::NoteOn {
                channel,
                note,
                velocity,
            } => {
                let Some((node, _)) = self.target(channel) else {
                    return (routed(None, false), false);
                };
                let index = slot(channel, note);
                let old_node = std::mem::replace(&mut self.held[index], NO_MIDI_NODE);
                let old_effective = std::mem::replace(&mut self.held_effective[index], 0);
                let was_held = old_node != NO_MIDI_NODE;
                let routed = |node, delivered| RoutedMidi {
                    retrigger_release: was_held.then_some(old_node),
                    ..routed(node, delivered)
                };
                let member = self.member_enabled(channel);
                let same_group = was_held
                    && old_node == node
                    && member
                    && self
                        .groups
                        .get(&(node, channel))
                        .is_some_and(|group| group.held > 0);
                if was_held {
                    let cleanup_delivered = shared.send_timed(
                        sender,
                        old_node,
                        old_effective,
                        LiveMidiMessage::NoteOff(note),
                        time_ns,
                        sequence.saturating_add(1),
                    );
                    if cleanup_delivered && self.track_enabled.load(Ordering::Acquire) {
                        let capture_sequence = shared.next_capture_sequence();
                        if let Ok(mut capture) = shared.capture.lock() {
                            capture.feed_synthetic(
                                LiveMidiMessage::NoteOff(note),
                                time_ns,
                                sender,
                                Arc::clone(&self.port),
                                channel,
                                old_effective,
                                old_node,
                                capture_sequence,
                                false,
                                sequence.saturating_add(1),
                            );
                        }
                    }
                    if member && !same_group {
                        self.decrement_group(old_node, channel);
                    }
                }
                let effective = if member {
                    let Some((effective, new_binding)) = self.acquire_binding(node, channel, true)
                    else {
                        self.shared.record_note_route(
                            &self.port,
                            time_ns,
                            sequence,
                            channel,
                            note,
                            RoutedMemberOutcome::Rejected,
                        );
                        if same_group {
                            self.decrement_group(node, channel);
                        }
                        return (routed(None, false), true);
                    };
                    let state = self.member_state(node, channel);
                    let mut delivered = true;
                    if new_binding {
                        delivered = self.send_restore(
                            state, node, channel, effective, time_ns, sender, sequence, ordered,
                        );
                    }
                    if delivered {
                        delivered = send(node, effective, LiveMidiMessage::NoteOn(note, velocity));
                    }
                    if delivered {
                        if !same_group {
                            self.groups.entry((node, channel)).or_default().held = self
                                .groups
                                .get(&(node, channel))
                                .map_or(1, |group| group.held.saturating_add(1));
                        }
                        self.held[index] = node;
                        self.held_effective[index] = effective;
                        self.shared.record_note_route(
                            &self.port,
                            time_ns,
                            sequence,
                            channel,
                            note,
                            RoutedMemberOutcome::Channel(effective),
                        );
                        self.last_effective = Some(effective);
                        return (routed(Some(node), true), false);
                    }
                    // Delivery failed: never retain a reservation for a note
                    // the engine did not receive, including a genuinely new
                    // owner with no group entry yet.
                    if same_group {
                        self.decrement_group(node, channel);
                    }
                    self.rollback_binding_if_idle(node, channel, new_binding);
                    return (routed(Some(node), false), false);
                } else {
                    channel
                };
                let delivered = send(node, effective, LiveMidiMessage::NoteOn(note, velocity));
                if delivered {
                    self.held[index] = node;
                    self.held_effective[index] = effective;
                }
                (routed(Some(node), delivered), false)
            }
            MidiInputEvent::NoteOff { channel, note } => {
                let index = slot(channel, note);
                let old = std::mem::replace(&mut self.held[index], NO_MIDI_NODE);
                let effective = std::mem::replace(&mut self.held_effective[index], 0);
                if old == NO_MIDI_NODE {
                    return (routed(None, false), false);
                }
                if self.member_enabled(channel) {
                    self.decrement_group(old, channel);
                }
                self.shared.test_route_hook("noteoff_before_send");
                let delivered = send(old, effective, LiveMidiMessage::NoteOff(note));
                if delivered && channel > 0 {
                    self.last_effective = Some(effective);
                }
                (routed(Some(old), delivered), false)
            }
            MidiInputEvent::AllNotesOff { channel } => {
                let mut targets: Vec<(u32, u8)> = Vec::new();
                let sustain_index = usize::from(channel & 15);
                let sustain = std::mem::replace(&mut self.sustain[sustain_index], NO_MIDI_NODE);
                let sustain_effective =
                    std::mem::replace(&mut self.sustain_effective[sustain_index], 0);
                if sustain != NO_MIDI_NODE {
                    targets.push((sustain, sustain_effective));
                }
                let member = self.member_enabled(channel);
                let mut delivered = true;
                let mut failed_node = None;
                for note in 0..128 {
                    let index = slot(channel, note);
                    let old = std::mem::replace(&mut self.held[index], NO_MIDI_NODE);
                    let effective = std::mem::replace(&mut self.held_effective[index], 0);
                    if old != NO_MIDI_NODE {
                        if !send(old, effective, LiveMidiMessage::NoteOff(note)) {
                            delivered = false;
                            failed_node.get_or_insert(old);
                        }
                        if member && let Some(group) = self.groups.get_mut(&(old, channel)) {
                            group.held = group.held.saturating_sub(1);
                        }
                        if !targets.contains(&(old, effective)) {
                            targets.push((old, effective));
                        }
                    }
                }
                if member {
                    let generation = self.shared.reset.load(Ordering::Acquire);
                    let mut nodes: Vec<u32> = self
                        .groups
                        .keys()
                        .filter(|(_, source)| *source == channel)
                        .map(|(node, _)| *node)
                        .collect();
                    let owned = self
                        .shared
                        .member_channels
                        .lock()
                        .ok()
                        .map(|mut book| {
                            let owned = book.entries_for(generation, self.token, channel);
                            book.forget_edits(|e| e.key.1 == self.port && e.key.2 == channel);
                            book.release_source(generation, self.token, channel);
                            owned
                        })
                        .unwrap_or_default();
                    for &(node, _) in &targets {
                        nodes.push(node);
                    }
                    for &(node, effective) in &owned {
                        if !targets.iter().any(|&(target, _)| target == node) {
                            targets.push((node, effective));
                        }
                        nodes.push(node);
                    }
                    nodes.sort_unstable();
                    nodes.dedup();
                    for node in nodes {
                        self.reset_group_after_panic(node, channel);
                    }
                    if let Ok(mut states) = self.shared.member_expression.lock() {
                        states.retain(|(_, port, source), _| {
                            port.as_ref() != self.port.as_ref() || *source != channel
                        });
                    }
                }
                self.shared.test_route_hook("panic_before_send");
                let member_targets: Vec<(u32, u8)> =
                    if member { targets.clone() } else { Vec::new() };
                let mut controller_rests: Vec<Vec<(u8, u8)>> =
                    vec![Vec::new(); member_targets.len()];
                if member && let Ok(states) = self.shared.member_channel_controllers.lock() {
                    for (index, &(node, effective)) in member_targets.iter().enumerate() {
                        if let Some(current) = states.get(&(node, effective)) {
                            for (&controller, &value) in current {
                                let rest = Self::member_controller_rest(controller);
                                if rest != value {
                                    controller_rests[index].push((controller, rest));
                                }
                            }
                        }
                    }
                }
                let sends: &[(u32, u8)] = if member { &member_targets } else { &targets };
                let mut panic_ok = Vec::with_capacity(sends.len());
                for &(node, effective) in sends {
                    let sent = send(node, effective, LiveMidiMessage::ChannelPanic);
                    delivered &= sent;
                    panic_ok.push(sent);
                    if !sent {
                        failed_node.get_or_insert(node);
                    }
                }
                let mut rests_ok = vec![true; member_targets.len()];
                for (index, &(node, effective)) in member_targets.iter().enumerate() {
                    for &(controller, rest) in &controller_rests[index] {
                        let sent = send(
                            node,
                            effective,
                            LiveMidiMessage::ControlChange(controller, rest),
                        );
                        if !sent {
                            delivered = false;
                            rests_ok[index] = false;
                            failed_node.get_or_insert(node);
                        }
                    }
                }
                if member {
                    if let Ok(mut snapshots) = self.shared.member_port_controllers.lock() {
                        for &(node, _) in &member_targets {
                            snapshots.remove(&(node, Arc::clone(&self.port), channel));
                        }
                    }
                    if let Ok(mut states) = self.shared.member_channel_controllers.lock() {
                        for (index, &(node, effective)) in member_targets.iter().enumerate() {
                            if panic_ok.get(index).copied().unwrap_or(false)
                                && rests_ok[index]
                                && let Some(state) = states.get_mut(&(node, effective))
                            {
                                for (&controller, value) in state.iter_mut() {
                                    *value = Self::member_controller_rest(controller);
                                }
                            }
                        }
                    }
                    let mut recorded = Vec::new();
                    for &(node, effective) in &member_targets {
                        if recorded.contains(&(node, effective)) {
                            continue;
                        }
                        recorded.push((node, effective));
                        self.shared.record_control_route(
                            &self.port, time_ns, sequence, channel, 2, 0, node, effective,
                        );
                    }
                }
                (routed(failed_node, delivered), false)
            }
            MidiInputEvent::Sustain { channel, value } => {
                let index = usize::from(channel & 15);
                if channel > 0 && self.member_enabled(channel) {
                    if value >= 64 {
                        if self.sustain[index] != NO_MIDI_NODE {
                            let node = self.sustain[index];
                            let effective = self.sustain_effective[index];
                            let delivered = send(node, effective, LiveMidiMessage::Sustain(value));
                            if delivered {
                                self.last_effective = Some(effective);
                                self.shared.record_control_route(
                                    &self.port, time_ns, sequence, channel, 0, 64, node, effective,
                                );
                            }
                            return (routed(Some(node), delivered), false);
                        }
                        let Some((node, _)) = self.target(channel) else {
                            return (routed(None, false), false);
                        };
                        let Some((effective, new_binding)) =
                            self.acquire_binding(node, channel, true)
                        else {
                            return (routed(None, false), true);
                        };
                        let state = self.member_state(node, channel);
                        let mut delivered = true;
                        if new_binding {
                            delivered = self.send_restore(
                                state, node, channel, effective, time_ns, sender, sequence, ordered,
                            );
                        }
                        if delivered {
                            delivered = send(node, effective, LiveMidiMessage::Sustain(value));
                        }
                        if delivered {
                            let group = self.groups.entry((node, channel)).or_default();
                            group.sustain_down = true;
                            self.sustain[index] = node;
                            self.sustain_effective[index] = effective;
                            self.last_effective = Some(effective);
                            self.shared.record_control_route(
                                &self.port, time_ns, sequence, channel, 0, 64, node, effective,
                            );
                        } else {
                            self.rollback_binding_if_idle(node, channel, new_binding);
                        }
                        return (routed(Some(node), delivered), false);
                    }
                    if self.sustain[index] != NO_MIDI_NODE {
                        let node = self.sustain[index];
                        let effective = self.sustain_effective[index];
                        let delivered = send(node, effective, LiveMidiMessage::Sustain(value));
                        if delivered {
                            self.sustain[index] = NO_MIDI_NODE;
                            self.sustain_effective[index] = 0;
                            self.last_effective = Some(effective);
                            self.shared.record_control_route(
                                &self.port, time_ns, sequence, channel, 0, 64, node, effective,
                            );
                            let idle = if let Some(group) = self.groups.get_mut(&(node, channel)) {
                                group.sustain_down = false;
                                group.held == 0
                            } else {
                                true
                            };
                            if idle {
                                self.groups.remove(&(node, channel));
                                self.release_binding(node, channel);
                            }
                        }
                        return (routed(Some(node), delivered), false);
                    }
                    let Some((node, _)) = self.target(channel) else {
                        return (routed(None, false), false);
                    };
                    let Some((delivered, effective)) = self.deliver_member_controller(
                        node,
                        channel,
                        LiveMidiMessage::Sustain(value),
                        None,
                        time_ns,
                        sender,
                        sequence,
                        ordered,
                    ) else {
                        return (routed(None, false), true);
                    };
                    if delivered {
                        self.last_effective = Some(effective);
                        self.shared.record_control_route(
                            &self.port, time_ns, sequence, channel, 0, 64, node, effective,
                        );
                    }
                    return (routed(Some(node), delivered), false);
                }
                let node = Some(self.sustain[index])
                    .filter(|node| *node != NO_MIDI_NODE)
                    .or_else(|| self.target(channel).map(|(node, _)| node));
                let Some(node) = node else {
                    return (routed(None, false), false);
                };
                let effective = channel;
                let delivered = send(node, effective, LiveMidiMessage::Sustain(value));
                if delivered && value >= 64 {
                    self.sustain[index] = node;
                    self.sustain_effective[index] = effective;
                } else {
                    self.sustain[index] = NO_MIDI_NODE;
                    self.sustain_effective[index] = 0;
                }
                (routed(Some(node), delivered), false)
            }
            MidiInputEvent::PitchBend { channel, value } => {
                let Some((node, _)) = self.target(channel) else {
                    return (routed(None, false), false);
                };
                if self.member_enabled(channel) {
                    let state = MemberExpressionState {
                        pitch: value.min(16_383),
                        ..self.member_state(node, channel)
                    };
                    let Some((delivered, effective)) = self.deliver_member_controller(
                        node,
                        channel,
                        LiveMidiMessage::PitchBend(value),
                        Some(state),
                        time_ns,
                        sender,
                        sequence,
                        ordered,
                    ) else {
                        return (routed(None, false), true);
                    };
                    if delivered {
                        self.last_effective = Some(effective);
                    }
                    return (routed(Some(node), delivered), false);
                }
                let delivered = send(node, channel, LiveMidiMessage::PitchBend(value));
                (routed(Some(node), delivered), false)
            }
            MidiInputEvent::PolyPressure {
                channel,
                note,
                value,
            } => {
                let index = slot(channel, note);
                let owner = self.held[index];
                if owner == NO_MIDI_NODE {
                    return (routed(None, false), false);
                }
                let effective = self.held_effective[index];
                let delivered = send(owner, effective, LiveMidiMessage::PolyPressure(note, value));
                if delivered && channel > 0 {
                    self.last_effective = Some(effective);
                }
                (routed(Some(owner), delivered), false)
            }
            MidiInputEvent::ChannelPressure { channel, value } => {
                let Some((node, _)) = self.target(channel) else {
                    return (routed(None, false), false);
                };
                if self.member_enabled(channel) {
                    let state = MemberExpressionState {
                        pressure: value.min(127),
                        ..self.member_state(node, channel)
                    };
                    let Some((delivered, effective)) = self.deliver_member_controller(
                        node,
                        channel,
                        LiveMidiMessage::ChannelPressure(value),
                        Some(state),
                        time_ns,
                        sender,
                        sequence,
                        ordered,
                    ) else {
                        return (routed(None, false), true);
                    };
                    if delivered {
                        self.last_effective = Some(effective);
                    }
                    return (routed(Some(node), delivered), false);
                }
                let delivered = send(node, channel, LiveMidiMessage::ChannelPressure(value));
                (routed(Some(node), delivered), false)
            }
            MidiInputEvent::ControlChange {
                channel,
                controller: 121,
                ..
            } => {
                let member = self.member_enabled(channel);
                let index = usize::from(channel & 15);
                let mut destinations: Vec<(u32, u8)> = Vec::new();
                let add_destination =
                    |destinations: &mut Vec<(u32, u8)>, node: u32, effective: u8| {
                        let effective = if member {
                            effective.clamp(1, 15)
                        } else {
                            channel
                        };
                        if node != NO_MIDI_NODE && !destinations.contains(&(node, effective)) {
                            destinations.push((node, effective));
                        }
                    };
                let mut current_new_binding: Option<(u32, bool)> = None;
                let mut primary_effective = None;
                if let Some((node, _)) = self.target(channel) {
                    if member {
                        let strong = self
                            .groups
                            .get(&(node, channel))
                            .is_some_and(|group| group.held > 0 || group.sustain_down)
                            || self.sustain[index] == node;
                        if let Some((effective, new_binding)) =
                            self.acquire_binding(node, channel, strong)
                        {
                            add_destination(&mut destinations, node, effective);
                            primary_effective = Some(effective);
                            current_new_binding = Some((node, new_binding));
                        }
                    } else {
                        add_destination(&mut destinations, node, channel);
                    }
                }
                if self.sustain[index] != NO_MIDI_NODE {
                    let node = self.sustain[index];
                    let effective = self.sustain_effective[index];
                    add_destination(
                        &mut destinations,
                        node,
                        if effective == 0 { channel } else { effective },
                    );
                }
                if member {
                    let generation = self.shared.reset.load(Ordering::Acquire);
                    if let Ok(mut book) = self.shared.member_channels.lock() {
                        for (node, effective) in book.entries_for(generation, self.token, channel) {
                            add_destination(&mut destinations, node, effective);
                        }
                    }
                }
                for note in 0..128u32 {
                    let slot = usize::from(channel & 15) * 128 + note as usize;
                    let node = self.held[slot];
                    if node != NO_MIDI_NODE {
                        let effective = self.held_effective[slot];
                        add_destination(
                            &mut destinations,
                            node,
                            if member && (1..16).contains(&effective) {
                                effective
                            } else {
                                channel
                            },
                        );
                    }
                }
                if destinations.is_empty() {
                    return (routed(None, false), false);
                }
                let primary = self
                    .target(channel)
                    .map(|(node, _)| node)
                    .unwrap_or(destinations[0].0);
                let mut all_delivered = true;
                let mut any_delivered = false;
                let mut delivered_effective = None;
                for (node, effective) in destinations {
                    let mut delivered = true;
                    let rests: &[LiveMidiMessage] = if member {
                        &MEMBER_CC121_RESTS
                    } else {
                        &MASTER_CC121_RESTS
                    };
                    for &message in rests {
                        delivered &= send(node, effective, message);
                    }
                    delivered &= send(node, effective, LiveMidiMessage::ControlChange(121, 0));
                    if delivered {
                        any_delivered = true;
                        delivered_effective.get_or_insert(effective);
                        if member {
                            if let Ok(mut book) = self.shared.member_channels.lock() {
                                book.forget_edits(|e| {
                                    e.key.0 == node
                                        && e.key.1 == self.port
                                        && e.key.2 == channel
                                        && match e.before {
                                            MemberField::Controller(cc, _) => matches!(cc, 1 | 11),
                                            _ => true,
                                        }
                                });
                            }
                            self.set_member_state(node, channel, MemberExpressionState::default());
                            self.clear_neutralized_member_controllers(
                                node,
                                channel,
                                effective,
                                &[1, 11],
                            );
                            self.shared.record_control_route(
                                &self.port, time_ns, sequence, channel, 1, 121, node, effective,
                            );
                        }
                        self.clear_reset_obligations(node, channel);
                    } else {
                        all_delivered = false;
                        if current_new_binding == Some((node, true)) {
                            self.rollback_binding_if_idle(node, channel, true);
                        }
                    }
                }
                if member {
                    self.last_effective = primary_effective.or(delivered_effective);
                }
                let delivered = any_delivered && all_delivered;
                (routed(Some(primary), delivered), false)
            }
            MidiInputEvent::ControlChange {
                channel,
                controller,
                value,
            } => {
                let Some((node, _)) = self.target(channel) else {
                    return (routed(None, false), false);
                };
                if self.member_enabled(channel) {
                    let update = match controller {
                        74 => Some(MemberExpressionState {
                            timbre: value.min(127),
                            ..self.member_state(node, channel)
                        }),
                        _ => None,
                    };
                    let Some((delivered, effective)) = self.deliver_member_controller(
                        node,
                        channel,
                        LiveMidiMessage::ControlChange(controller, value),
                        update,
                        time_ns,
                        sender,
                        sequence,
                        ordered,
                    ) else {
                        return (routed(None, false), true);
                    };
                    if delivered {
                        self.last_effective = Some(effective);
                        self.remember_member_controller(
                            node, channel, effective, controller, value,
                        );
                        self.shared.record_control_route(
                            &self.port, time_ns, sequence, channel, 1, controller, node, effective,
                        );
                    }
                    return (routed(Some(node), delivered), false);
                }
                let delivered = send(
                    node,
                    channel,
                    LiveMidiMessage::ControlChange(controller, value),
                );
                (routed(Some(node), delivered), false)
            }
            // Not timing-critical: the UI sends it as an engine command.
            MidiInputEvent::ProgramChange { channel, .. } => (
                routed(self.target(channel).map(|(node, _)| node), false),
                false,
            ),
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
        0x80 if bytes.len() >= 3 && note <= 127 => Some(MidiInputEvent::NoteOff { channel, note }),
        0x90 if bytes.len() >= 3 && note <= 127 && bytes[2] <= 127 => {
            if bytes[2] == 0 {
                Some(MidiInputEvent::NoteOff { channel, note })
            } else {
                Some(MidiInputEvent::NoteOn {
                    channel,
                    note,
                    velocity: bytes[2],
                })
            }
        }
        0xa0 if bytes.len() == 3 && note < 128 && bytes[2] < 128 => {
            Some(MidiInputEvent::PolyPressure {
                channel,
                note,
                value: bytes[2],
            })
        }
        0xb0 if bytes.len() >= 3 && (note == 120 || note == 123) => {
            Some(MidiInputEvent::AllNotesOff { channel })
        }
        0xb0 if bytes.len() >= 3 && note == 64 && bytes[2] < 128 => Some(MidiInputEvent::Sustain {
            channel,
            value: bytes[2],
        }),
        0xb0 if bytes.len() >= 3 && note < 128 && bytes[2] < 128 => {
            Some(MidiInputEvent::ControlChange {
                channel,
                controller: note,
                value: bytes[2],
            })
        }
        0xc0 if note < 128 => Some(MidiInputEvent::ProgramChange {
            channel,
            program: note,
        }),
        0xd0 if note < 128 => Some(MidiInputEvent::ChannelPressure {
            channel,
            value: note,
        }),
        0xe0 if bytes.len() >= 3 && note < 128 && bytes[2] < 128 => {
            Some(MidiInputEvent::PitchBend {
                channel,
                value: u16::from(note) | u16::from(bytes[2]) << 7,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
thread_local! {
    static TEST_FORCE_MIDI_CONNECTION: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

impl Studio {
    fn midi_monitor_connections_present(&self) -> bool {
        #[cfg(test)]
        if TEST_FORCE_MIDI_CONNECTION.with(|forced| forced.get()) {
            return true;
        }
        !self.midi_connections.is_empty()
    }
}

impl Studio {
    fn midi_input_ports() -> Vec<MidiPortEntry> {
        MidiInput::new("Rusty MIDI port listing")
            .ok()
            .map_or_else(Vec::new, |input| {
                midi_port_entries(
                    input
                        .ports()
                        .iter()
                        .filter_map(|port| input.port_name(port).ok()),
                )
            })
    }

    /// Stable identities of the OS-visible output ports. Settings and routes
    /// save this name; the live ALSA address changes on reconnect. Two outputs
    /// sharing a stable name are listed once and cannot be addressed safely.
    fn midi_output_ports() -> Vec<String> {
        midir::MidiOutput::new("Rusty MIDI output listing")
            .ok()
            .map_or_else(Vec::new, |output| {
                let mut stable: Vec<String> = Vec::new();
                for port in output.ports() {
                    if let Ok(raw) = output.port_name(&port) {
                        let name = daw_core::midi_map::stable_midi_port_name(&raw).to_owned();
                        if !name.is_empty() && !stable.contains(&name) {
                            stable.push(name);
                        }
                    }
                }
                stable
            })
    }

    /// Rebuild every open port's per-channel destination table and the
    /// recording target list. Cheap; runs each UI frame.
    fn sync_live_midi(&mut self) {
        self.midi_live
            .mpe_recording
            .store(self.midi_mpe_recording, Ordering::Release);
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
        if self.midi_routed_node != selected {
            self.midi_routed_node = selected;
            let route_lock = Arc::clone(&self.midi_live.route_lock);
            let _route = route_lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            self.reset_live_midi_expression();
        }
        // Default table: the selected MIDI track on every channel. Real ports
        // use their own table below so a port/channel filter stays isolated.
        let mut default_table = [(NO_MIDI_NODE, 0u64); 16];
        if let Some(track_id) = selected_track_id
            && let Some(track) = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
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
                && let Some(track) = self
                    .project
                    .tracks
                    .iter()
                    .find(|track| track.id == track_id)
                && track.kind == TrackKind::Midi
                && let Ok(node) = Self::track_midi_node(track_id)
            {
                for channel in 0..16u8 {
                    let accepts = track.midi_input.as_ref().is_none_or(|input| {
                        input.accepts(port, channel)
                            || (self.midi_mpe_recording
                                && channel > 0
                                && input.channel == Some(0)
                                && input.port.as_deref().is_none_or(|mapped| {
                                    daw_core::midi_map::stable_midi_port_name(mapped)
                                        == daw_core::midi_map::stable_midi_port_name(port)
                                }))
                    });
                    if accepts {
                        table[usize::from(channel)] = (node, track_id);
                    }
                }
            }
            if let Ok(mut slot) = targets.lock() {
                *slot = table;
            }
        }
        if let Ok(mut capture) = self.midi_live.capture.lock() {
            let nodes = self
                .project
                .tracks
                .iter()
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
        self.driver
            .as_ref()
            .and_then(|driver| driver.telemetry().live_clock())
            .map_or_else(
                || self.midi_transport_frame(),
                |clock| clock.project_frame_at(time_ns),
            )
    }

    fn reset_live_midi_expression(&mut self) {
        self.midi_mpe_pitch = [8192; 16];
        self.midi_mpe_pressure = [0; 16];
        self.midi_mpe_timbre = [64; 16];
        self.midi_mpe_route = None;
        self.midi_mpe_snapshots.clear();
        self.pending_midi_expression.clear();
        self.midi_live.clear_member_expression();
    }

    /// Every stored route/port/channel snapshot for a track, used when a take
    /// begins while monitoring.
    fn midi_expression_snapshots_for(&self, track_id: u64) -> Vec<MidiSnapshotSeed> {
        let Ok(node) = Self::track_midi_node(track_id) else {
            return Vec::new();
        };
        self.midi_mpe_snapshots
            .iter()
            .filter(|((owner, _, _), _)| *owner == node)
            .map(|((_, port, channel), state)| (Arc::clone(port), *channel, *state))
            .collect()
    }

    fn show_live_midi_expression_route(&mut self, node: u32, port: &Arc<str>) {
        let changed = self
            .midi_mpe_route
            .as_ref()
            .is_some_and(|(old_node, old_port)| {
                *old_node != node || old_port.as_ref() != port.as_ref()
            });
        if changed || self.midi_mpe_route.is_none() {
            self.midi_mpe_pitch = [8192; 16];
            self.midi_mpe_pressure = [0; 16];
            self.midi_mpe_timbre = [64; 16];
            for ((snapshot_node, snapshot_port, channel), state) in &self.midi_mpe_snapshots {
                if *snapshot_node == node && snapshot_port.as_ref() == port.as_ref() {
                    let index = usize::from(*channel);
                    self.midi_mpe_pitch[index] = state.0;
                    self.midi_mpe_pressure[index] = state.1;
                    self.midi_mpe_timbre[index] = state.2;
                }
            }
            self.midi_mpe_route = Some((node, Arc::clone(port)));
        }
    }

    // Keep an ordered suffix until the callback has accounted for each
    // change. Store the field being changed, not a complete replacement:
    // later pressure must not resurrect a rejected bend on the same port.
    fn reconcile_live_midi_expression(&mut self) {
        let mut pending = std::mem::take(&mut self.pending_midi_expression);
        if pending.is_empty() {
            return;
        }
        let mut prefix = 0;
        let mut replay = false;
        for (index, entry) in pending.iter_mut().enumerate() {
            match entry
                .status
                .as_ref()
                .map_or(Some(true), |status| status.outcome())
            {
                Some(true) => {
                    entry.status = None;
                    if index == prefix {
                        prefix += 1;
                    }
                }
                Some(false) => replay = true,
                None => {}
            }
        }
        pending.drain(..prefix);
        if replay {
            for entry in pending.iter().rev() {
                if let Some(state) = entry.previous {
                    self.midi_mpe_snapshots.insert(entry.key.clone(), state);
                } else {
                    self.midi_mpe_snapshots.remove(&entry.key);
                }
            }
            pending.retain_mut(|entry| {
                if entry
                    .status
                    .as_ref()
                    .is_some_and(|status| status.outcome() == Some(false))
                {
                    return false;
                }
                entry.previous = self.midi_mpe_snapshots.get(&entry.key).copied();
                let state = self
                    .midi_mpe_snapshots
                    .entry(entry.key.clone())
                    .or_insert((8192, 0, 64));
                entry.change.apply(state);
                true
            });
            if let Some((node, port)) = self.midi_mpe_route.take() {
                self.show_live_midi_expression_route(node, &port);
            }
        }
        self.pending_midi_expression = pending;
    }

    fn update_live_midi_expression(
        &mut self,
        node: u32,
        port: &Arc<str>,
        channel: u8,
        delivery_id: u64,
        change: MidiExpressionChange,
    ) {
        if channel >= 16 {
            return;
        }
        if self.pending_midi_expression.len() >= TAKE_EDIT_LIMIT {
            self.reconcile_live_midi_expression();
            if self.pending_midi_expression.len() >= TAKE_EDIT_LIMIT {
                self.midi_overflow.store(true, Ordering::Release);
                return;
            }
        }
        let status = if delivery_id == 0 {
            None
        } else {
            self.live_delivery_rejections()
                .map(|registry| registry.track_take(delivery_id))
        };
        let key = (node, Arc::clone(port), channel);
        let previous = self.midi_mpe_snapshots.get(&key).copied();
        if status.is_some() || !self.pending_midi_expression.is_empty() {
            self.pending_midi_expression.push(PendingMidiExpression {
                key: key.clone(),
                previous,
                change,
                status,
            });
        }
        let mut state = previous.unwrap_or((8192, 0, 64));
        change.apply(&mut state);
        self.midi_mpe_snapshots.insert(key, state);
        if self
            .midi_mpe_route
            .as_ref()
            .is_some_and(|(owner, owner_port)| {
                *owner == node && owner_port.as_ref() == port.as_ref()
            })
        {
            let index = usize::from(channel);
            self.midi_mpe_pitch[index] = state.0;
            self.midi_mpe_pressure[index] = state.1;
            self.midi_mpe_timbre[index] = state.2;
        }
    }

    fn reset_live_midi_expression_port_channel(&mut self, port: &Arc<str>, channel: u8) {
        if channel >= 16 {
            return;
        }
        self.pending_midi_expression
            .retain(|entry| entry.key.1.as_ref() != port.as_ref() || entry.key.2 != channel);
        self.midi_mpe_snapshots
            .retain(|(_, stored_port, stored_channel), _| {
                stored_port.as_ref() != port.as_ref() || *stored_channel != channel
            });
        let index = usize::from(channel);
        self.midi_mpe_pitch[index] = 8192;
        self.midi_mpe_pressure[index] = 0;
        self.midi_mpe_timbre[index] = 64;
    }

    fn midi_reset_routing(&mut self) {
        self.midi_reset_routing_impl(true);
    }

    /// Playback startup clears held notes and rebuilds routing generation
    /// while preserving pre-record controller snapshots for Arrangement and
    /// Session takes and restoring the same live state.
    fn midi_reset_routing_preserving_expression(&mut self) {
        // A monitor-to-record handover deliberately fences the old driver.
        // Remove prior admission failures first, then carry the player's
        // latest settings forward. Cancellation by our own barrier must not
        // erase the expression that the replacement driver restores.
        self.reconcile_live_midi_expression();
        self.pending_midi_expression.clear();
        self.midi_reset_routing_impl(false);
    }

    fn midi_reset_routing_impl(&mut self, clear_expression: bool) {
        let route_lock = Arc::clone(&self.midi_live.route_lock);
        let _route = route_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // A monitor-to-record handover preserves the router snapshots
        // too. Remove known failures before the generation barrier drops
        // the receipts, even if the old sender has already detached.
        if let Ok(mut book) = self.midi_live.member_channels.lock() {
            book.reconcile_pending(&self.midi_live);
        }
        if clear_expression {
            self.reset_live_midi_expression();
        }
        self.midi_sustain_node.clear();
        self.midi_held.clear();
        self.midi_notice_floor = self.midi_live.current_sequence();
        let generation = self
            .midi_live
            .reset
            .fetch_add(1, Ordering::Release)
            .saturating_add(1);
        self.midi_live.clear_note_routes(None);
        self.midi_live.clear_ordered_routes(None);
        let has_driver = self.driver.is_some();
        let admitted = self
            .driver
            .as_mut()
            .is_some_and(|driver| driver.controller().recovery_barrier(generation).is_ok());
        self.midi_pending_barrier = if admitted || !has_driver {
            None
        } else {
            Some(
                self.midi_pending_barrier
                    .map_or(generation, |old| old.max(generation)),
            )
        };
        // Pair every held performance note on the node that received its
        // note-on before the routing tables forget it.
        self.computer_keyboard_release_all();
        let rack = std::mem::take(&mut self.keyboard_held);
        for (node, note) in rack.values() {
            let _ = self.midi_send(*node, 0, LiveMidiMessage::NoteOff(*note));
        }
        if let Some((node, note)) = self.keyboard_mouse_note.take() {
            let _ = self.midi_send(node, 0, LiveMidiMessage::NoteOff(note));
        }
        // Routing resets discard held notes and queued notices; external
        // instruments holding hardware-thrown notes must be silenced or have
        // their releases retried independently of the engine generation.
        self.midi_close_outputs();
    }

    fn midi_send(&mut self, node: u32, channel: u8, message: LiveMidiMessage) -> bool {
        let Some(driver) = self.driver.as_mut() else {
            return false;
        };
        if self.midi_pending_panics.contains(&node) {
            return false;
        }
        let generation = self.midi_live.reset.load(Ordering::Acquire);
        if driver
            .controller()
            .immediate(EngineCommand::LiveInputMidi {
                node,
                channel,
                message,
                generation,
            })
            .is_err()
        {
            self.midi_pending_panics.insert(node);
            return false;
        }
        true
    }

    fn midi_collect_failed_destinations(&mut self) {
        self.midi_pending_panics
            .extend(self.midi_live.take_failed_destinations());
    }

    fn midi_close_recording_after_reset(&mut self) {
        let frame = self.midi_transport_frame();
        if let Some(take) = self.midi_take.as_mut()
            && !take.record_take_edit(0, TakeEdit::ReleaseAll(frame))
        {
            self.midi_overflow.store(true, Ordering::Release);
        }
        let time_ns = live_clock_ns();
        let sender = self
            .midi_live
            .sender
            .lock()
            .ok()
            .and_then(|slot| slot.clone());
        let sequence = self.midi_live.next_capture_sequence();
        if let Ok(mut capture) = self.midi_live.capture.lock() {
            capture.feed_synthetic_panic(time_ns, sender.as_ref(), sequence);
        }
    }

    fn midi_retry_panics(&mut self) {
        // Acknowledge only recovery work the callback actually applied. Queued
        // obligations stay retained across command-ring and pending saturation.
        let applied = self
            .driver
            .as_mut()
            .map_or(0, |driver| driver.controller().recovery_applied());
        let acknowledged: Vec<u32> = self
            .midi_panics_sent
            .iter()
            .filter_map(|(&node, &ticket)| (ticket <= applied).then_some(node))
            .collect();
        for node in acknowledged {
            self.midi_panics_sent.remove(&node);
            self.midi_pending_panics.remove(&node);
        }
        if self.driver.is_none() {
            if !self.midi_pending_panics.is_empty()
                || !self.midi_panics_sent.is_empty()
                || self.midi_pending_barrier.is_some()
            {
                self.midi_reset_routing();
                self.midi_close_recording_after_reset();
                // No callback remains to acknowledge these engine tickets.
                // Retire the obsolete obligations once; independent external
                // output retries stay queued.
                self.midi_panics_sent.clear();
                self.midi_pending_panics.clear();
                self.midi_pending_barrier = None;
            }
            return;
        }
        let unsent: Vec<u32> = self
            .midi_pending_panics
            .iter()
            .filter(|node| !self.midi_panics_sent.contains_key(node))
            .copied()
            .collect();
        if unsent.is_empty() && self.midi_pending_barrier.is_none() {
            return;
        }
        let route_lock = Arc::clone(&self.midi_live.route_lock);
        let _route = route_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let generation = self.midi_pending_barrier.take().unwrap_or_else(|| {
            self.midi_live
                .reset
                .load(Ordering::Acquire)
                .saturating_add(1)
        });
        // A global callback fence invalidates every live delivery already in
        // the engine and every router's ownership. Silence every destination
        // with outstanding or recently delivered live state, not only the
        // original transport-failure node.
        let mut nodes: std::collections::BTreeSet<u32> = unsent.iter().copied().collect();
        nodes.extend(self.midi_pending_panics.iter().copied());
        nodes.extend(self.midi_held.values().copied());
        nodes.extend(self.midi_sustain_node.values().copied());
        if let Ok(active) = self.midi_live.active_destinations.lock() {
            nodes.extend(active.iter().copied());
        }
        if let Ok(book) = self.midi_live.member_channels.lock() {
            nodes.extend(book.entries.iter().map(|entry| entry.node));
        }
        for &node in &nodes {
            self.midi_pending_panics.insert(node);
        }
        let mut admitted = Vec::new();
        let barrier_admitted = self
            .driver
            .as_mut()
            .is_some_and(|driver| driver.controller().recovery_barrier(generation).is_ok());
        if barrier_admitted {
            self.midi_panics_sent.clear();
            if generation > self.midi_live.reset.load(Ordering::Acquire) {
                self.midi_live.reset.store(generation, Ordering::Release);
                self.midi_live.clear_note_routes(None);
                self.midi_live.clear_ordered_routes(None);
                self.reset_live_midi_expression();
                self.midi_held.clear();
                self.midi_sustain_node.clear();
                if let Ok(mut active) = self.midi_live.active_destinations.lock() {
                    active.clear();
                }
                self.midi_close_outputs();
                self.midi_close_recording_after_reset();
            }
            if let Some(driver) = self.driver.as_mut() {
                for &node in &nodes {
                    match driver.controller().recovery_silence(node) {
                        Ok(ticket) => admitted.push((node, ticket)),
                        Err(_) => break,
                    }
                }
            }
        } else {
            self.midi_pending_barrier = Some(
                self.midi_pending_barrier
                    .map_or(generation, |old| old.max(generation)),
            );
        }
        for (node, ticket) in admitted {
            self.midi_panics_sent.insert(node, ticket);
        }
    }

    fn midi_release_held_notes(&mut self) {
        self.midi_release_held_internal(Vec::new(), false);
    }

    fn midi_release_overflow(&mut self) {
        self.midi_release_held_internal(Vec::new(), true);
    }

    fn midi_release_held_internal(&mut self, extra_nodes: Vec<u32>, drain_receivers: bool) {
        let mut panic_nodes = extra_nodes;
        {
            let route_lock = Arc::clone(&self.midi_live.route_lock);
            let _route = route_lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // Every ownership reset drops stale routed notices from raw
            // receivers and the ordered queue while callbacks are blocked on
            // the route lock; new callbacks can only enqueue after the
            // generation bump. Clock transport messages are independent of
            // note ownership and stay in their receivers.
            for (_, receiver) in &self.midi_receivers {
                while receiver.try_recv().is_ok() {}
            }
            if drain_receivers {
                // Actual input overflow can have dropped a clock Stop or
                // other transport message. Discard the incomplete external
                // clock stream until fresh synchronization arrives. Manual
                // All Notes Off leaves these independent messages queued.
                for receiver in self.clock_receivers.values() {
                    while receiver.try_recv().is_ok() {}
                }
            }
            self.midi_live.clear_ordered_routes(None);
            self.midi_notice_floor = self.midi_live.current_sequence();
            panic_nodes.extend(self.midi_live.take_failed_destinations());
            panic_nodes.extend(self.midi_pending_panics.iter().copied());
            panic_nodes.extend(self.midi_held.values().copied());
            panic_nodes.extend(self.midi_sustain_node.values().copied());
            if let Ok(book) = self.midi_live.member_channels.lock() {
                panic_nodes.extend(book.entries.iter().map(|entry| entry.node));
            }
            if let Ok(mut active) = self.midi_live.active_destinations.lock() {
                panic_nodes.extend(active.drain());
            }
            if drain_receivers {
                for track in &self.project.tracks {
                    if track.kind == TrackKind::Midi
                        && let Ok(node) = Self::track_midi_node(track.id)
                    {
                        panic_nodes.push(node);
                    }
                }
            }
            panic_nodes.sort_unstable();
            panic_nodes.dedup();
            self.reset_live_midi_expression();
            let generation = self
                .midi_live
                .reset
                .fetch_add(1, Ordering::Release)
                .saturating_add(1);
            self.midi_live.clear_note_routes(None);
            self.midi_panics_sent.clear();
            self.midi_pending_panics.clear();
            self.midi_held.clear();
            self.midi_sustain_node.clear();
            // Queue the generation fence and authoritative panics through the
            // callback-dedicated recovery path before releasing the route lock
            // so waiting callbacks cannot deliver new notes ahead of recovery.
            let mut admitted = Vec::new();
            let has_driver = self.driver.is_some();
            let barrier_admitted = self
                .driver
                .as_mut()
                .is_some_and(|driver| driver.controller().recovery_barrier(generation).is_ok());
            if barrier_admitted {
                if let Some(driver) = self.driver.as_mut() {
                    for &node in &panic_nodes {
                        match driver.controller().recovery_silence(node) {
                            Ok(ticket) => admitted.push((node, ticket)),
                            Err(_) => break,
                        }
                    }
                }
            } else if has_driver {
                self.midi_pending_barrier = Some(
                    self.midi_pending_barrier
                        .map_or(generation, |old| old.max(generation)),
                );
            }
            let admitted_nodes: std::collections::BTreeSet<u32> =
                admitted.iter().map(|&(node, _)| node).collect();
            for (node, ticket) in admitted {
                self.midi_panics_sent.insert(node, ticket);
            }
            if has_driver {
                for node in panic_nodes {
                    if !admitted_nodes.contains(&node) {
                        self.midi_pending_panics.insert(node);
                    }
                }
            }
            self.midi_close_outputs();
            self.midi_close_recording_after_reset();
        }
        self.computer_keyboard_release_all();
        let rack = std::mem::take(&mut self.keyboard_held);
        for (node, note) in rack.values() {
            let _ = self.midi_send(*node, 0, LiveMidiMessage::NoteOff(*note));
        }
        if let Some((node, note)) = self.keyboard_mouse_note.take() {
            let _ = self.midi_send(node, 0, LiveMidiMessage::NoteOff(note));
        }
        self.midi_retry_panics();
    }

    fn midi_disconnect_port(&mut self, port: &str, missing: bool) {
        let label = daw_core::midi_map::stable_midi_port_name(port);
        self.clock_receivers.remove(port);
        if self
            .clock_flags
            .remove(port)
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            self.reset_incoming_clock();
        }
        self.midi_connections.remove(port);
        self.midi_receivers.retain(|(name, _)| name != port);
        self.midi_port_targets.remove(port);
        self.midi_port_track_flags.remove(port);
        {
            let route_lock = Arc::clone(&self.midi_live.route_lock);
            let _route = route_lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            self.midi_live.clear_note_routes(Some(port));
            self.midi_live.clear_member_expression_port(port);
            self.midi_live.clear_ordered_routes(Some(port));
        }
        self.finish_midi_take();
        self.midi_release_held_notes();
        if !self.playing && self.midi_connections.is_empty() {
            let _ = self.park_driver();
        }
        self.status = if missing {
            format!("midi input disconnected: {label}")
        } else {
            format!("midi input off: {label}")
        };
    }

    /// Open one live port for the flags currently set on its stable identity.
    /// The router reads the per-port target table, so later track/selection
    /// changes need no reconnect.
    fn midi_connect_port(&mut self, entry: &MidiPortEntry) {
        let live = entry.live.as_str();
        if self.midi_connections.contains_key(live) {
            return;
        }
        let setting = self.midi_port_setting(&entry.stable);
        if !(setting.track || setting.remote || setting.sync) {
            return;
        }
        let targets = self
            .midi_port_targets
            .entry(live.to_owned())
            .or_insert_with(|| Arc::new(Mutex::new([(NO_MIDI_NODE, 0); 16])))
            .clone();
        let track_enabled = Arc::new(AtomicBool::new(setting.track));
        let (sender, receiver) = mpsc::sync_channel::<RoutedMidi>(2048);
        let clock_flag = Arc::new(AtomicBool::new(setting.sync));
        let sync_flag = Arc::clone(&clock_flag);
        let (clock_tx, clock_rx) = std::sync::mpsc::sync_channel(256);
        let mut router = LiveMidiRouter::with_port(
            self.midi_live.clone(),
            Arc::from(live),
            Arc::clone(&targets),
            Arc::clone(&track_enabled),
        );
        let result = (|| -> Result<MidiInputConnection<()>, String> {
            let mut input =
                MidiInput::new("Rusty input").map_err(|e| format!("initialize midi: {e}"))?;
            input.ignore(Ignore::None);
            // Open exactly the live address that was listed. A same-name
            // sibling has its own `client:port` and is never substituted.
            let port = input
                .ports()
                .into_iter()
                .find(|port| input.port_name(port).ok().as_deref() == Some(live))
                .ok_or_else(|| format!("midi port no longer available: {live}"))?;
            let overflow = Arc::clone(&self.midi_overflow);
            input
                .connect(
                    &port,
                    "Rusty live keyboard",
                    move |_at, bytes, _| {
                        let _keep_queue_sender = &sender;
                        // Stamp first: this is when the key reached the computer.
                        let time_ns = live_clock_ns();
                        if sync_flag.load(Ordering::Acquire)
                            && let Some(message) =
                                daw_engine::midi_clock::ClockMessage::from_bytes(bytes)
                        {
                            if clock_tx.try_send((message, time_ns)).is_err() {
                                overflow.store(true, Ordering::Release);
                            }
                            return;
                        }
                        if let Some(message) = decode_midi_message(bytes)
                            && !router.route_ordered(message, time_ns)
                        {
                            overflow.store(true, Ordering::Release);
                        }
                    },
                    (),
                )
                .map_err(|e| format!("connect midi: {e}"))
        })();
        match result {
            Ok(connection) => {
                self.midi_port_errors.remove(live);
                self.clock_flags.insert(live.to_owned(), clock_flag);
                self.clock_receivers.insert(live.to_owned(), clock_rx);
                self.midi_connections.insert(live.to_owned(), connection);
                self.midi_receivers.push((live.to_owned(), receiver));
                self.midi_port_track_flags
                    .insert(live.to_owned(), track_enabled);
                self.status = format!("midi input connected: {live}");
                self.error = None;
                if !self.playing {
                    self.start_midi_monitor();
                }
            }
            Err(error) => {
                self.midi_port_targets.remove(live);
                self.midi_port_errors.insert(live.to_owned(), error.clone());
                self.error = Some(error);
            }
        }
    }

    /// Open newly enabled or reconnected ports and close ports that vanished.
    /// Hotplug: runs at most once a second from the UI poll. Settings follow
    /// the stable port identity; live connections follow `client:port`
    /// addresses. Two live ports sharing a stable identity are ambiguous and
    /// stay quiet: no notes or remote actions are routed to either until one
    /// remains, and a newly plugged duplicate never inherits held notes.
    fn midi_sync_connections(&mut self) {
        let now = Instant::now();
        if self
            .midi_last_scan
            .is_some_and(|last| now.duration_since(last) < Duration::from_secs(1))
        {
            return;
        }
        self.midi_last_scan = Some(now);
        // ALSA may accept a send after its subscriber disappears. Reconcile
        // explicitly so a replug starts from a fresh transport position.
        if !self.midi_clock_outputs.is_empty() {
            let outputs = Self::midi_output_ports();
            self.midi_clock_outputs.retain(|name, _| {
                let present = outputs.contains(name);
                if !present {
                    self.error = Some(format!("MIDI clock output disconnected: {name}"));
                }
                present
            });
        }
        let available = Self::midi_input_ports();
        let stable_count = |stable: &str| {
            available
                .iter()
                .filter(|entry| entry.stable == stable)
                .count()
        };
        let ambiguous: Vec<String> = available
            .iter()
            .filter(|entry| stable_count(&entry.stable) > 1)
            .map(|entry| entry.live.clone())
            .collect();
        // Ambiguous duplicates come off the bus rather than double-routing.
        for live in &ambiguous {
            if self.midi_connections.contains_key(live) {
                self.midi_disconnect_port(live, false);
            }
        }
        // A vanished live address takes its stale error and activity with it.
        self.midi_port_errors
            .retain(|live, _| available.iter().any(|entry| &entry.live == live));
        self.midi_port_last
            .retain(|live, _| available.iter().any(|entry| &entry.live == live));
        for entry in &available {
            if ambiguous.contains(&entry.live) {
                continue;
            }
            let setting = self.midi_port_setting(&entry.stable);
            if (setting.track || setting.remote || setting.sync)
                && !self.midi_connections.contains_key(&entry.live)
            {
                self.midi_connect_port(entry);
            }
        }
        let vanished: Vec<String> = self
            .midi_connections
            .keys()
            .filter(|live| !available.iter().any(|entry| &entry.live == *live))
            .cloned()
            .collect();
        for live in vanished {
            self.midi_disconnect_port(&live, true);
        }
        // Keep each live port's Track flag in step with its stable setting.
        for (live, flag) in &self.midi_port_track_flags {
            flag.store(self.midi_port_setting(live).track, Ordering::Release);
        }
    }

    /// When stopped, keep the audio callback running for keyboard notes, but
    /// do NOT play audio clips or advance the transport timeline.
    fn start_midi_monitor(&mut self) {
        if !self.midi_monitor_connections_present() || self.playing {
            return;
        }
        let _ = self.park_driver();
        if self.publication_transaction_blocks_restart() {
            self.deferred_publication_refresh = Some(DeferredPublicationRefresh::Monitor);
            return;
        }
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
    /// recording, otherwise the selected track. When the selection is not a
    /// MIDI track, an explicitly armed MIDI track is the intended instrument.
    fn midi_selected_track_id(&self) -> Option<u64> {
        if let Some(id) = self
            .midi_take
            .as_ref()
            .map(|take| take.track_id)
            .or(self.selected_track)
            && self
                .project
                .tracks
                .iter()
                .any(|track| track.id == id && track.kind == TrackKind::Midi)
        {
            return Some(id);
        }
        self.project
            .tracks
            .iter()
            .find(|track| track.kind == TrackKind::Midi && track.armed)
            .map(|track| track.id)
    }

    /// Full reason for a listed input, including the conservative quiet state
    /// for two live ports that share one stable identity.
    fn midi_port_reason(&self, entry: &MidiPortEntry, ambiguous: bool) -> Option<String> {
        if ambiguous {
            return Some("same name as another port · quiet until one is unplugged".into());
        }
        self.midi_silence_reason_with(&entry.live, self.midi_connections.contains_key(&entry.live))
    }

    /// Why one live or saved port's notes cannot make sound right now, or
    /// None when they can. Honest about interface ports: a DIN cable's device
    /// is unknowable. `port` may be a live name or a stable identity.
    fn midi_silence_reason_with(&self, port: &str, connected: bool) -> Option<String> {
        let setting = self.midi_port_setting(port);
        if !setting.track {
            return Some(if setting.remote {
                "remote only · controls drive mappings, notes do not sound".into()
            } else {
                "track off".into()
            });
        }
        if !connected {
            return self
                .midi_port_errors
                .get(port)
                .map(|error| format!("not connected · {error}"))
                .or_else(|| Some("not connected".into()));
        }
        let Some(track_id) = self.midi_selected_track_id() else {
            return Some("no midi track selected".into());
        };
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            return Some("selected midi track is gone".into());
        };
        if track.frozen.is_some() {
            return Some(format!(
                "{} is frozen · unfreeze it to play live notes",
                track.name
            ));
        }
        if self.audio_health.engine_failed {
            return Some("audio output failed · open settings > audio and restart audio".into());
        }
        if let Some(lost) = &self.audio_health.lost_device {
            return Some(format!(
                "audio output unavailable · reconnect {}",
                lost.label
            ));
        }
        if self.driver.is_none() && !self.playing {
            return Some("no audio stream yet · the first key starts monitoring".into());
        }
        if self.driver.is_none() {
            return Some("audio output not running".into());
        }
        None
    }

    fn midi_silence_reason_for_selection(&self) -> Option<String> {
        let Some(track_id) = self.midi_selected_track_id() else {
            return Some(
                if self
                    .project
                    .tracks
                    .iter()
                    .any(|track| track.kind == TrackKind::Midi)
                {
                    "no midi track selected · select or arm a midi track to play notes".into()
                } else {
                    "no midi track yet · add a midi track to play notes".into()
                },
            );
        };
        let track = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)?;
        if track.frozen.is_some() {
            return Some(format!(
                "{} is frozen · unfreeze it to play live notes",
                track.name
            ));
        }
        None
    }

    fn midi_track_for_node(&self, node: Option<u32>) -> Option<u64> {
        let node = node?;
        self.project
            .tracks
            .iter()
            .find(|track| {
                track.kind == TrackKind::Midi && Self::track_midi_node(track.id).ok() == Some(node)
            })
            .map(|track| track.id)
    }

    fn sync_clock_outputs(&mut self, start_frame: u64) {
        let clock = self
            .driver
            .as_ref()
            .filter(|_| self.playing)
            .map(AudioDriver::telemetry);
        let map = self
            .external_clock
            .applied
            .as_ref()
            .unwrap_or(&self.project.tempo_map);
        self.midi_clock_outputs.retain(|_, output| {
            match output.sync(clock, map, self.sample_rate, start_frame) {
                Ok(()) => true,
                Err(error) => {
                    self.error = Some(error);
                    false
                }
            }
        });
    }

    fn reset_incoming_clock(&mut self) {
        self.observe_clock_adoption();
        if let Some(driver) = self.driver.as_mut() {
            driver.controller().cancel_external_clock();
        }
        self.clock_follow = Default::default();
        self.clock_input_bpm = None;
        self.last_external_pulse = None;
        self.next_external_tick = None;
        if std::mem::take(&mut self.clock_transport_running) && self.playing {
            self.pause_playback();
        }
    }

    fn poll_incoming_clock(&mut self) {
        use daw_engine::midi_clock::ClockMessage;
        let mut messages = Vec::new();
        for (name, receiver) in &self.clock_receivers {
            if self.midi_port_setting(name).sync {
                let received = receiver.try_iter().take(256).collect::<Vec<_>>();
                if !received.is_empty() {
                    self.midi_port_last
                        .insert(name.clone(), (Instant::now(), "clock".into()));
                }
                messages.extend(received);
            }
        }
        for (message, time) in messages {
            match message {
                ClockMessage::Pulse => {
                    let estimate = self.clock_follow.pulse(time);
                    self.clock_input_bpm = estimate.map(|estimate| estimate.bpm);
                    self.last_external_pulse = Some((
                        time.saturating_add_signed(-estimate.map_or(0, |e| e.phase_ns)),
                        self.next_external_tick,
                    ));
                    if self.clock_transport_running
                        && let Some(tick) = &mut self.next_external_tick
                    {
                        *tick = tick.saturating_add(PPQ / 24);
                    }
                }
                ClockMessage::SongPosition(position) => {
                    let tick = i64::from(position) * (PPQ / 4);
                    self.next_external_tick = Some(tick);
                    if let Ok(frame) = self
                        .playback_tempo_map()
                        .sample_frame_at(MusicalTime::from_ticks(tick), self.sample_rate)
                    {
                        self.seek_to_frame(frame);
                    }
                }
                ClockMessage::Start | ClockMessage::Continue => {
                    if message == ClockMessage::Start
                        && self.recorder.is_none()
                        && self.midi_take.is_none()
                    {
                        self.next_external_tick = Some(0);
                        self.seek_to_frame(0);
                    }
                    if !self.playing {
                        self.start_playback();
                    }
                    self.clock_transport_running = self.playing;
                }
                ClockMessage::Stop => {
                    if self.playing {
                        self.pause_playback();
                    }
                    self.clock_transport_running = false;
                }
            }
        }
    }

    fn poll_midi_events(&mut self) {
        self.sync_clock_outputs(self.playhead_frame);
        self.midi_sync_connections();
        self.sync_live_midi();
        self.midi_collect_failed_destinations();
        self.midi_retry_output_panics();
        self.midi_retry_panics();
        self.rollback_rejected_deliveries();
        if self.midi_overflow.swap(false, Ordering::AcqRel) {
            self.finish_midi_take();
            self.reset_incoming_clock();
            self.midi_release_overflow();
            self.error = Some("midi input overflow. active notes were released.".into());
            return;
        }
        enum PolledMidi {
            Routed(Option<RouteStamp>, RoutedMidi),
            Restore(SyntheticRestoreNotice),
        }
        let mut events: Vec<PolledMidi> = self
            .midi_live
            .take_ordered_notices(256)
            .into_iter()
            .map(|notice| match notice {
                OrderedNotice::Routed(queued) => {
                    PolledMidi::Routed(Some(queued.stamp), queued.routed)
                }
                OrderedNotice::Restore(restore) => PolledMidi::Restore(restore),
            })
            .collect();
        for (port, receiver) in &self.midi_receivers {
            for _ in 0..256 {
                match receiver.try_recv() {
                    Ok(event) => events.push(PolledMidi::Routed(None, event)),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.error = Some(format!(
                            "midi port disconnected: {port}. reconnect in devices."
                        ));
                        break;
                    }
                }
            }
        }
        events.sort_by_key(|event| match event {
            PolledMidi::Routed(Some(stamp), _) => (stamp.delivery_ns, stamp.sequence),
            PolledMidi::Routed(None, routed) => (routed.time_ns, u64::MAX),
            PolledMidi::Restore(restore) => (restore.stamp.delivery_ns, restore.stamp.sequence),
        });
        let floor_before_clock = self.midi_notice_floor;
        self.poll_incoming_clock();
        self.follow_incoming_tempo();
        let floor = self.midi_notice_floor;
        for event in events {
            match event {
                PolledMidi::Routed(Some(stamp), _) if stamp.sequence < floor => continue,
                PolledMidi::Routed(None, _) if floor != floor_before_clock => continue,
                PolledMidi::Restore(restore) if restore.stamp.sequence < floor => continue,
                PolledMidi::Routed(stamp, routed) => {
                    let port = routed.port.clone();
                    let event = routed.event;
                    self.midi_port_last
                        .insert(port.to_string(), (Instant::now(), event.label()));
                    self.midi_remote_event(&port, event);
                    match stamp {
                        Some(stamp) => self.apply_routed_midi_stamped(
                            routed,
                            stamp.delivery_ns,
                            Some(stamp.sequence),
                        ),
                        None => self.apply_routed_midi(routed),
                    }
                }
                PolledMidi::Restore(restore) => self.apply_synthetic_restore(restore),
            }
        }
    }

    fn computer_keyboard_prefs(&self) -> ComputerKeyboardPrefs {
        ComputerKeyboardPrefs {
            enabled: self.computer_keyboard,
            octave: self.keyboard_octave,
            velocity: self.computer_velocity,
            layout: self.computer_key_map,
        }
    }

    fn save_computer_keyboard(&mut self) {
        let text = self.computer_keyboard_prefs().text();
        if let Err(error) = write_pref(
            self.settings.config_dir.as_deref(),
            COMPUTER_KEYBOARD_FILE,
            &text,
        ) {
            self.error = Some(format!("save computer keyboard settings: {error}"));
        }
    }

    /// Turn the computer keyboard on or off. Off always releases what it holds.
    fn set_computer_keyboard(&mut self, enabled: bool) {
        if self.computer_keyboard == enabled {
            return;
        }
        self.computer_keyboard = enabled;
        if !enabled {
            self.computer_keyboard_release_all();
        }
        self.save_computer_keyboard();
    }

    /// True when the computer keyboard is using `key`, so an editor shortcut
    /// must not also act on it. Z/X/C/V are octave and velocity controls.
    fn computer_keyboard_owns_key(&self, key: egui::Key) -> bool {
        self.computer_keyboard
            && (self.computer_key_map.contains(&key)
                || matches!(
                    key,
                    egui::Key::Z | egui::Key::X | egui::Key::C | egui::Key::V
                ))
    }

    fn computer_keyboard_shift_octave(&mut self, delta: i8) {
        self.keyboard_octave = (self.keyboard_octave + delta).clamp(-2, 3);
        self.save_computer_keyboard();
    }

    fn computer_keyboard_set_velocity(&mut self, velocity: u8) {
        self.computer_velocity = velocity.clamp(1, 127);
        self.save_computer_keyboard();
    }

    /// Assign one printable key to a semitone. A key already playing another
    /// note, an octave/velocity control or a non-printing key is rejected; the
    /// choice is never remapped silently.
    fn computer_keyboard_assign(&mut self, semitone: usize, key: egui::Key) -> Result<(), String> {
        if semitone >= COMPUTER_KEY_NOTES {
            return Err("no such note".into());
        }
        if matches!(
            key,
            egui::Key::Z | egui::Key::X | egui::Key::C | egui::Key::V
        ) {
            return Err(format!("{} changes octave or velocity", key.name()));
        }
        if key.name().chars().count() != 1 {
            return Err(format!("{} is not a printable key", key.name()));
        }
        if let Some(existing) = self
            .computer_key_map
            .iter()
            .position(|mapped| *mapped == key)
            && existing != semitone
        {
            return Err(format!("{} already plays another note", key.name()));
        }
        self.computer_key_map[semitone] = key;
        self.save_computer_keyboard();
        Ok(())
    }

    fn computer_keyboard_reset_layout(&mut self) {
        self.computer_key_map = DEFAULT_COMPUTER_KEY_MAP;
        self.save_computer_keyboard();
    }

    /// Note name for one semitone above C, used by the layout editor.
    fn computer_note_name(semitone: usize) -> &'static str {
        const NAMES: [&str; COMPUTER_KEY_NOTES] = [
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B", "C",
        ];
        NAMES.get(semitone).copied().unwrap_or("?")
    }

    /// One octave with the assigned key printed on every note, lit while held.
    fn computer_keyboard_diagram(&self, ui: &mut egui::Ui) {
        let width = ui.available_width().clamp(200.0, 520.0);
        let height = 84.0;
        let (area, _) = ui.allocate_exact_size(Vec2::new(width, height + 16.0), Sense::hover());
        let painter = ui.painter_at(area);
        let white = [0usize, 2, 4, 5, 7, 9, 11, 12];
        let black = [(1usize, 0usize), (3, 1), (6, 3), (8, 4), (10, 5)];
        let white_w = width / white.len() as f32;
        for (index, semitone) in white.iter().enumerate() {
            let rect = Rect::from_min_size(
                Pos2::new(area.left() + index as f32 * white_w, area.top()),
                Vec2::new(white_w - 1.0, height),
            );
            let key = self.computer_key_map[*semitone];
            let held = self.computer_keyboard_held.contains_key(&key);
            painter.rect_filled(
                rect,
                3.0,
                if held {
                    EG_EMBER
                } else {
                    EG_BONE.gamma_multiply(0.85)
                },
            );
            painter.rect_stroke(
                rect,
                3.0,
                Stroke::new(1.0_f32, EG_LINE2),
                egui::StrokeKind::Inside,
            );
            painter.text(
                rect.center_bottom() - Vec2::new(0.0, 16.0),
                egui::Align2::CENTER_CENTER,
                key.name(),
                eg_mono(10.0),
                EG_VOID,
            );
            if *semitone % 12 == 0 {
                painter.text(
                    rect.center_bottom() - Vec2::new(0.0, 4.0),
                    egui::Align2::CENTER_BOTTOM,
                    format!("C{}", 4 + self.keyboard_octave),
                    eg_mono(8.0),
                    EG_ASH,
                );
            }
        }
        let black_w = white_w * 0.62;
        let black_h = height * 0.6;
        for (semitone, before) in black {
            let rect = Rect::from_min_size(
                Pos2::new(
                    area.left() + before as f32 * white_w + white_w - black_w / 2.0,
                    area.top(),
                ),
                Vec2::new(black_w, black_h),
            );
            let key = self.computer_key_map[semitone];
            let held = self.computer_keyboard_held.contains_key(&key);
            painter.rect_filled(rect, 2.0, if held { EG_EMBER } else { EG_CARBON });
            painter.rect_stroke(
                rect,
                2.0,
                Stroke::new(1.0_f32, EG_LINE2),
                egui::StrokeKind::Inside,
            );
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                key.name(),
                eg_mono(9.0),
                if held { EG_VOID } else { EG_BONE },
            );
        }
    }

    /// Settings > MIDI: the computer keyboard, learn arming and the live input
    /// summary. Always available, whatever the toolbar width hides.
    fn settings_midi(&mut self, ui: &mut egui::Ui) {
        eg_group_row(ui, "computer keyboard", None);
        ui.add_space(4.0);
        let toggle = ui.horizontal_wrapped(|ui| {
            if eg_key(ui, "settings-computer-keys", Vec2::new(90.0, 28.0), "KEYS",
                self.computer_keyboard, EgKeyStyle::Toggle)
                .help("COMPUTER KEYBOARD", "play the selected midi track from the computer keys. white a s d f g h j k, black w e t y u. z/x octave, c/v velocity. key: k.")
                .clicked()
            {
                self.set_computer_keyboard(!self.computer_keyboard);
            }
            if self.computer_keyboard
                && eg_key(ui, "settings-computer-keys-off", Vec2::new(116.0, 28.0), "ALL NOTES OFF",
                    false, EgKeyStyle::Toggle)
                    .help("ALL NOTES OFF", "release every held computer note and lift sustain.")
                    .clicked()
            {
                self.computer_keyboard_release_all();
            }
            ui.label(if self.computer_keyboard {
                egui::RichText::new("on · k plays the top c while on").font(eg_mono(9.5)).color(EG_EMBER)
            } else {
                egui::RichText::new("off · k turns it on").font(eg_mono(9.5)).color(EG_ASH)
            });
        });
        self.settings_anchor(ui, "computer keyboard", toggle.response.rect);
        let octave_row = ui.horizontal_wrapped(|ui| {
            ui.label("octave");
            if ui
                .small_button("−")
                .help("OCTAVE DOWN", "z on the computer keyboard.")
                .clicked()
            {
                self.computer_keyboard_shift_octave(-1);
            }
            ui.monospace(format!("C{}", 4 + self.keyboard_octave));
            if ui
                .small_button("+")
                .help("OCTAVE UP", "x on the computer keyboard.")
                .clicked()
            {
                self.computer_keyboard_shift_octave(1);
            }
            ui.separator();
            ui.label("velocity");
            if ui
                .small_button("−")
                .help("SOFTER", "c on the computer keyboard.")
                .clicked()
            {
                self.computer_keyboard_set_velocity(
                    self.computer_velocity.saturating_sub(10).max(1),
                );
            }
            let mut velocity = self.computer_velocity;
            if ui
                .add(
                    egui::DragValue::new(&mut velocity)
                        .range(1..=127)
                        .speed(1.0),
                )
                .help("VELOCITY", "note strength for new computer-key notes.")
                .changed()
            {
                self.computer_keyboard_set_velocity(velocity);
            }
            if ui
                .small_button("+")
                .help("LOUDER", "v on the computer keyboard.")
                .clicked()
            {
                self.computer_keyboard_set_velocity(
                    self.computer_velocity.saturating_add(10).min(127),
                );
            }
        });
        self.settings_anchor(ui, "octave", octave_row.response.rect);
        self.settings_anchor(ui, "velocity", octave_row.response.rect);
        self.computer_keyboard_diagram(ui);
        ui.add_space(6.0);
        let layout_top = ui.cursor().top();
        eg_group_row(ui, "key layout", None);
        ui.small("click a note, then press the key that should play it. z x c v stay on octave and velocity.");
        ui.horizontal_wrapped(|ui| {
            for semitone in 0..COMPUTER_KEY_NOTES {
                let key = self.computer_key_map[semitone];
                let label = format!("{} {}", Self::computer_note_name(semitone), key.name());
                let armed = self.computer_key_remap == Some(semitone);
                if eg_key(
                    ui,
                    ("computer-remap", semitone),
                    Vec2::new(58.0, 24.0),
                    &label,
                    armed,
                    EgKeyStyle::Toggle,
                )
                .help("REMAP", "press this to choose another key for the note.")
                .clicked()
                {
                    self.computer_key_remap = if armed { None } else { Some(semitone) };
                }
            }
        });
        if let Some(semitone) = self.computer_key_remap {
            ui.colored_label(
                EG_AMBER,
                format!(
                    "press a key for {} · escape cancels",
                    Self::computer_note_name(semitone)
                ),
            );
            let mut pressed = None;
            ui.input_mut(|input| {
                if let Some(index) = input.events.iter().position(|event| {
                    matches!(
                        event,
                        egui::Event::Key { pressed: true, repeat: false, modifiers, .. }
                            if !modifiers.any()
                    )
                }) && let egui::Event::Key { key, .. } = input.events.remove(index)
                {
                    pressed = Some(key);
                }
            });
            if pressed == Some(egui::Key::Escape) {
                self.computer_key_remap = None;
            } else if let Some(key) = pressed {
                match self.computer_keyboard_assign(semitone, key) {
                    Ok(()) => {
                        self.computer_key_remap = None;
                        self.status = format!(
                            "{} now plays {}",
                            key.name(),
                            Self::computer_note_name(semitone)
                        );
                    }
                    Err(error) => self.error = Some(error),
                }
            }
        }
        if ui
            .button("reset layout")
            .help("RESET", "restore a s d f g h j k and w e t y u.")
            .clicked()
        {
            self.computer_keyboard_reset_layout();
            self.computer_key_remap = None;
        }
        self.settings_anchor(
            ui,
            "key layout",
            Rect::from_min_max(
                Pos2::new(ui.min_rect().left(), layout_top),
                Pos2::new(ui.min_rect().right(), ui.min_rect().bottom()),
            ),
        );
        ui.add_space(8.0);
        let learn_top = ui.cursor().top();
        eg_group_row(ui, "midi learn", None);
        ui.small("ctrl+m opens the mappings panel. arm a target here or there, then move a control on a remote-enabled port. armed targets save into this project; global transport mappings live in the mappings panel.");
        ui.horizontal_wrapped(|ui| {
            if eg_key(
                ui,
                "settings-midi-map",
                Vec2::new(104.0, 28.0),
                "MAPPINGS",
                self.midi_mappings_panel,
                EgKeyStyle::Toggle,
            )
            .help("MAPPINGS", "show the mapping list and the learn targets.")
            .clicked()
            {
                self.midi_mappings_panel = !self.midi_mappings_panel;
            }
            if eg_key(
                ui,
                "settings-midi-arm-mixer",
                Vec2::new(104.0, 28.0),
                "+ MIXER",
                false,
                EgKeyStyle::Toggle,
            )
            .help(
                "MAP MIXER",
                "arm the selected track's volume for the next hardware control.",
            )
            .clicked()
            {
                self.midi_arm_target(MidiLearnArm {
                    target: MidiTarget::Param(AutomationTarget::Volume),
                    edit: None,
                    global: false,
                });
                self.status =
                    "move a control on a remote port to map the selected track's volume".into();
            }
            if eg_key(
                ui,
                "settings-midi-arm-device",
                Vec2::new(104.0, 28.0),
                "+ DEVICE",
                false,
                EgKeyStyle::Toggle,
            )
            .help(
                "MAP DEVICE",
                "arm the selected track's first device parameter.",
            )
            .clicked()
            {
                if let Some(target) = self
                    .selected_track
                    .and_then(|id| self.midi_first_device_target(id))
                {
                    self.midi_arm_target(MidiLearnArm {
                        target: MidiTarget::Param(target),
                        edit: None,
                        global: false,
                    });
                    self.status =
                        "move a control on a remote port to map the device parameter".into();
                } else {
                    self.error = Some("the selected track has no mappable device".into());
                }
            }
            ui.menu_button(eg_legend("+ TRANSPORT"), |ui| {
                eg_menu_body(ui);
                for action in TransportAction::TRANSPORT {
                    if ui.button(action.label()).clicked() {
                        self.midi_arm_target(MidiLearnArm {
                            target: MidiTarget::Transport(action),
                            edit: None,
                            global: false,
                        });
                        self.status = format!("move a control to map {}", action.label());
                        ui.close();
                    }
                }
            })
            .response
            .help(
                "TRANSPORT",
                "arm a transport action for the next hardware control. saved in this project.",
            );
        });
        let mut resolved = None;
        if let Some(conflict) = &self.midi_learn_conflict {
            ui.colored_label(
                EG_AMBER,
                format!(
                    "conflict · {} · CH {} · {} is already mapped",
                    conflict.port,
                    conflict.channel + 1,
                    conflict.control.label()
                ),
            );
            ui.horizontal_wrapped(|ui| {
                if ui
                    .small_button("replace existing")
                    .help(
                        "REPLACE",
                        "unlearn the existing mapping(s) and use this control for the new target.",
                    )
                    .clicked()
                {
                    resolved = Some(MidiConflictChoice::Replace);
                }
                if ui
                    .small_button("add alongside")
                    .help(
                        "ADD ALONGSIDE",
                        "keep the existing mapping(s) and add this one too.",
                    )
                    .clicked()
                {
                    resolved = Some(MidiConflictChoice::AddAlongside);
                }
                if ui
                    .small_button("cancel")
                    .help("CANCEL", "leave every mapping as it was.")
                    .clicked()
                {
                    resolved = Some(MidiConflictChoice::Cancel);
                }
            });
        }
        if let Some(choice) = resolved {
            self.midi_resolve_conflict(choice);
        } else if let Some(confirmed) = &self.midi_learn_confirmed
            && self.midi_learn.is_none()
        {
            ui.label(
                egui::RichText::new(format!("learned · {confirmed}"))
                    .font(eg_mono(9.5))
                    .color(EG_EMBER),
            );
        }
        if let Some(arm) = self.midi_learn.clone() {
            ui.horizontal_wrapped(|ui| {
                let label = match arm.target {
                    MidiTarget::Transport(action) => action.label(),
                    MidiTarget::Param(target) => target.label().to_owned(),
                };
                ui.colored_label(EG_EMBER, format!("waiting for control · {label}"));
                if ui
                    .small_button("cancel")
                    .help("CANCEL", "stop waiting for a control.")
                    .clicked()
                {
                    self.midi_learn = None;
                }
            });
        }
        self.settings_anchor(
            ui,
            "midi learn",
            Rect::from_min_max(
                Pos2::new(ui.min_rect().left(), learn_top),
                Pos2::new(ui.min_rect().right(), ui.min_rect().bottom()),
            ),
        );
        ui.add_space(8.0);
        self.midi_input_status(ui);
    }

    /// Live input summary shared by Settings > MIDI and the mapping panel:
    /// what is connected, where notes go and why they may stay silent.
    fn midi_input_status(&mut self, ui: &mut egui::Ui) {
        eg_group_row(ui, "midi inputs", None);
        let ports = Self::midi_input_ports();
        let connected = self.midi_connections.len();
        ui.small(format!(
            "{} port(s) visible · {connected} connected",
            ports.len()
        ));
        if ports.is_empty() {
            ui.weak("no alsa midi inputs found. plug a controller in, or check its driver.");
        }
        for entry in &ports {
            let port = &entry.live;
            let setting = self.midi_port_setting(&entry.stable);
            let open = self.midi_connections.contains_key(port);
            let ambiguous = ports
                .iter()
                .filter(|other| other.stable == entry.stable)
                .count()
                > 1;
            let flags = match (setting.track, setting.remote, setting.sync) {
                (false, false, false) => "off".to_owned(),
                (track, remote, sync) => {
                    let mut flags = Vec::new();
                    if track {
                        flags.push("track");
                    }
                    if remote {
                        flags.push("remote");
                    }
                    if sync {
                        flags.push("clock");
                    }
                    flags.join(" · ")
                }
            };
            ui.horizontal_wrapped(|ui| {
                ui.monospace(format!(
                    "{port} · {} · {flags}",
                    if open { "open" } else { "closed" }
                ));
                if let Some((at, last)) = self.midi_port_last.get(port)
                    && at.elapsed() < Duration::from_secs(2)
                {
                    ui.label(
                        egui::RichText::new(format!("last {last}"))
                            .font(eg_mono(9.5))
                            .color(EG_EMBER),
                    );
                    ui.ctx().request_repaint_after(Duration::from_millis(120));
                } else if let Some(reason) = self.midi_port_reason(entry, ambiguous) {
                    ui.label(egui::RichText::new(reason).font(eg_mono(9.5)).color(EG_ASH));
                } else if let Some(track) = self
                    .midi_selected_track_id()
                    .and_then(|id| self.project.tracks.iter().find(|track| track.id == id))
                {
                    ui.label(
                        egui::RichText::new(format!("notes → {}", track.name))
                            .font(eg_mono(9.5))
                            .color(EG_ASH),
                    );
                }
            });
        }
        if let Some(reason) = self.midi_silence_reason_for_selection() {
            ui.colored_label(EG_AMBER, reason);
        }
        if ui
            .button("open devices for hardware ports")
            .help("DEVICES", "enable track, remote or clock per port.")
            .clicked()
        {
            self.open_settings(SettingsSection::Devices);
        }
    }

    /// The computer keyboard as a virtual MIDI port (K). The A-K row plays
    /// the selected MIDI track, Z/X shift the octave and C/V set velocity.
    /// Notes travel the same router, recording and hardware-throw path as a
    /// hardware port.
    fn computer_keyboard_input(&mut self, ctx: &egui::Context) {
        let typing = ctx.wants_keyboard_input();
        let focused = ctx.input(|input| input.focused);
        if !self.computer_keyboard {
            if !typing
                && focused
                && !self.settings.open
                && self.computer_key_remap.is_none()
                && self.piano_tool_dialog.is_none()
                && self.new_project_prompt.is_none()
                && ctx.input(|input| input.key_pressed(egui::Key::K))
                && !ctx.input(|input| input.modifiers.any())
            {
                self.set_computer_keyboard(true);
                self.status =
                    "computer keyboard midi on: a-k plays, z/x octave, c/v velocity".into();
            }
            return;
        }
        // Losing focus, typing into a field, a modal window or remap mode ends
        // every held note; the instrument must never be left ringing after the
        // keys go away.
        let blocked = typing
            || !focused
            || self.settings.open
            || self.computer_key_remap.is_some()
            || self.piano_tool_dialog.is_some()
            || self.new_project_prompt.is_some();
        if blocked {
            self.computer_keyboard_release_all();
            return;
        }
        // A track change moves the destination. Release the notes that went
        // to the previous node before any new note can use the new one.
        let target = self.midi_selected_node();
        if self
            .computer_keyboard_held
            .values()
            .any(|held| Some(held.2) != target)
        {
            self.computer_keyboard_release_all();
        }
        let command = ctx.input(|input| input.modifiers.command);
        if ctx.input(|input| input.key_pressed(egui::Key::Z) && !input.modifiers.command) {
            self.computer_keyboard_shift_octave(-1);
        }
        if ctx.input(|input| input.key_pressed(egui::Key::X) && !input.modifiers.command) {
            self.computer_keyboard_shift_octave(1);
        }
        if ctx.input(|input| input.key_pressed(egui::Key::C) && !input.modifiers.command) {
            self.computer_keyboard_set_velocity(self.computer_velocity.saturating_sub(10).max(1));
        }
        if ctx.input(|input| input.key_pressed(egui::Key::V) && !input.modifiers.command) {
            self.computer_keyboard_set_velocity(self.computer_velocity.saturating_add(10).min(127));
        }
        // A modifier means a menu or editor shortcut, not a performance.
        let performance =
            !command && !ctx.input(|input| input.modifiers.ctrl || input.modifiers.alt);
        let base = 60 + i32::from(self.keyboard_octave) * 12;
        for semitone in 0..COMPUTER_KEY_NOTES {
            let key = self.computer_key_map[semitone];
            let note = (base + semitone as i32).clamp(0, 127) as u8;
            let pressed = ctx.input(|input| input.key_pressed(key));
            let down = ctx.input(|input| input.key_down(key));
            let held = self.computer_keyboard_held.get(&key).copied();
            if pressed && held.is_none() && down && performance {
                let velocity = self.computer_velocity;
                if let Some(node) = target {
                    self.computer_keyboard_note(node, note, velocity, true);
                    self.computer_keyboard_held
                        .insert(key, (note, velocity, node));
                }
            } else if !down && let Some((held_note, _, node)) = held {
                self.computer_keyboard_note(node, held_note, 0, false);
                self.computer_keyboard_held.remove(&key);
            }
        }
    }

    fn computer_keyboard_note(&mut self, node: u32, note: u8, velocity: u8, on: bool) {
        if on {
            // Auditioning while stopped must open the monitoring stream before
            // the first note, or the first chord stays silent until Play.
            self.start_monitor_driver();
        }
        let time_ns = live_clock_ns();
        let event = if on {
            MidiInputEvent::NoteOn {
                channel: 0,
                note,
                velocity,
            }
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
            retrigger_release: None,
            delivery_id: 0,
        });
    }

    /// Release every held computer note through the normal routed release
    /// path, so hardware throw, MIDI take recording and held-node ownership
    /// all see the release. After the notes, lift sustain once per node.
    fn computer_keyboard_release_all(&mut self) {
        let held = std::mem::take(&mut self.computer_keyboard_held);
        let mut nodes: Vec<u32> = Vec::new();
        for &(note, _, node) in held.values() {
            self.computer_keyboard_note(node, note, 0, false);
            if !nodes.contains(&node) {
                nodes.push(node);
            }
        }
        for node in nodes {
            self.computer_keyboard_sustain_release(node);
        }
    }

    /// Sustain-off for one node through the same mirror the input thread
    /// updates, so an external instrument and a MIDI take see it too.
    fn computer_keyboard_sustain_release(&mut self, node: u32) {
        let time_ns = live_clock_ns();
        let delivered = self.midi_send(node, 0, LiveMidiMessage::Sustain(0));
        self.apply_routed_midi(RoutedMidi {
            port: "Computer keyboard".into(),
            event: MidiInputEvent::Sustain {
                channel: 0,
                value: 0,
            },
            time_ns,
            node: Some(node),
            delivered,
            retrigger_release: None,
            delivery_id: 0,
        });
    }

    fn midi_send_external_cc121_resets(&mut self, port: &str, channel: u8, member: bool) -> bool {
        let mut events = vec![
            MidiInputEvent::PitchBend {
                channel,
                value: 8192,
            },
            MidiInputEvent::ControlChange {
                channel,
                controller: 1,
                value: 0,
            },
            MidiInputEvent::ChannelPressure { channel, value: 0 },
            MidiInputEvent::Sustain { channel, value: 0 },
            MidiInputEvent::ControlChange {
                channel,
                controller: 11,
                value: 127,
            },
        ];
        if member {
            events.push(MidiInputEvent::ControlChange {
                channel,
                controller: 74,
                value: 64,
            });
        }
        events.push(MidiInputEvent::ControlChange {
            channel,
            controller: 121,
            value: 0,
        });
        for event in events {
            if !self.midi_send_to(port, channel, event) {
                return false;
            }
        }
        true
    }

    fn midi_take_frame_at(&self, delivery_ns: u64) -> Option<u64> {
        if let Some(plan) = self.midi_take.as_ref().and_then(|take| take.timing) {
            self.driver.as_ref().and_then(|driver| {
                let telemetry = driver.telemetry();
                let start = telemetry
                    .recording_start
                    .load(Ordering::Acquire)
                    .checked_sub(1)?;
                let clock = telemetry.live_clock()?;
                let event = clock
                    .clock
                    .ref_frame
                    .saturating_add_signed(clock.clock.offset_at(delivery_ns, clock.latency));
                event
                    .checked_sub(start)
                    .map(|offset| plan.start.saturating_add(offset))
            })
        } else {
            Some(self.midi_event_frame(delivery_ns))
        }
    }

    fn live_delivery_rejections(
        &self,
    ) -> Option<Arc<daw_engine::live_midi::LiveDeliveryRejections>> {
        self.midi_live
            .delivery_rejections
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .or_else(|| {
                self.midi_live
                    .sender
                    .lock()
                    .ok()
                    .and_then(|slot| slot.as_ref().map(LiveMidiSender::delivery_rejections))
            })
    }

    fn reset_hardware_controllers(
        &mut self,
        routed: &RoutedMidi,
        channel: u8,
        routed_destinations: &[(u32, u8)],
    ) {
        let member = self.midi_mpe_recording && channel > 0;
        let source_key = (Arc::clone(&routed.port), channel);
        let saved_node = self.midi_sustain_node.get(&source_key).copied();
        let saved_key = (Arc::clone(&routed.port), channel, EXTERNAL_SUSTAIN_KEY);
        let saved_external = self.midi_external_held.get(&saved_key).cloned();
        let mut nodes: Vec<u32> = routed_destinations.iter().map(|&(node, _)| node).collect();
        if let Some(node) = routed.node
            && !nodes.contains(&node)
        {
            nodes.push(node);
        }
        if let Some(node) = saved_node
            && !nodes.contains(&node)
        {
            nodes.push(node);
        }
        let mut routes: Vec<(String, u8)> = Vec::new();
        let mut failed_ports: std::collections::BTreeSet<String> = Default::default();
        for node in nodes {
            let route = if Some(node) == saved_node
                && let Some(saved) = saved_external.as_ref()
            {
                Some(saved.clone())
            } else {
                self.midi_track_for_node(Some(node))
                    .and_then(|id| self.midi_track_out(id))
                    .map(|route| (route.port, route.channel.min(15)))
            };
            let Some((port, output_channel)) = route else {
                continue;
            };
            if routes
                .iter()
                .any(|(existing, channel)| existing == &port && *channel == output_channel)
            {
                continue;
            }
            routes.push((port.clone(), output_channel));
            if !self.midi_send_external_cc121_resets(&port, output_channel, member) {
                failed_ports.insert(daw_core::midi_map::stable_midi_port_name(&port).to_owned());
                self.midi_schedule_output_panic(&port);
            }
        }
        if let Some((saved_port, _)) = saved_external.as_ref() {
            let stable = daw_core::midi_map::stable_midi_port_name(saved_port);
            if failed_ports.contains(stable) || saved_node.is_none() {
                self.midi_schedule_output_panic(saved_port);
            } else {
                self.midi_external_held.remove(&saved_key);
            }
        }
    }

    /// Release external-instrument obligations for a live event the engine
    /// rejected. Admission rejection must not strand a hardware voice or pedal.
    fn release_rejected_hardware(&mut self, routed: &RoutedMidi, destinations: &[(u32, u8)]) {
        match routed.event {
            MidiInputEvent::NoteOn { channel, note, .. } => {
                let key = (Arc::clone(&routed.port), channel, note);
                if let Some((port, output_channel)) = self.midi_external_held.get(&key).cloned() {
                    if !self.midi_send_to(
                        &port,
                        output_channel,
                        MidiInputEvent::NoteOff { channel, note },
                    ) {
                        self.midi_schedule_output_panic(&port);
                    }
                    self.midi_external_held.remove(&key);
                }
                if self.session_record_target.is_none() {
                    self.midi_held.remove(&key);
                }
            }
            MidiInputEvent::NoteOff { channel, note } => {
                let key = (Arc::clone(&routed.port), channel, note);
                if let Some((port, output_channel)) = self.midi_external_held.get(&key).cloned() {
                    if self.midi_send_to(
                        &port,
                        output_channel,
                        MidiInputEvent::NoteOff { channel, note },
                    ) {
                        self.midi_external_held.remove(&key);
                    } else {
                        self.midi_schedule_output_panic(&port);
                    }
                }
            }
            MidiInputEvent::Sustain { channel, value } if value < 64 => {
                let key = (Arc::clone(&routed.port), channel, EXTERNAL_SUSTAIN_KEY);
                if let Some((port, output_channel)) = self.midi_external_held.get(&key).cloned() {
                    if self.midi_send_to(
                        &port,
                        output_channel,
                        MidiInputEvent::Sustain { channel, value: 0 },
                    ) {
                        self.midi_external_held.remove(&key);
                    } else {
                        self.midi_schedule_output_panic(&port);
                    }
                } else if let Some(track_id) = self.midi_track_for_node(routed.node)
                    && let Some(route) = self.midi_track_out(track_id)
                    && !self
                        .midi_send_hardware(&route, MidiInputEvent::Sustain { channel, value: 0 })
                {
                    self.midi_schedule_output_panic(&route.port);
                }
            }
            MidiInputEvent::AllNotesOff { .. } => self.midi_close_outputs(),
            MidiInputEvent::ControlChange {
                channel,
                controller: 121,
                ..
            } => self.reset_hardware_controllers(routed, channel, destinations),
            _ => {}
        }
    }

    fn rollback_rejected_deliveries(&mut self) {
        self.reconcile_live_midi_expression();
        let Some(rejections) = self.live_delivery_rejections() else {
            return;
        };
        let rejected = rejections.take_newly_rejected();
        if rejected.is_empty() {
            return;
        }
        if let Some(take) = self.midi_take.as_mut() {
            take.rollback_deliveries(&rejected);
        }
        self.error = Some("audio engine queue rejected live midi input".into());
    }

    /// Ownership reassignment restores the destination's neutral/owned
    /// controller state immediately before the new owner's first event. Mirror
    /// those synthetic transitions into the active take and live snapshots at
    /// the same ordered position as the original event stream.
    fn apply_synthetic_restore(&mut self, notice: SyntheticRestoreNotice) {
        use daw_engine::live_plugin::LiveMidiMessage;
        let SyntheticRestoreNotice {
            stamp,
            port,
            source_channel,
            effective,
            node,
            message,
        } = notice;
        let registry = self.live_delivery_rejections();
        let delivery_id = stamp.sequence.saturating_add(1);
        if registry
            .as_ref()
            .is_some_and(|rejections| rejections.is_rejected(delivery_id))
        {
            return;
        }
        match message {
            LiveMidiMessage::PitchBend(value) => {
                self.update_live_midi_expression(
                    node,
                    &port,
                    source_channel,
                    delivery_id,
                    MidiExpressionChange::Pitch(value),
                );
            }
            LiveMidiMessage::ChannelPressure(value) => {
                self.update_live_midi_expression(
                    node,
                    &port,
                    source_channel,
                    delivery_id,
                    MidiExpressionChange::Pressure(value),
                );
            }
            LiveMidiMessage::ControlChange(74, value) => {
                self.update_live_midi_expression(
                    node,
                    &port,
                    source_channel,
                    delivery_id,
                    MidiExpressionChange::Timbre(value),
                );
            }
            _ => {}
        }
        let Some(take) = self.midi_take.as_ref() else {
            return;
        };
        if Self::track_midi_node(take.track_id).ok() != Some(node) {
            return;
        }
        let Some(frame) = self.midi_take_frame_at(stamp.delivery_ns) else {
            return;
        };
        if let Some(take) = self.midi_take.as_mut() {
            if !take.begin_take_delivery(delivery_id, registry.as_ref()) {
                self.midi_overflow.store(true, Ordering::Release);
                return;
            }
            let _ = take.capture_message_tracked(
                CapturedMidi {
                    time_ns: stamp.delivery_ns,
                    channel: source_channel,
                    message,
                    position: CapturePosition::Stopped,
                    port,
                    effective_channel: Some(effective),
                    sequence: stamp.sequence,
                    restore: true,
                    delivery_id,
                },
                frame,
                delivery_id,
            );
        }
    }

    /// Mirror what the input thread did with one message: held notes,
    /// sustain, retries for undelivered messages, hardware MIDI output and
    /// the recording, at the frame the message played.
    fn apply_routed_midi(&mut self, routed: RoutedMidi) {
        let delivery_ns = routed.time_ns;
        self.apply_routed_midi_stamped(routed, delivery_ns, None);
    }

    fn apply_routed_midi_stamped(
        &mut self,
        routed: RoutedMidi,
        delivery_ns: u64,
        sequence: Option<u64>,
    ) {
        let routed_member = match routed.event {
            MidiInputEvent::NoteOn { channel, note, .. } => self.midi_live.take_note_route_at(
                &routed.port,
                routed.time_ns,
                sequence,
                channel,
                note,
            ),
            _ => None,
        };
        if routed_member == Some(RoutedMemberOutcome::Rejected) {
            self.error = Some(
                "midi member channels are all in use (15 active groups); note rejected to keep voices independent"
                    .into(),
            );
            if let MidiInputEvent::NoteOn { channel, note, .. } = routed.event {
                let key = (Arc::clone(&routed.port), channel, note);
                if let Some((port, output_channel)) = self.midi_external_held.get(&key).cloned() {
                    if !self.midi_send_to(
                        &port,
                        output_channel,
                        MidiInputEvent::NoteOff { channel, note },
                    ) {
                        self.midi_schedule_output_panic(&port);
                    }
                    self.midi_external_held.remove(&key);
                }
                if self.session_record_target.is_none() {
                    self.midi_held.remove(&key);
                }
            }
            return;
        }
        let routed_channel = match routed_member {
            Some(RoutedMemberOutcome::Channel(channel)) => Some(channel),
            _ => None,
        };
        let routed_destinations: Vec<(u32, u8)> = match routed.event {
            MidiInputEvent::AllNotesOff { channel } => self.midi_live.take_control_routes_at(
                &routed.port,
                routed.time_ns,
                sequence,
                channel,
                2,
                0,
            ),
            MidiInputEvent::ControlChange {
                channel,
                controller: 121,
                ..
            } => self.midi_live.take_control_routes_at(
                &routed.port,
                routed.time_ns,
                sequence,
                channel,
                1,
                121,
            ),
            _ => Vec::new(),
        };
        let take_node = self
            .midi_take
            .as_ref()
            .and_then(|take| Self::track_midi_node(take.track_id).ok());
        let routed_controls: Vec<u8> = if !routed_destinations.is_empty() {
            routed_destinations
                .iter()
                .filter(|(node, _)| take_node.is_none_or(|target| target == *node))
                .map(|&(_, effective)| effective)
                .collect()
        } else if take_node.is_some_and(|target| routed.node != Some(target)) {
            Vec::new()
        } else {
            match routed.event {
                MidiInputEvent::Sustain { channel, .. } => self
                    .midi_live
                    .take_control_route_at(&routed.port, routed.time_ns, sequence, channel, 0, 64)
                    .into_iter()
                    .collect(),
                MidiInputEvent::ControlChange {
                    channel,
                    controller,
                    ..
                } if controller != 121 => self
                    .midi_live
                    .take_control_routes_at(
                        &routed.port,
                        routed.time_ns,
                        sequence,
                        channel,
                        1,
                        controller,
                    )
                    .into_iter()
                    .map(|(_, effective)| effective)
                    .collect(),
                _ => Vec::new(),
            }
        };
        let take_route_matches = if !routed_destinations.is_empty() {
            routed_destinations
                .iter()
                .any(|(node, _)| take_node.is_none_or(|target| target == *node))
        } else {
            routed.node.is_none() || take_node.is_none_or(|target| routed.node == Some(target))
        };
        let registry = if routed.delivery_id == 0 {
            None
        } else {
            self.live_delivery_rejections()
        };
        let lost_release_targets_take = match routed.event {
            MidiInputEvent::NoteOn { .. } => {
                routed.retrigger_release.is_some() && routed.retrigger_release == take_node
            }
            MidiInputEvent::NoteOff { .. }
            | MidiInputEvent::AllNotesOff { .. }
            | MidiInputEvent::Sustain { value: 0..=63, .. }
            | MidiInputEvent::ControlChange {
                controller: 121, ..
            } => take_route_matches,
            _ => false,
        };
        let release_on_rejection =
            routed.delivered && routed.delivery_id != 0 && lost_release_targets_take;
        if registry
            .as_ref()
            .is_some_and(|rejections| rejections.is_rejected(routed.delivery_id))
        {
            self.error = Some("audio engine queue rejected live midi input".into());
            // Only a lost release or controller reset can strand state on the
            // node. Rejected attacks and expression changes are rolled back
            // without silencing it.
            if let Some(node) = routed.node
                && matches!(
                    routed.event,
                    MidiInputEvent::NoteOff { .. }
                        | MidiInputEvent::AllNotesOff { .. }
                        | MidiInputEvent::ControlChange { controller: 121, .. }
                )
            {
                self.midi_pending_panics.insert(node);
            }
            self.release_rejected_hardware(&routed, &routed_destinations);
            let release_frame = if release_on_rejection {
                self.midi_take_frame_at(delivery_ns)
            } else {
                None
            };
            if let Some(take) = self.midi_take.as_mut() {
                let _ = take.rollback_delivery(routed.delivery_id);
                if let Some(frame) = release_frame
                    && !take.record_take_edit(0, TakeEdit::ReleaseAll(frame))
                {
                    self.midi_overflow.store(true, Ordering::Release);
                }
            }
            return;
        }
        let session_take = self.session_record_target.is_some();
        if routed.delivered
            && let Some(node) = routed.node
        {
            self.show_live_midi_expression_route(node, &routed.port);
        }
        let slot_event = self.session_record_target.is_none_or(|slot| {
            routed.delivered
                && (matches!(routed.event, MidiInputEvent::AllNotesOff { .. })
                    || Self::track_midi_node(slot.track)
                        .ok()
                        .is_some_and(|node| routed.node == Some(node)))
        });
        // The rejected release can target the recorded Session slot even
        // when the new attack belongs to another track.
        let mut frame = if slot_event || release_on_rejection {
            self.midi_take_frame_at(delivery_ns)
        } else {
            None
        };
        if frame.is_some()
            && let Some(take) = self.midi_take.as_mut()
            && !take.begin_take_delivery(routed.delivery_id, registry.as_ref())
        {
            // Stop admitting recording edits, but still process hardware
            // releases below. The next poll performs normal overflow recovery.
            self.midi_overflow.store(true, Ordering::Release);
            frame = None;
        }
        if release_on_rejection
            && let Some(at) = frame
            && let Some(take) = self.midi_take.as_mut()
            && !take.record_take_edit(routed.delivery_id, TakeEdit::ReleaseOnRejection(at))
        {
            self.midi_overflow.store(true, Ordering::Release);
            frame = None;
        }
        if !slot_event {
            frame = None;
        }
        // The sender already tracks the precise release destinations for
        // recovery, including a retrigger's old node. Repeating recovery
        // from the UI notice would also silence unrelated notes on a lost
        // controller or on the new destination of a failed retrigger.
        // Hardware throw: a live message to a track with a MIDI out route is
        // sent to the external instrument. Remember the output that received a
        // note so its release follows the same route even if the track
        // selection or route changes before the key comes up.
        match routed.event {
            MidiInputEvent::NoteOn { channel, note, .. } => {
                let key = (Arc::clone(&routed.port), channel, note);
                let off = MidiInputEvent::NoteOff { channel, note };
                if let Some((old_port, old_channel)) = self.midi_external_held.get(&key).cloned() {
                    if !self.midi_send_to(&old_port, old_channel, off) {
                        self.midi_schedule_output_panic(&old_port);
                    }
                    self.midi_external_held.remove(&key);
                }
                if let Some(track_id) = self.midi_track_for_node(routed.node)
                    && let Some(route) = self.midi_track_out(track_id)
                    && !self.midi_output_recovery_pending(&route.port)
                    && self.midi_send_hardware(&route, routed.event)
                {
                    self.midi_external_held
                        .insert(key, (route.port, route.channel.min(15)));
                }
            }
            MidiInputEvent::NoteOff { channel, note, .. } => {
                let key = (Arc::clone(&routed.port), channel, note);
                if let Some((port, output_channel)) = self.midi_external_held.get(&key).cloned() {
                    if self.midi_send_to(&port, output_channel, routed.event) {
                        self.midi_external_held.remove(&key);
                    } else {
                        self.midi_schedule_output_panic(&port);
                    }
                }
            }
            MidiInputEvent::PolyPressure { channel, note, .. } => {
                if let Some((port, output_channel)) = self
                    .midi_external_held
                    .get(&(Arc::clone(&routed.port), channel, note))
                    .cloned()
                    && !self.midi_send_to(&port, output_channel, routed.event)
                {
                    self.midi_schedule_output_panic(&port);
                }
            }
            MidiInputEvent::AllNotesOff { .. } => {
                // A controller panic must silence external instruments too.
                self.midi_close_outputs();
            }
            MidiInputEvent::Sustain { channel, value } => {
                if value >= 64 {
                    if routed.delivered
                        && let Some(track_id) = self.midi_track_for_node(routed.node)
                        && let Some(route) = self.midi_track_out(track_id)
                        && self.midi_send_hardware(&route, routed.event)
                    {
                        self.midi_external_held.insert(
                            (Arc::clone(&routed.port), channel, EXTERNAL_SUSTAIN_KEY),
                            (route.port, route.channel.min(15)),
                        );
                    }
                } else {
                    let key = (Arc::clone(&routed.port), channel, EXTERNAL_SUSTAIN_KEY);
                    if let Some((out_port, out_channel)) =
                        self.midi_external_held.get(&key).cloned()
                    {
                        if self.midi_send_to(&out_port, out_channel, routed.event) {
                            self.midi_external_held.remove(&key);
                        } else {
                            self.midi_schedule_output_panic(&out_port);
                        }
                    } else if let Some(track_id) = self.midi_track_for_node(routed.node)
                        && let Some(route) = self.midi_track_out(track_id)
                        && !self.midi_send_hardware(&route, routed.event)
                    {
                        self.midi_schedule_output_panic(&route.port);
                    }
                }
            }
            MidiInputEvent::ControlChange {
                channel,
                controller: 121,
                ..
            } => {
                self.reset_hardware_controllers(&routed, channel, &routed_destinations);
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
            MidiInputEvent::NoteOn {
                channel,
                note,
                velocity,
            } => {
                if let (Some(node), true) = (routed.node, routed.delivered) {
                    let accepted = if let Some(take) = self.midi_take.as_mut()
                        && let Some(frame) = frame
                    {
                        take.note_on_from_port_with_channel_tracked(
                            channel,
                            note,
                            velocity,
                            frame,
                            Arc::clone(&routed.port),
                            routed_channel,
                            routed.delivery_id,
                        )
                    } else {
                        true
                    };
                    if accepted {
                        let key = (Arc::clone(&routed.port), channel, note);
                        if !session_take {
                            self.midi_held.remove(&key);
                        }
                        self.midi_held.insert(key, node);
                    } else {
                        self.error = Some(
                            "midi member channels are all in use (15 active groups); note rejected to keep voices independent"
                                .into(),
                        );
                    }
                } else if !session_take {
                    self.midi_held
                        .remove(&(Arc::clone(&routed.port), channel, note));
                }
            }
            MidiInputEvent::NoteOff { channel, note } => {
                let held_key = (Arc::clone(&routed.port), channel, note);
                let mut port_release = false;
                let mut unowned_release = false;
                let released = if session_take {
                    if routed
                        .node
                        .is_some_and(|node| self.midi_held.get(&held_key) == Some(&node))
                    {
                        self.midi_held.remove(&held_key);
                    }
                    port_release = self
                        .midi_take
                        .as_ref()
                        .is_some_and(|take| take.holds_port_note(&routed.port, channel, note));
                    port_release
                } else if self.midi_take.is_some() {
                    port_release = self
                        .midi_take
                        .as_ref()
                        .is_some_and(|take| take.holds_port_note(&routed.port, channel, note));
                    unowned_release = self
                        .midi_take
                        .as_ref()
                        .is_some_and(|take| take.has_unowned_note(channel, note));
                    port_release || unowned_release
                } else {
                    self.midi_held.remove(&held_key).is_some()
                };
                if port_release {
                    self.midi_held.remove(&held_key);
                }
                if released
                    && let Some(take) = self.midi_take.as_mut()
                    && let Some(frame) = frame
                {
                    if port_release {
                        take.note_off_from_port_tracked(
                            channel,
                            note,
                            frame,
                            &routed.port,
                            routed.delivery_id,
                        );
                    } else if unowned_release {
                        take.note_off_tracked(channel, note, frame, routed.delivery_id);
                    }
                }
                if released
                    && !self
                        .midi_take
                        .as_ref()
                        .is_some_and(|take| take.has_note(channel, note))
                {
                    self.midi_held.remove(&held_key);
                }
            }
            MidiInputEvent::AllNotesOff { channel } => {
                if channel > 0 {
                    self.reset_live_midi_expression_port_channel(&routed.port, channel);
                }
                if let Some(take) = self.midi_take.as_mut()
                    && let Some(frame) = frame
                    && take_route_matches
                {
                    if channel > 0 {
                        take.reset_member_expression_from_port_tracked(
                            routed.delivery_id,
                            channel,
                            frame,
                            &routed.port,
                        );
                    }
                    if routed_controls.is_empty() {
                        if channel == 0 || !take.mpe_enabled {
                            take.reset_panic_lanes_tracked(
                                routed.delivery_id,
                                frame,
                                channel,
                                None,
                            );
                        }
                    } else {
                        for effective in &routed_controls {
                            take.reset_panic_lanes_tracked(
                                routed.delivery_id,
                                frame,
                                channel,
                                Some(*effective),
                            );
                        }
                    }
                    if channel > 0 {
                        take.clear_member_sustain_port_tracked(
                            routed.delivery_id,
                            channel,
                            &routed.port,
                        );
                    }
                }
                if let Some(take) = self.midi_take.as_mut()
                    && let Some(frame) = frame
                    && take_route_matches
                {
                    for note in 0..128u8 {
                        if take.holds_port_note(&routed.port, channel, note) {
                            take.note_off_from_port_tracked(
                                channel,
                                note,
                                frame,
                                &routed.port,
                                routed.delivery_id,
                            );
                            if !take.has_note(channel, note) {
                                self.midi_held
                                    .remove(&(Arc::clone(&routed.port), channel, note));
                            }
                        }
                    }
                } else if !session_take && take_route_matches {
                    let keys = self
                        .midi_held
                        .keys()
                        .filter(|(port, ch, _)| {
                            port.as_ref() == routed.port.as_ref() && *ch == channel
                        })
                        .cloned()
                        .collect::<Vec<_>>();
                    for key in keys {
                        self.midi_held.remove(&key);
                    }
                }
                self.midi_sustain_node
                    .remove(&(Arc::clone(&routed.port), channel));
            }
            MidiInputEvent::Sustain { channel, value } => {
                let key = (Arc::clone(&routed.port), channel);
                if routed.delivered && value >= 64 {
                    if let Some(node) = routed.node {
                        self.midi_sustain_node.insert(key, node);
                    }
                } else if value < 64 {
                    self.midi_sustain_node.remove(&key);
                }
                if routed.delivered
                    && take_route_matches
                    && let Some(take) = self.midi_take.as_mut()
                    && let Some(frame) = frame
                {
                    if take.mpe_enabled && channel > 0 {
                        if let Some(effective) = routed_controls.first().copied() {
                            take.member_controller_tracked(
                                routed.delivery_id,
                                effective,
                                ControllerTarget::Cc(64),
                                u16::from(value),
                                frame,
                            );
                            take.set_member_sustain_tracked(
                                routed.delivery_id,
                                channel,
                                &routed.port,
                                Some(effective),
                                value,
                            );
                        }
                    } else {
                        take.controller_tracked(
                            routed.delivery_id,
                            ControllerTarget::Cc(64),
                            u16::from(value),
                            frame,
                        );
                    }
                }
            }
            MidiInputEvent::PitchBend { channel, value } => {
                if routed.delivered {
                    if let Some(node) = routed.node {
                        self.update_live_midi_expression(
                            node,
                            &routed.port,
                            channel,
                            routed.delivery_id,
                            MidiExpressionChange::Pitch(value),
                        );
                    }
                    if let Some(take) = self.midi_take.as_mut()
                        && let Some(frame) = frame
                    {
                        if take.mpe_enabled && channel > 0 {
                            take.member_expression_from_port_tracked(
                                routed.delivery_id,
                                channel,
                                0,
                                value,
                                frame,
                                &routed.port,
                            );
                        } else {
                            take.prepare_expression_port_tracked(
                                routed.delivery_id,
                                channel,
                                &routed.port,
                            );
                            take.controller_tracked(
                                routed.delivery_id,
                                ControllerTarget::PitchBend,
                                value,
                                frame,
                            );
                        }
                    }
                }
            }
            MidiInputEvent::PolyPressure {
                channel,
                note,
                value,
            } => {
                if routed.delivered
                    && let Some(take) = self.midi_take.as_mut()
                    && let Some(frame) = frame
                {
                    take.prepare_expression_port_tracked(routed.delivery_id, channel, &routed.port);
                    take.poly_pressure_from_port_tracked(
                        routed.delivery_id,
                        channel,
                        note,
                        value,
                        frame,
                        &routed.port,
                    );
                }
            }
            MidiInputEvent::ChannelPressure { channel, value } => {
                if routed.delivered {
                    if let Some(node) = routed.node {
                        self.update_live_midi_expression(
                            node,
                            &routed.port,
                            channel,
                            routed.delivery_id,
                            MidiExpressionChange::Pressure(value),
                        );
                    }
                    if let Some(take) = self.midi_take.as_mut()
                        && let Some(frame) = frame
                    {
                        if take.mpe_enabled && channel > 0 {
                            take.member_expression_from_port_tracked(
                                routed.delivery_id,
                                channel,
                                1,
                                u16::from(value),
                                frame,
                                &routed.port,
                            );
                        } else {
                            take.prepare_expression_port_tracked(
                                routed.delivery_id,
                                channel,
                                &routed.port,
                            );
                            take.controller_tracked(
                                routed.delivery_id,
                                ControllerTarget::ChannelPressure,
                                u16::from(value),
                                frame,
                            );
                        }
                    }
                }
            }
            MidiInputEvent::ControlChange {
                channel,
                controller,
                value,
            } => {
                if routed.delivered && take_route_matches {
                    if controller == 121 {
                        self.reset_live_midi_expression_port_channel(&routed.port, channel);
                        if let Some(take) = self.midi_take.as_mut()
                            && let Some(frame) = frame
                        {
                            take.reset_member_expression_from_port_tracked(
                                routed.delivery_id,
                                channel,
                                frame,
                                &routed.port,
                            );
                            if routed_controls.is_empty() {
                                if channel == 0 || !take.mpe_enabled {
                                    take.reset_cc121_lanes_tracked(
                                        routed.delivery_id,
                                        frame,
                                        channel,
                                        None,
                                    );
                                }
                            } else {
                                for effective in &routed_controls {
                                    take.reset_cc121_lanes_tracked(
                                        routed.delivery_id,
                                        frame,
                                        channel,
                                        Some(*effective),
                                    );
                                }
                            }
                            if channel > 0 {
                                take.clear_member_sustain_port_tracked(
                                    routed.delivery_id,
                                    channel,
                                    &routed.port,
                                );
                            }
                        }
                        self.midi_sustain_node
                            .remove(&(Arc::clone(&routed.port), channel));
                    } else {
                        if controller == 74
                            && let Some(node) = routed.node
                        {
                            self.update_live_midi_expression(
                                node,
                                &routed.port,
                                channel,
                                routed.delivery_id,
                                MidiExpressionChange::Timbre(value),
                            );
                        }
                        if let Some(take) = self.midi_take.as_mut()
                            && let Some(frame) = frame
                        {
                            take.prepare_expression_port_tracked(
                                routed.delivery_id,
                                channel,
                                &routed.port,
                            );
                            if take.mpe_enabled && channel > 0 && controller == 74 {
                                take.member_expression_from_port_tracked(
                                    routed.delivery_id,
                                    channel,
                                    2,
                                    u16::from(value),
                                    frame,
                                    &routed.port,
                                );
                            } else if take.mpe_enabled && channel > 0 {
                                if let Some(effective) = routed_controls.first().copied() {
                                    take.member_controller_tracked(
                                        routed.delivery_id,
                                        effective,
                                        ControllerTarget::Cc(controller),
                                        u16::from(value),
                                        frame,
                                    );
                                }
                            } else {
                                take.controller_tracked(
                                    routed.delivery_id,
                                    ControllerTarget::Cc(controller),
                                    u16::from(value),
                                    frame,
                                );
                            }
                        }
                    }
                }
            }
            MidiInputEvent::ProgramChange { channel, program } => {
                if let (Some(node), Some(driver)) = (routed.node, self.driver.as_mut()) {
                    let _ = driver.controller().immediate(EngineCommand::ProgramChange {
                        node,
                        channel,
                        program,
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
        ui.weak("track sends notes to the selected or armed midi track; remote feeds midi learn; clock follows tempo. ports reconnect when plugged back in.");
        let mut mpe_changed = false;
        ui.add_enabled_ui(self.midi_take.is_none(), |ui| {
            mpe_changed = ui.checkbox(&mut self.midi_mpe_recording, eg_legend("MPE LOWER ZONE"))
                .help("MPE LOWER ZONE", "record pitch, pressure and timbre on member channels 2–16 with each note. channel 1 remains the master. match the track pitch-bend range to your controller and leave its input channel any or channel 1. this setting lasts for this app session.").changed();
        });
        if mpe_changed {
            self.restart_for_edit();
        }
        let ports = Self::midi_input_ports();
        let mut change: Option<(String, bool, bool, bool)> = None;
        let selected = self
            .midi_selected_track_id()
            .and_then(|id| self.project.tracks.iter().find(|track| track.id == id))
            .map(|track| track.name.clone());
        for entry in &ports {
            let name = &entry.live;
            let stable = &entry.stable;
            let setting = self.midi_port_setting(stable);
            let connected = self.midi_connections.contains_key(name);
            let ambiguous = ports.iter().filter(|other| other.stable == *stable).count() > 1;
            ui.horizontal(|ui| {
                let label = if connected { format!("{name} · on") } else { format!("{name} · off") };
                ui.add_sized(Vec2::new(260.0, 18.0), egui::Label::new(egui::RichText::new(label).font(eg_mono(10.0))))
                    .help("MIDI PORT", "alsa client:port name plus the live client:port address. the part after the colon is a port, not a device model: a din interface port does not reveal which synth is plugged into it. your settings are saved under the stable name without the trailing address and follow it across reconnects. two connected ports sharing that name stay quiet until one is unplugged.");
                let mut track = setting.track;
                let mut remote = setting.remote;
                let mut sync = setting.sync;
                if ui.checkbox(&mut track, eg_legend("TRACK")).help("TRACK", "play this port's notes on the selected or armed midi track, honouring its port and channel filter.").changed()
                    | ui.checkbox(&mut remote, eg_legend("REMOTE")).help("REMOTE", "send this port to midi learn and the saved mappings.").changed()
                    | ui.checkbox(&mut sync, eg_legend("CLOCK IN")).help("CLOCK IN", "follow this port’s tempo and transport.").changed()
                {
                    change = Some((stable.clone(), track, remote, sync));
                }
            });
            let mut line = if ambiguous {
                "same name as another connected port · quiet until one is unplugged".to_owned()
            } else if is_virtual_midi_loop(stable) {
                "virtual loop · enabling track can double notes".to_owned()
            } else {
                String::new()
            };
            if let Some((at, last)) = self.midi_port_last.get(name)
                && at.elapsed() < Duration::from_secs(2)
            {
                if !line.is_empty() {
                    line.push_str(" · ");
                }
                line.push_str(&format!("last {last}"));
                ui.ctx().request_repaint_after(Duration::from_millis(120));
            } else if let Some(reason) = self.midi_port_reason(entry, ambiguous) {
                if !line.is_empty() {
                    line.push_str(" · ");
                }
                line.push_str(&reason);
            } else if let Some(selected) = &selected {
                if !line.is_empty() {
                    line.push_str(" · ");
                }
                line.push_str(&format!("notes → {selected}"));
            }
            if let Some(error) = self.midi_port_errors.get(name) {
                ui.colored_label(EG_REC, format!("{}: {error}", stable))
                    .help("MIDI ERROR", "the port could not be opened. check the driver or close the other app using it.");
            } else if !line.is_empty() {
                ui.small(line);
            }
        }
        if let Some((name, track, remote, sync)) = change {
            self.midi_set_port_flag(&name, track, remote, sync);
        }
        if let Some(bpm) = self.clock_input_bpm {
            ui.small(format!("incoming clock {bpm:.2} BPM"));
        }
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
        if in_settings
            && ui
                .button("all notes off")
                .help("ALL NOTES OFF", "release every held midi note.")
                .clicked()
        {
            self.midi_release_held_notes();
        }
        ui.separator();
        eg_group_row(ui, "midi clock out", None);
        let mut outputs = Self::midi_output_ports();
        for name in self.midi_clock_outputs.keys() {
            if !outputs.contains(name) {
                outputs.push(name.clone());
            }
        }
        for name in outputs {
            ui.horizontal(|ui| {
                let mut enabled = self.midi_clock_outputs.contains_key(&name);
                if ui.checkbox(&mut enabled, &name).changed() {
                    if enabled {
                        match crate::midi_clock_out::ClockPort::open(name.clone()) {
                            Ok(mut output) => {
                                output.offset_ms =
                                    self.midi_clock_offsets.get(&name).copied().unwrap_or(0);
                                self.midi_clock_outputs.insert(name.clone(), output);
                            }
                            Err(error) => {
                                self.error = Some(error);
                            }
                        }
                    } else {
                        self.midi_clock_outputs.remove(&name);
                    }
                }
                if let Some(output) = self.midi_clock_outputs.get_mut(&name)
                    && ui
                        .add(
                            egui::DragValue::new(&mut output.offset_ms)
                                .range(-250..=250)
                                .prefix("offset ")
                                .suffix(" ms"),
                        )
                        .changed()
                {
                    self.midi_clock_offsets
                        .insert(name.clone(), output.offset_ms);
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
            self.project
                .tracks
                .iter()
                .any(|track| track.id == *id && track.kind == TrackKind::Midi)
        }) else {
            ui.weak("select a midi track to set its input port and channel.");
            return;
        };
        eg_group_row(ui, "track midi input", None);
        let ports: Vec<String> = Self::midi_input_ports()
            .into_iter()
            .map(|entry| entry.stable)
            .collect();
        let mut current = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.midi_input.clone())
            .unwrap_or_default();
        // A project saved with an old live address is shown by its stable name.
        if let Some(saved) = current.port.take() {
            current.port = Some(daw_core::midi_map::stable_midi_port_name(&saved).to_owned());
        }
        let mut next = current.clone();
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("rustie_track_midi_port")
                .selected_text(current.port.as_deref().unwrap_or("all ports"))
                .width(240.0)
                .show_ui(ui, |ui| {
                    eg_menu_body(ui);
                    if ui
                        .selectable_label(current.port.is_none(), "all ports")
                        .clicked()
                    {
                        next.port = None;
                    }
                    for name in &ports {
                        if ui
                            .selectable_label(current.port.as_deref() == Some(name), name)
                            .clicked()
                        {
                            next.port = Some(name.clone());
                        }
                    }
                });
            let channel_text = current.channel.map_or_else(
                || "all channels".to_owned(),
                |channel| format!("channel {}", channel + 1),
            );
            egui::ComboBox::from_id_salt("rustie_track_midi_channel")
                .selected_text(channel_text)
                .width(150.0)
                .show_ui(ui, |ui| {
                    eg_menu_body(ui);
                    if ui
                        .selectable_label(current.channel.is_none(), "all channels")
                        .clicked()
                    {
                        next.channel = None;
                    }
                    for channel in 0..16u8 {
                        let label = format!("channel {}", channel + 1);
                        if ui
                            .selectable_label(current.channel == Some(channel), label)
                            .clicked()
                        {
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
            self.project
                .tracks
                .iter()
                .any(|track| track.id == *id && track.kind == TrackKind::Midi)
        }) else {
            return;
        };
        eg_group_row(ui, "midi out · external instrument", None);
        let outputs = Self::midi_output_ports();
        let current = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.midi_out.clone());
        let mut next = current
            .clone()
            .map(|route| MidiOutRoute {
                port: daw_core::midi_map::stable_midi_port_name(&route.port).to_owned(),
                ..route
            })
            .unwrap_or(MidiOutRoute {
                port: String::new(),
                channel: 0,
                return_input: None,
                return_offset_ms: 0.0,
            });
        let mut changed = false;
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("rustie_midi_out_port")
                .selected_text(if next.port.is_empty() {
                    "no midi out"
                } else {
                    &next.port
                })
                .width(240.0)
                .show_ui(ui, |ui| {
                    eg_menu_body(ui);
                    if ui
                        .selectable_label(next.port.is_empty(), "no midi out")
                        .clicked()
                    {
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
            if ui
                .add(
                    egui::DragValue::new(&mut channel)
                        .range(1..=16)
                        .speed(0.1)
                        .custom_formatter(|value, _| format!("CH {value:.0}")),
                )
                .changed()
            {
                next.channel = (channel.clamp(1, 16) - 1) as u8;
                changed = true;
            }
        });
        if !next.port.is_empty() {
            let sources = self.input_devices_snapshot();
            let return_name = next
                .return_input
                .clone()
                .unwrap_or_else(|| "no return input".to_owned());
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("rustie_external_return")
                    .selected_text(&return_name)
                    .width(240.0)
                    .show_ui(ui, |ui| {
                        eg_menu_body(ui);
                        if ui
                            .selectable_label(next.return_input.is_none(), "no return input")
                            .clicked()
                        {
                            next.return_input = None;
                            changed = true;
                        }
                        if let Some(Ok(sources)) = sources.as_ref() {
                            for source in sources {
                                let id = source.saved_id().into_owned();
                                if ui
                                    .selectable_label(
                                        next.return_input.as_deref() == Some(id.as_str()),
                                        &source.label,
                                    )
                                    .clicked()
                                {
                                    next.return_input = Some(id);
                                    changed = true;
                                }
                            }
                        }
                    });
                let mut offset = next.return_offset_ms;
                if ui
                    .add(
                        egui::DragValue::new(&mut offset)
                            .range(0.0..=500.0)
                            .speed(0.5)
                            .suffix(" ms")
                            .custom_formatter(|value, _| format!("{value:.1} ms")),
                    )
                    .changed()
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
            self.midi_commit_out_route(track_id, current, next);
        }
    }

    /// Commit an external-instrument route selected by the devices editor,
    /// panicking the original output before any old pedal/note obligation can
    /// be forgotten.
    fn midi_commit_out_route(
        &mut self,
        track_id: u64,
        current: Option<MidiOutRoute>,
        next: MidiOutRoute,
    ) {
        let previous = current.filter(|route| !route.port.is_empty());
        if let Some(track) = self.project.track_mut(track_id) {
            track.midi_out = (!next.port.is_empty()).then_some(next);
            self.dirty = true;
        }
        if let Some(previous) = previous
            && self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .and_then(|track| track.midi_out.as_ref())
                .is_none_or(|route| {
                    daw_core::midi_map::stable_midi_port_name(&route.port)
                        != daw_core::midi_map::stable_midi_port_name(&previous.port)
                        || route.channel != previous.channel
                })
        {
            self.midi_panic_output(&previous.port);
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
        let name = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == midi_track_id)
            .map_or("external".to_owned(), |track| track.name.clone());
        let return_name = format!("{name} return");
        let existing = self
            .project
            .tracks
            .iter()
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
        self.status = format!(
            "{return_name} records the external instrument with {:.1} ms offset",
            route.return_offset_ms
        );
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
        assert_eq!(
            decode_midi_message(&[0xb5, 64, 127]),
            Some(MidiInputEvent::Sustain {
                channel: 5,
                value: 127
            })
        );
        assert_eq!(
            decode_midi_message(&[0xb5, 64, 0]),
            Some(MidiInputEvent::Sustain {
                channel: 5,
                value: 0
            })
        );
        assert_eq!(
            decode_midi_message(&[0xe5, 1, 65]),
            Some(MidiInputEvent::PitchBend {
                channel: 5,
                value: 8321
            })
        );
        assert_eq!(decode_midi_message(&[0xe5, 128, 65]), None);
    }

    #[test]
    fn mpe_lower_zone_accepts_member_channels_through_a_master_channel_filter() {
        let mut studio = Studio::with_sample_rate(48_000);
        let track_id = studio.selected_track.unwrap();
        let track = studio.project.track_mut(track_id).unwrap();
        track.midi_input = Some(daw_core::midi_map::TrackMidiInput {
            port: Some("Port".into()),
            channel: Some(0),
        });
        studio.midi_ports.insert(
            "Port".into(),
            MidiPortSetting {
                track: true,
                ..Default::default()
            },
        );
        let targets = Arc::new(std::sync::Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        studio
            .midi_port_targets
            .insert("Port".into(), Arc::clone(&targets));
        let node = Studio::track_midi_node(track_id).unwrap();
        studio.midi_mpe_recording = false;
        studio.sync_live_midi();
        assert_eq!(targets.lock().unwrap()[1].0, NO_MIDI_NODE);
        studio.midi_mpe_recording = true;
        studio.sync_live_midi();
        let table = targets.lock().unwrap();
        assert_eq!(table[0].0, node);
        for channel in 1..16 {
            assert_eq!(table[channel].0, node, "member channel {channel}");
        }
    }

    #[test]
    fn active_midi_take_records_member_expression_through_routed_input() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Take", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.next_id = 10;
        studio.midi_mpe_recording = true;
        let node = Studio::track_midi_node(1).unwrap();
        let routed = |event| RoutedMidi {
            port: Arc::from("Test"),
            event,
            time_ns: 0,
            node: Some(node),
            delivered: true,
            retrigger_release: None,
            delivery_id: 0,
        };
        // Pre-record live snapshots now come through the persistent route/
        // port/channel store rather than direct array writes.
        studio.apply_routed_midi(routed(MidiInputEvent::PitchBend {
            channel: 1,
            value: 9_000,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::ChannelPressure {
            channel: 1,
            value: 20,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value: 70,
        }));
        let take = studio.initial_midi_take(1, 0, None);
        studio.midi_take = Some(take);
        studio.playhead_frame = 0;
        studio.apply_routed_midi(routed(MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        }));
        studio.playhead_frame = 12_000;
        studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value: 100,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::PolyPressure {
            channel: 1,
            note: 60,
            value: 55,
        }));
        // A filtered/remote event that was not delivered to the track must
        // not change the live snapshot or the active take.
        studio.apply_routed_midi(RoutedMidi {
            port: Arc::from("Filtered"),
            event: MidiInputEvent::PitchBend {
                channel: 1,
                value: 12_288,
            },
            time_ns: 0,
            node: None,
            delivered: false,
            retrigger_release: None,
            delivery_id: 0,
        });
        studio.apply_routed_midi(RoutedMidi {
            port: Arc::from("Filtered"),
            event: MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 20,
            },
            time_ns: 0,
            node: None,
            delivered: false,
            retrigger_release: None,
            delivery_id: 0,
        });
        studio.apply_routed_midi(RoutedMidi {
            port: Arc::from("Filtered"),
            event: MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 90,
            },
            time_ns: 0,
            node: None,
            delivered: false,
            retrigger_release: None,
            delivery_id: 0,
        });
        assert_eq!(studio.midi_mpe_pitch[1], 9000);
        assert_eq!(studio.midi_mpe_timbre[1], 100);
        assert_eq!(studio.midi_mpe_pressure[1], 20);
        studio.playhead_frame = 24_000;
        studio.apply_routed_midi(routed(MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        }));
        studio.finish_midi_take();
        let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected a MIDI clip")
        };
        let expression = midi.notes[0].expression.as_ref().unwrap();
        assert_eq!(expression.channel, Some(1));
        assert_eq!(
            expression
                .pitch
                .iter()
                .map(|point| point.value)
                .collect::<Vec<_>>(),
            [9000]
        );
        assert_eq!(expression.pressure.last().unwrap().value, 55);
        assert_eq!(expression.timbre.last().unwrap().value, 100);
    }

    #[test]
    fn live_expression_snapshots_reset_on_disconnect_and_route_change() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Routes", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "A", TrackKind::Midi));
        studio
            .project
            .tracks
            .push(Track::new(2, "B", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        let node_a = Studio::track_midi_node(1).unwrap();
        let node_b = Studio::track_midi_node(2).unwrap();
        let delivered = |port: &str, node: u32, event| RoutedMidi {
            port: Arc::from(port),
            event,
            time_ns: 0,
            node: Some(node),
            delivered: true,
            retrigger_release: None,
            delivery_id: 0,
        };
        studio.apply_routed_midi(delivered(
            "Port A",
            node_a,
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 12_288,
            },
        ));
        studio.apply_routed_midi(delivered(
            "Port A",
            node_a,
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 80,
            },
        ));
        studio.apply_routed_midi(delivered(
            "Port A",
            node_a,
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 110,
            },
        ));
        assert_eq!(studio.midi_mpe_pitch[1], 12_288);
        assert_eq!(studio.midi_mpe_pressure[1], 80);
        assert_eq!(studio.midi_mpe_timbre[1], 110);

        // A different route must start from neutral expression state, not A's.
        studio.apply_routed_midi(delivered(
            "Port B",
            node_b,
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 90,
            },
        ));
        assert_eq!(studio.midi_mpe_pitch[1], 8192);
        assert_eq!(studio.midi_mpe_pressure[1], 0);
        assert_eq!(studio.midi_mpe_timbre[1], 90);

        studio.apply_routed_midi(delivered(
            "Port B",
            node_b,
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 12_288,
            },
        ));
        studio.apply_routed_midi(delivered(
            "Port B",
            node_b,
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 70,
            },
        ));
        studio.midi_disconnect_port("Port B", true);
        assert_eq!(studio.midi_mpe_pitch[1], 8192);
        assert_eq!(studio.midi_mpe_pressure[1], 0);
        assert_eq!(studio.midi_mpe_timbre[1], 64);

        studio.selected_track = Some(1);
        studio.sync_live_midi();
        studio.apply_routed_midi(delivered(
            "Port A",
            node_a,
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 12_288,
            },
        ));
        assert_eq!(studio.midi_mpe_pitch[1], 12_288);
        studio.selected_track = Some(2);
        studio.sync_live_midi();
        assert_eq!(
            studio.midi_mpe_pitch[1], 8192,
            "selected-track route change must clear stale expression snapshots"
        );
        assert_eq!(studio.midi_mpe_pressure[1], 0);
        assert_eq!(studio.midi_mpe_timbre[1], 64);
    }

    #[test]
    fn active_midi_take_separates_expression_by_input_port() {
        for session in [false, true] {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = Project::new("Ports", Tempo::default());
            studio
                .project
                .tracks
                .push(Track::new(1, "Keys", TrackKind::Midi));
            studio.selected_track = Some(1);
            studio.midi_mpe_recording = true;
            studio.next_id = 10;
            studio.view = if session {
                View::Session
            } else {
                View::Arrangement
            };
            if session {
                studio.session_record_target = Some(SessionRecordTarget {
                    track: 1,
                    scene: 1,
                    overdub: None,
                    bars: None,
                });
            }
            let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
            take.mpe_enabled = true;
            studio.midi_take = Some(take);
            let node = Studio::track_midi_node(1).unwrap();
            let routed = |port: &str, event| RoutedMidi {
                port: Arc::from(port),
                event,
                time_ns: 0,
                node: Some(node),
                delivered: true,
                retrigger_release: None,
                delivery_id: 0,
            };
            studio.playhead_frame = 0;
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::PitchBend {
                    channel: 1,
                    value: 10_000,
                },
            ));
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 90,
                },
            ));
            studio.playhead_frame = 12_000;
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
            ));
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::PitchBend {
                    channel: 1,
                    value: 12_288,
                },
            ));
            studio.playhead_frame = 24_000;
            studio.apply_routed_midi(routed(
                "Port B",
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 64,
                    velocity: 100,
                },
            ));
            studio.playhead_frame = 48_000;
            studio.apply_routed_midi(routed(
                "Port B",
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 64,
                },
            ));
            let (_, clip, _) = studio.midi_take.take().unwrap().finish(48_000);
            let first = clip.notes.iter().find(|note| note.velocity == 90).unwrap();
            let second = clip.notes.iter().find(|note| note.velocity == 100).unwrap();
            let a = first.expression.as_ref().unwrap();
            let b = second.expression.as_ref().unwrap();
            assert_eq!(
                a.pitch[0].value, 10_000,
                "same-port pre-note gesture must be preserved (session={session})"
            );
            assert_eq!(
                b.pitch[0].value, 8192,
                "new port must not inherit the previous port's bend (session={session})"
            );
            assert_eq!(b.pressure[0].value, 0);
            assert_eq!(b.timbre[0].value, 64);
        }
    }

    #[test]
    fn delivered_cc121_resets_routed_recording_expression() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Reset", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        studio.midi_take = Some(take);
        let node = Studio::track_midi_node(1).unwrap();
        let routed = |event| RoutedMidi {
            port: Arc::from("Port A"),
            event,
            time_ns: 0,
            node: Some(node),
            delivered: true,
            retrigger_release: None,
            delivery_id: 0,
        };
        studio.playhead_frame = 0;
        studio.apply_routed_midi(routed(MidiInputEvent::PitchBend {
            channel: 1,
            value: 12_288,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::ChannelPressure {
            channel: 1,
            value: 80,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
            channel: 1,
            controller: 74,
            value: 110,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 90,
        }));
        studio.playhead_frame = 12_000;
        studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
            channel: 1,
            controller: 121,
            value: 0,
        }));
        assert_eq!(studio.midi_mpe_pitch[1], 8192);
        assert_eq!(studio.midi_mpe_pressure[1], 0);
        assert_eq!(studio.midi_mpe_timbre[1], 64);
        studio.playhead_frame = 24_000;
        studio.apply_routed_midi(routed(MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        }));
        studio.playhead_frame = 48_000;
        studio.apply_routed_midi(routed(MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        }));
        let (_, clip, _) = studio.midi_take.take().unwrap().finish(48_000);
        let first = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
        let second = clip.notes.iter().find(|note| note.pitch == 64).unwrap();
        let a = first.expression.as_ref().unwrap();
        let b = second.expression.as_ref().unwrap();
        assert_eq!(
            a.pitch.last().unwrap().value,
            8192,
            "held note must record the CC121 reset to neutral pitch"
        );
        assert_eq!(a.pressure.last().unwrap().value, 0);
        assert_eq!(a.timbre.last().unwrap().value, 64);
        assert_eq!(b.pitch[0].value, 8192);
        assert_eq!(b.pressure[0].value, 0);
        assert_eq!(b.timbre[0].value, 64);
        use daw_core::model::NoteExpressionKind;
        let events = a.events(first.duration.ticks());
        let pitch: Vec<u16> = events
            .iter()
            .filter_map(|(_, kind)| match kind {
                NoteExpressionKind::Pitch(value) => Some(*value),
                _ => None,
            })
            .collect();
        assert!(pitch.contains(&12_288));
        let reset = pitch
            .iter()
            .position(|value| *value == 8192)
            .expect("neutral pitch after reset");
        assert!(
            pitch[..reset].iter().all(|value| *value == 12_288),
            "pitch ramped before CC121: {pitch:?}"
        );
        assert!(pitch[reset..].iter().all(|value| *value == 8192));
        let pressure: Vec<u8> = events
            .iter()
            .filter_map(|(_, kind)| match kind {
                NoteExpressionKind::Pressure(value) => Some(*value),
                _ => None,
            })
            .collect();
        let reset = pressure
            .iter()
            .position(|value| *value == 0)
            .expect("neutral pressure after reset");
        assert!(
            pressure[..reset].iter().all(|value| *value == 80),
            "pressure ramped before CC121: {pressure:?}"
        );
        assert!(pressure[reset..].iter().all(|value| *value == 0));
        let timbre: Vec<u8> = events
            .iter()
            .filter_map(|(_, kind)| match kind {
                NoteExpressionKind::Timbre(value) => Some(*value),
                _ => None,
            })
            .collect();
        let reset = timbre
            .iter()
            .position(|value| *value == 64)
            .expect("neutral timbre after reset");
        assert!(
            timbre[..reset].iter().all(|value| *value == 110),
            "timbre ramped before CC121: {timbre:?}"
        );
        assert!(timbre[reset..].iter().all(|value| *value == 64));
    }

    #[test]
    fn interleaved_input_ports_keep_held_member_notes_isolated() {
        for session in [false, true] {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = Project::new("Ports", Tempo::default());
            studio
                .project
                .tracks
                .push(Track::new(1, "Keys", TrackKind::Midi));
            studio.selected_track = Some(1);
            studio.midi_mpe_recording = true;
            studio.next_id = 10;
            studio.view = if session {
                View::Session
            } else {
                View::Arrangement
            };
            if session {
                studio.session_record_target = Some(SessionRecordTarget {
                    track: 1,
                    scene: 1,
                    overdub: None,
                    bars: None,
                });
            }
            let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
            take.mpe_enabled = true;
            studio.midi_take = Some(take);
            let node = Studio::track_midi_node(1).unwrap();
            let routed = |port: &str, event| RoutedMidi {
                port: Arc::from(port),
                event,
                time_ns: 0,
                node: Some(node),
                delivered: true,
                retrigger_release: None,
                delivery_id: 0,
            };
            studio.playhead_frame = 0;
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 90,
                },
            ));
            studio.apply_routed_midi(routed(
                "Port B",
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 64,
                    velocity: 100,
                },
            ));
            studio.playhead_frame = 12_000;
            studio.apply_routed_midi(routed(
                "Port B",
                MidiInputEvent::PitchBend {
                    channel: 1,
                    value: 12_288,
                },
            ));
            studio.apply_routed_midi(routed(
                "Port B",
                MidiInputEvent::ChannelPressure {
                    channel: 1,
                    value: 70,
                },
            ));
            studio.apply_routed_midi(routed(
                "Port B",
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 74,
                    value: 110,
                },
            ));
            studio.playhead_frame = 18_000;
            studio.apply_routed_midi(routed(
                "Port B",
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 121,
                    value: 0,
                },
            ));
            studio.playhead_frame = 24_000;
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::PitchBend {
                    channel: 1,
                    value: 9_000,
                },
            ));
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::ChannelPressure {
                    channel: 1,
                    value: 80,
                },
            ));
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 74,
                    value: 120,
                },
            ));
            studio.playhead_frame = 36_000;
            studio.apply_routed_midi(routed(
                "Port B",
                MidiInputEvent::PitchBend {
                    channel: 1,
                    value: 7_000,
                },
            ));
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::PitchBend {
                    channel: 1,
                    value: 13_000,
                },
            ));
            studio.playhead_frame = 48_000;
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
            ));
            studio.apply_routed_midi(routed(
                "Port B",
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 64,
                },
            ));
            let (_, clip, _) = studio.midi_take.take().unwrap().finish(48_000);
            let first = clip.notes.iter().find(|note| note.velocity == 90).unwrap();
            let second = clip.notes.iter().find(|note| note.velocity == 100).unwrap();
            let a = first.expression.as_ref().unwrap();
            let b = second.expression.as_ref().unwrap();
            let pitch_values = |expression: &daw_core::model::NoteExpression| {
                use daw_core::model::NoteExpressionKind;
                expression
                    .events(480_000)
                    .into_iter()
                    .filter_map(|(_, kind)| match kind {
                        NoteExpressionKind::Pitch(value) => Some(value),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let a_values = pitch_values(a);
            let b_values = pitch_values(b);
            assert!(
                a_values.contains(&9_000) && a_values.contains(&13_000),
                "A gestures missing (session={session}): {a_values:?}"
            );
            assert!(
                !a_values.contains(&12_288) && !a_values.contains(&7_000),
                "B gestures leaked into A (session={session}): {a_values:?}"
            );
            assert!(!a_values.contains(&7_000));
            assert!(
                b_values.contains(&12_288) && b_values.contains(&7_000),
                "B gestures missing (session={session}): {b_values:?}"
            );
            assert!(
                !b_values.contains(&9_000) && !b_values.contains(&13_000),
                "A gestures leaked into B (session={session}): {b_values:?}"
            );
            assert_eq!(
                a.pressure.last().unwrap().value,
                80,
                "A pressure isolated (session={session})"
            );
            assert_eq!(
                b.pressure.last().unwrap().value,
                0,
                "B reset isolated (session={session})"
            );
            assert_eq!(a.timbre.last().unwrap().value, 120);
            assert_eq!(b.timbre.last().unwrap().value, 64);
        }
    }

    #[test]
    fn retrospective_capture_isolates_interleaved_input_ports() {
        use daw_core::model::NoteExpressionKind;
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Ports", Tempo::from_bpm(120.0).unwrap());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        studio.sync_live_midi();
        let targets = Arc::clone(&studio.midi_live.targets);
        let router = |port: &str| {
            LiveMidiRouter::with_port(
                studio.midi_live.clone(),
                Arc::from(port),
                Arc::clone(&targets),
                Arc::new(std::sync::atomic::AtomicBool::new(true)),
            )
        };
        let mut a = router("Port A");
        let mut b = router("Port B");
        a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            0,
        );
        b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            0,
        );
        for event in [
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 12_288,
            },
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 70,
            },
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 110,
            },
        ] {
            b.route(event, 120_000_000);
        }
        b.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 121,
                value: 0,
            },
            180_000_000,
        );
        for event in [
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 9_000,
            },
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 80,
            },
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 120,
            },
        ] {
            a.route(event, 240_000_000);
        }
        b.route(
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 7_000,
            },
            300_000_000,
        );
        a.route(
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 13_000,
            },
            300_000_000,
        );
        a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            420_000_000,
        );
        b.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
            420_000_000,
        );
        studio.capture_recent_midi(600_000_000);
        let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected a MIDI clip")
        };
        let first = midi.notes.iter().find(|note| note.velocity == 90).unwrap();
        let second = midi.notes.iter().find(|note| note.velocity == 100).unwrap();
        let a_expr = first.expression.as_ref().unwrap();
        let b_expr = second.expression.as_ref().unwrap();
        let values = |expression: &daw_core::model::NoteExpression| {
            expression
                .events(first.duration.ticks())
                .into_iter()
                .filter_map(|(_, kind)| match kind {
                    NoteExpressionKind::Pitch(value) => Some(value),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let a_values = values(a_expr);
        let b_values = values(b_expr);
        assert!(
            a_values.contains(&9_000) && a_values.contains(&13_000),
            "A capture missing: {a_values:?}"
        );
        assert!(
            !a_values.contains(&12_288) && !a_values.contains(&7_000),
            "B leaked into A: {a_values:?}"
        );
        assert!(
            b_values.contains(&12_288) && b_values.contains(&7_000),
            "B capture missing: {b_values:?}"
        );
        assert!(
            !b_values.contains(&9_000) && !b_values.contains(&13_000),
            "A leaked into B: {b_values:?}"
        );
        assert_eq!(a_expr.pressure.last().unwrap().value, 80);
        assert_eq!(b_expr.pressure.last().unwrap().value, 0);
        assert_eq!(a_expr.timbre.last().unwrap().value, 120);
        assert_eq!(b_expr.timbre.last().unwrap().value, 64);
    }

    #[test]
    fn interleaved_identical_pitch_ports_stay_independent_in_active_takes() {
        for session in [false, true] {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = Project::new("Ports", Tempo::default());
            studio
                .project
                .tracks
                .push(Track::new(1, "Keys", TrackKind::Midi));
            studio.selected_track = Some(1);
            studio.midi_mpe_recording = true;
            studio.next_id = 10;
            studio.view = if session {
                View::Session
            } else {
                View::Arrangement
            };
            if session {
                studio.session_record_target = Some(SessionRecordTarget {
                    track: 1,
                    scene: 1,
                    overdub: None,
                    bars: None,
                });
            }
            let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
            take.mpe_enabled = true;
            studio.midi_take = Some(take);
            let node = Studio::track_midi_node(1).unwrap();
            let routed = |port: &str, event| RoutedMidi {
                port: Arc::from(port),
                event,
                time_ns: 0,
                node: Some(node),
                delivered: true,
                retrigger_release: None,
                delivery_id: 0,
            };
            studio.playhead_frame = 0;
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 90,
                },
            ));
            studio.playhead_frame = 12_000;
            studio.apply_routed_midi(routed(
                "Port B",
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100,
                },
            ));
            studio.playhead_frame = 18_000;
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::PolyPressure {
                    channel: 1,
                    note: 60,
                    value: 40,
                },
            ));
            studio.apply_routed_midi(routed(
                "Port B",
                MidiInputEvent::PolyPressure {
                    channel: 1,
                    note: 60,
                    value: 90,
                },
            ));
            studio.playhead_frame = 24_000;
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 121,
                    value: 0,
                },
            ));
            studio.playhead_frame = 30_000;
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::PolyPressure {
                    channel: 1,
                    note: 60,
                    value: 30,
                },
            ));
            studio.playhead_frame = 36_000;
            studio.apply_routed_midi(routed(
                "Port A",
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
            ));
            studio.playhead_frame = 48_000;
            studio.apply_routed_midi(routed(
                "Port B",
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
            ));
            let (_, clip, _) = studio.midi_take.take().unwrap().finish(48_000);
            let a = clip
                .notes
                .iter()
                .find(|note| note.velocity == 90)
                .expect("port A note survived (session={session})");
            let b = clip
                .notes
                .iter()
                .find(|note| note.velocity == 100)
                .expect("port B note survived (session={session})");
            assert_eq!((a.pitch, b.pitch), (60, 60));
            let ae = a.expression.as_ref().unwrap();
            let be = b.expression.as_ref().unwrap();
            assert_eq!(
                ae.channel,
                Some(1),
                "first port owns member channel 1 (session={session})"
            );
            assert_eq!(
                be.channel,
                Some(2),
                "second simultaneous port gets a distinct member channel (session={session})"
            );
            assert!(ae.pressure.iter().any(|point| point.value == 40));
            assert!(ae.pressure.iter().any(|point| point.value == 0));
            assert!(ae.pressure.iter().any(|point| point.value == 30));
            assert!(be.pressure.iter().any(|point| point.value == 90));
            assert!(!be.pressure.iter().any(|point| point.value == 40));
            assert!(!ae.pressure.iter().any(|point| point.value == 90));
            assert!(b.start.ticks() > a.start.ticks());
        }
    }

    #[test]
    fn retrospective_capture_isolates_identical_pitch_ports() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Ports", Tempo::from_bpm(120.0).unwrap());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        studio.sync_live_midi();
        let targets = Arc::clone(&studio.midi_live.targets);
        let router = |port: &str| {
            LiveMidiRouter::with_port(
                studio.midi_live.clone(),
                Arc::from(port),
                Arc::clone(&targets),
                Arc::new(std::sync::atomic::AtomicBool::new(true)),
            )
        };
        let mut a = router("Port A");
        let mut b = router("Port B");
        a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            0,
        );
        b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            0,
        );
        a.route(
            MidiInputEvent::PolyPressure {
                channel: 1,
                note: 60,
                value: 40,
            },
            100_000_000,
        );
        b.route(
            MidiInputEvent::PolyPressure {
                channel: 1,
                note: 60,
                value: 90,
            },
            150_000_000,
        );
        a.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 121,
                value: 0,
            },
            200_000_000,
        );
        a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            300_000_000,
        );
        b.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            400_000_000,
        );
        studio.capture_recent_midi(500_000_000);
        let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected a MIDI clip")
        };
        assert_eq!(
            midi.notes.len(),
            2,
            "both identical-pitch notes survive capture"
        );
        let a_note = midi.notes.iter().find(|note| note.velocity == 90).unwrap();
        let b_note = midi.notes.iter().find(|note| note.velocity == 100).unwrap();
        let ae = a_note.expression.as_ref().unwrap();
        let be = b_note.expression.as_ref().unwrap();
        assert_eq!(ae.channel, Some(1));
        assert_eq!(be.channel, Some(2));
        assert!(ae.pressure.iter().any(|point| point.value == 40));
        assert!(ae.pressure.iter().any(|point| point.value == 0));
        assert!(be.pressure.iter().any(|point| point.value == 90));
        assert!(!be.pressure.iter().any(|point| point.value == 40));
        assert!(a_note.duration.ticks() < b_note.duration.ticks());
    }

    #[test]
    fn interleaved_port_clip_exports_and_schedules_independent_member_channels() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Ports", Tempo::from_bpm(120.0).unwrap());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        studio.view = View::Arrangement;
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        studio.midi_take = Some(take);
        let node = Studio::track_midi_node(1).unwrap();
        let routed = |port: &str, event| RoutedMidi {
            port: Arc::from(port),
            event,
            time_ns: 0,
            node: Some(node),
            delivered: true,
            retrigger_release: None,
            delivery_id: 0,
        };
        studio.playhead_frame = 0;
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
        ));
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
        ));
        studio.playhead_frame = 12_000;
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 12_288,
            },
        ));
        studio.playhead_frame = 24_000;
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 9_000,
            },
        ));
        studio.playhead_frame = 36_000;
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 7_000,
            },
        ));
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 13_000,
            },
        ));
        studio.playhead_frame = 48_000;
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
        ));
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
        ));
        let (_, clip, duration) = studio.midi_take.take().unwrap().finish(48_000);
        let a = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
        let b = clip.notes.iter().find(|note| note.pitch == 64).unwrap();
        let ae = a.expression.as_ref().unwrap();
        let be = b.expression.as_ref().unwrap();
        assert_eq!(ae.channel, Some(1));
        assert_eq!(be.channel, Some(2));
        let clip_id = 100;
        studio.selected_clip = Some(clip_id);
        studio.project.tracks[0].clips.push(Clip {
            id: clip_id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(duration),
            kind: ClipKind::Midi(clip),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        let events = studio.compiled_midi_events();
        let live = |channel: u8, want: daw_engine::live_plugin::LiveMidiMessage| {
            events.iter().any(|(_, command)| {
                matches!(
                    command,
                    daw_engine::EngineCommand::LiveMidi { channel: ch, message, .. }
                        if *ch == channel && *message == want
                )
            })
        };
        assert!(live(
            1,
            daw_engine::live_plugin::LiveMidiMessage::PitchBend(13_000)
        ));
        assert!(live(
            2,
            daw_engine::live_plugin::LiveMidiMessage::PitchBend(7_000)
        ));
        assert!(!live(
            1,
            daw_engine::live_plugin::LiveMidiMessage::PitchBend(7_000)
        ));
        assert!(!live(
            2,
            daw_engine::live_plugin::LiveMidiMessage::PitchBend(13_000)
        ));
        assert!(live(
            1,
            daw_engine::live_plugin::LiveMidiMessage::NoteOn(60, 90)
        ));
        assert!(live(
            2,
            daw_engine::live_plugin::LiveMidiMessage::NoteOn(64, 100)
        ));
        let (bytes, _) = studio.midi_export_bytes(false).unwrap();
        let exported = daw_core::import_midi(&bytes).unwrap();
        let track1 = exported
            .tracks
            .iter()
            .find(|track| track.channel == 1)
            .expect("channel 1 track");
        let track2 = exported
            .tracks
            .iter()
            .find(|track| track.channel == 2)
            .expect("channel 2 track");
        let values = |track: &daw_core::midi_file::ImportedMidiTrack| {
            track
                .clip
                .notes
                .iter()
                .filter_map(|note| note.expression.as_ref())
                .flat_map(|expression| expression.pitch.iter().map(|point| point.value))
                .collect::<Vec<_>>()
        };
        assert!(values(track1).contains(&13_000));
        assert!(!values(track1).contains(&7_000));
        assert!(values(track2).contains(&7_000));
        assert!(!values(track2).contains(&13_000));
    }

    #[test]
    fn initial_member_snapshot_survives_another_port_playing_first() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Snapshots", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        take.mpe_pitch[1] = 13_000;
        take.mpe_pressure[1] = 80;
        take.mpe_timbre[1] = 100;
        let port_a: Arc<str> = Arc::from("Port A");
        take.mpe_port.fill(Some(Arc::clone(&port_a)));
        studio.midi_take = Some(take);
        let node = Studio::track_midi_node(1).unwrap();
        let routed = |port: &str, event| RoutedMidi {
            port: Arc::from(port),
            event,
            time_ns: 0,
            node: Some(node),
            delivered: true,
            retrigger_release: None,
            delivery_id: 0,
        };
        studio.playhead_frame = 0;
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
        ));
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
        ));
        studio.playhead_frame = 12_000;
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
        ));
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
        ));
        let (_, clip, _) = studio.midi_take.take().unwrap().finish(12_000);
        let a = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
        let b = clip.notes.iter().find(|note| note.pitch == 64).unwrap();
        let a = a.expression.as_ref().unwrap();
        let b = b.expression.as_ref().unwrap();
        assert_eq!(
            (a.pitch[0].value, a.pressure[0].value, a.timbre[0].value),
            (13_000, 80, 100),
            "Port A's initial non-neutral snapshot survived Port B playing first"
        );
        assert_eq!(
            (b.pitch[0].value, b.pressure[0].value, b.timbre[0].value),
            (8192, 0, 64),
            "Port B must start from neutral expression"
        );
    }

    #[test]
    fn master_channel_cc121_resets_poly_pressure_without_touching_members() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Master reset", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        studio.midi_take = Some(take);
        let node = Studio::track_midi_node(1).unwrap();
        let routed = |event| RoutedMidi {
            port: Arc::from("Port A"),
            event,
            time_ns: 0,
            node: Some(node),
            delivered: true,
            retrigger_release: None,
            delivery_id: 0,
        };
        studio.playhead_frame = 0;
        studio.apply_routed_midi(routed(MidiInputEvent::NoteOn {
            channel: 0,
            note: 60,
            velocity: 90,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::PolyPressure {
            channel: 0,
            note: 60,
            value: 100,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::NoteOn {
            channel: 1,
            note: 64,
            velocity: 100,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::PolyPressure {
            channel: 1,
            note: 64,
            value: 80,
        }));
        studio.playhead_frame = 12_000;
        studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
            channel: 0,
            controller: 121,
            value: 0,
        }));
        studio.playhead_frame = 24_000;
        studio.apply_routed_midi(routed(MidiInputEvent::NoteOff {
            channel: 0,
            note: 60,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::NoteOff {
            channel: 1,
            note: 64,
        }));
        let (_, clip, _) = studio.midi_take.take().unwrap().finish(24_000);
        let master = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
        let member = clip.notes.iter().find(|note| note.pitch == 64).unwrap();
        let master_expression = master
            .expression
            .as_ref()
            .expect("master pressure expression");
        let member_expression = member.expression.as_ref().unwrap();
        let reset_tick = studio.tick_at_frame(12_000);
        let master_pressure: Vec<_> = master_expression
            .pressure
            .iter()
            .map(|point| (point.tick, point.value))
            .collect();
        assert!(
            master_pressure
                .iter()
                .any(|&(tick, value)| tick < reset_tick && value == 100),
            "master pressure before reset: {master_pressure:?}"
        );
        assert_eq!(
            master_pressure.last().copied(),
            Some((reset_tick, 0)),
            "master CC121 must record a neutral pressure point: {master_pressure:?}"
        );
        assert_eq!(
            member_expression.pressure.last().map(|point| point.value),
            Some(80),
            "master CC121 must not reset an unaffected member channel"
        );
    }

    #[test]
    fn master_cc121_records_discrete_lane_resets_for_routed_and_retrospective_takes() {
        let assert_clip_resets = |clip: &MidiClip, label: &str| {
            let check = |target: ControllerTarget, old: u16, rest: u16| {
                let lane = clip
                    .controller(target)
                    .unwrap_or_else(|| panic!("{label}: missing lane {target:?}"));
                assert_eq!(
                    target.to_raw(lane.value_at(240).unwrap()),
                    old,
                    "{label}: {target:?} must hold its pre-reset value without a ramp"
                );
                assert_eq!(
                    target.to_raw(lane.value_at(480).unwrap()),
                    rest,
                    "{label}: {target:?} reset at the CC121 frame"
                );
                assert!(
                    lane.points.iter().any(|point| {
                        point.time.ticks() < 480 && target.to_raw(point.value) == old && point.step
                    }),
                    "{label}: missing anchored hold before reset for {target:?}: {:?}",
                    lane.points
                );
                assert!(
                    lane.points.iter().any(|point| {
                        point.time.ticks() == 480
                            && target.to_raw(point.value) == rest
                            && point.step
                    }),
                    "{label}: missing discrete reset point for {target:?}: {:?}",
                    lane.points
                );
                let values: Vec<u16> =
                    daw_core::clip_controller_events(std::slice::from_ref(lane), 960, true)
                        .into_iter()
                        .filter(|event| event.target == target)
                        .map(|event| event.raw)
                        .collect();
                assert!(
                    !values
                        .windows(2)
                        .any(|pair| { pair[0] != old && pair[0] != rest && pair[1] == rest }),
                    "{label}: {target:?} replay ramped toward reset before CC121: {values:?}"
                );
                assert!(
                    values.contains(&old) && values.contains(&rest),
                    "{values:?}"
                );
            };
            check(ControllerTarget::PitchBend, 12_288, 8192);
            check(ControllerTarget::ChannelPressure, 80, 0);
            check(ControllerTarget::Cc(1), 90, 0);
            check(ControllerTarget::Cc(64), 127, 0);
        };

        // Actual routed live path through an active take.
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Master lane resets", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        studio.midi_take = Some(take);
        let node = Studio::track_midi_node(1).unwrap();
        let routed = |event| RoutedMidi {
            port: Arc::from("Port A"),
            event,
            time_ns: 0,
            node: Some(node),
            delivered: true,
            retrigger_release: None,
            delivery_id: 0,
        };
        studio.playhead_frame = 0;
        studio.apply_routed_midi(routed(MidiInputEvent::NoteOn {
            channel: 0,
            note: 60,
            velocity: 90,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::PitchBend {
            channel: 0,
            value: 12_288,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::ChannelPressure {
            channel: 0,
            value: 80,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
            channel: 0,
            controller: 1,
            value: 90,
        }));
        studio.apply_routed_midi(routed(MidiInputEvent::Sustain {
            channel: 0,
            value: 127,
        }));
        studio.playhead_frame = 12_000;
        studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
            channel: 0,
            controller: 121,
            value: 0,
        }));
        studio.playhead_frame = 24_000;
        studio.apply_routed_midi(routed(MidiInputEvent::NoteOff {
            channel: 0,
            note: 60,
        }));
        let (_, routed_clip, _) = studio.midi_take.take().unwrap().finish(24_000);
        assert_clip_resets(&routed_clip, "routed");

        // Retrospective capture path reconstructs the same discrete rests.
        let mut retrospective = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        retrospective.mpe_enabled = true;
        let captured = |frame: u64, message: LiveMidiMessage| CapturedMidi {
            time_ns: frame,
            channel: 0,
            message,
            position: CapturePosition::Stopped,
            port: Arc::from("Port A"),
            effective_channel: None,
            sequence: 0,
            restore: false,
            delivery_id: 0,
        };
        assert!(retrospective.capture_message(captured(0, LiveMidiMessage::NoteOn(60, 90)), 0,));
        assert!(retrospective.capture_message(captured(0, LiveMidiMessage::PitchBend(12_288)), 0,));
        assert!(
            retrospective.capture_message(captured(0, LiveMidiMessage::ChannelPressure(80)), 0,)
        );
        assert!(
            retrospective.capture_message(captured(0, LiveMidiMessage::ControlChange(1, 90)), 0,)
        );
        assert!(retrospective.capture_message(captured(0, LiveMidiMessage::Sustain(127)), 0,));
        assert!(retrospective.capture_message(
            captured(12_000, LiveMidiMessage::ControlChange(121, 0)),
            12_000,
        ));
        assert!(
            retrospective.capture_message(captured(24_000, LiveMidiMessage::NoteOff(60)), 24_000,)
        );
        let (_, captured_clip, _) = retrospective.finish(24_000);
        assert_clip_resets(&captured_clip, "retrospective");
    }

    #[test]
    fn delivered_cc121_resets_poly_pressure_per_channel() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Reset", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        studio.midi_take = Some(take);
        let node = Studio::track_midi_node(1).unwrap();
        let routed = |event| RoutedMidi {
            port: Arc::from("Port A"),
            event,
            time_ns: 0,
            node: Some(node),
            delivered: true,
            retrigger_release: None,
            delivery_id: 0,
        };
        studio.playhead_frame = 0;
        for channel in [1, 2] {
            studio.apply_routed_midi(routed(MidiInputEvent::NoteOn {
                channel,
                note: 60,
                velocity: 90 + channel,
            }));
            studio.apply_routed_midi(routed(MidiInputEvent::PolyPressure {
                channel,
                note: 60,
                value: 60 + channel * 10,
            }));
        }
        studio.playhead_frame = 12_000;
        studio.apply_routed_midi(routed(MidiInputEvent::ControlChange {
            channel: 1,
            controller: 121,
            value: 0,
        }));
        studio.playhead_frame = 24_000;
        for channel in [1, 2] {
            studio.apply_routed_midi(routed(MidiInputEvent::NoteOff { channel, note: 60 }));
        }
        let (_, clip, _) = studio.midi_take.take().unwrap().finish(24_000);
        let first = clip
            .notes
            .iter()
            .find(|note| {
                note.expression
                    .as_ref()
                    .is_some_and(|e| e.channel == Some(1))
            })
            .unwrap();
        let second = clip
            .notes
            .iter()
            .find(|note| {
                note.expression
                    .as_ref()
                    .is_some_and(|e| e.channel == Some(2))
            })
            .unwrap();
        let a = first.expression.as_ref().unwrap();
        let b = second.expression.as_ref().unwrap();
        assert!(
            a.pressure.last().unwrap().value == 0,
            "channel 1 poly pressure reset"
        );
        assert!(
            b.pressure.last().unwrap().value == 80,
            "channel 2 poly pressure untouched"
        );
    }

    #[test]
    fn parses_note_on_off_velocity_zero_and_panic() {
        assert_eq!(
            decode_midi_message(&[0x92, 60, 110]),
            Some(MidiInputEvent::NoteOn {
                channel: 2,
                note: 60,
                velocity: 110
            })
        );
        assert_eq!(
            decode_midi_message(&[0x92, 60, 0]),
            Some(MidiInputEvent::NoteOff {
                channel: 2,
                note: 60
            })
        );
        assert_eq!(
            decode_midi_message(&[0x83, 42, 64]),
            Some(MidiInputEvent::NoteOff {
                channel: 3,
                note: 42
            })
        );
        assert_eq!(
            decode_midi_message(&[0xb3, 123, 0]),
            Some(MidiInputEvent::AllNotesOff { channel: 3 })
        );
        assert_eq!(decode_midi_message(&[0xf8]), None);
        assert_eq!(decode_midi_message(&[0x90, 61]), None);
        assert_eq!(decode_midi_message(&[0x90, 128, 64]), None);
    }

    #[test]
    fn decodes_builtin_instrument_controls() {
        assert_eq!(
            decode_midi_message(&[0xb2, 1, 42]),
            Some(MidiInputEvent::ControlChange {
                channel: 2,
                controller: 1,
                value: 42
            })
        );
        assert_eq!(
            decode_midi_message(&[0xc3, 5]),
            Some(MidiInputEvent::ProgramChange {
                channel: 3,
                program: 5
            })
        );
        assert_eq!(decode_midi_message(&[0xc3, 128]), None);
    }
}

#[cfg(test)]
mod computer_keyboard_tests {
    use super::*;

    fn focused_context() -> egui::Context {
        let ctx = eg_test_context();
        let _ = ctx.run(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |_| {},
        );
        ctx
    }

    #[test]
    fn default_layout_keeps_the_owner_keys() {
        let white = [0, 2, 4, 5, 7, 9, 11, 12];
        let black = [1, 3, 6, 8, 10];
        assert_eq!(
            white.map(|semitone| DEFAULT_COMPUTER_KEY_MAP[semitone]),
            [
                egui::Key::A,
                egui::Key::S,
                egui::Key::D,
                egui::Key::F,
                egui::Key::G,
                egui::Key::H,
                egui::Key::J,
                egui::Key::K,
            ]
        );
        assert_eq!(
            black.map(|semitone| DEFAULT_COMPUTER_KEY_MAP[semitone]),
            [
                egui::Key::W,
                egui::Key::E,
                egui::Key::T,
                egui::Key::Y,
                egui::Key::U,
            ]
        );
    }

    #[test]
    fn prefs_round_trip_and_ignore_bad_lines() {
        let text =
            "enabled 1\noctave -2\nvelocity 90\nmap 0 Q\nmap 1 W\nmap 1 E\nmap 99 A\nnonsense\n";
        let prefs = ComputerKeyboardPrefs::parse(text);
        assert!(prefs.enabled);
        assert_eq!(prefs.octave, -2);
        assert_eq!(prefs.velocity, 90);
        assert_eq!(prefs.layout[0], egui::Key::Q);
        assert_eq!(
            prefs.layout[1],
            egui::Key::W,
            "the second map for one note is ignored"
        );
        assert_eq!(ComputerKeyboardPrefs::parse(&prefs.text()), prefs);
        // A missing or damaged file keeps the defaults.
        assert_eq!(
            ComputerKeyboardPrefs::parse(""),
            ComputerKeyboardPrefs::default()
        );
    }

    #[test]
    fn assign_rejects_conflicts_and_reserved_keys_then_reset_restores() {
        let mut studio = Studio::with_sample_rate(48_000);
        assert_eq!(studio.computer_key_map, DEFAULT_COMPUTER_KEY_MAP);
        assert!(
            studio.computer_keyboard_assign(0, egui::Key::K).is_err(),
            "K already plays the top C"
        );
        assert!(
            studio.computer_keyboard_assign(0, egui::Key::Z).is_err(),
            "Z is octave down"
        );
        assert!(
            studio
                .computer_keyboard_assign(0, egui::Key::Space)
                .is_err(),
            "not a note key"
        );
        studio.computer_keyboard_assign(0, egui::Key::Q).unwrap();
        assert_eq!(studio.computer_key_map[0], egui::Key::Q);
        studio.computer_keyboard_reset_layout();
        assert_eq!(studio.computer_key_map, DEFAULT_COMPUTER_KEY_MAP);
    }

    #[test]
    fn release_all_routes_note_offs_to_hardware_throw_and_midi_take_and_lifts_sustain() {
        let mut studio = Studio::with_sample_rate(48_000);
        let track_id = studio.selected_track.unwrap();
        let node_a = Studio::track_midi_node(track_id).unwrap();
        let node_b = node_a + 1;
        studio
            .computer_keyboard_held
            .insert(egui::Key::A, (60, 100, node_a));
        studio
            .computer_keyboard_held
            .insert(egui::Key::S, (62, 90, node_a));
        studio
            .computer_keyboard_held
            .insert(egui::Key::D, (64, 80, node_b));
        studio
            .midi_held
            .insert((Arc::from("Computer keyboard"), 0, 60), node_a);
        studio
            .midi_held
            .insert((Arc::from("Computer keyboard"), 0, 62), node_a);
        studio
            .midi_held
            .insert((Arc::from("Computer keyboard"), 0, 64), node_b);
        studio
            .midi_sustain_node
            .insert((Arc::from("Computer keyboard"), 0), node_a);
        for note in [60u8, 62, 64] {
            studio.midi_external_held.insert(
                (Arc::from("Computer keyboard"), 0, note),
                (
                    format!("UX18 missing output {}-{note}", std::process::id()),
                    0,
                ),
            );
        }
        let mut take = MidiTake::new(track_id, 0, 48_000, studio.project.tempo_map.clone());
        take.note_on(0, 60, 100, 0);
        take.note_on(0, 62, 90, 0);
        take.note_on(0, 64, 80, 0);
        studio.midi_take = Some(take);
        studio.computer_keyboard_release_all();
        assert!(studio.computer_keyboard_held.is_empty());
        assert!(
            studio.midi_held.is_empty(),
            "all routed held notes are released"
        );
        assert_eq!(
            studio.midi_external_held.len(),
            3,
            "failed hardware NoteOffs retain their original output obligations for retry"
        );
        assert_eq!(studio.midi_pending_output_panics.len(), 3);
        assert!(
            studio.midi_sustain_node.is_empty(),
            "sustain is lifted on the held node"
        );
        let take = studio.midi_take.as_ref().unwrap();
        assert!(
            take.held.is_empty(),
            "the MIDI take records NoteOff for every released computer note"
        );
        let mut pitches: Vec<u8> = take.notes.iter().map(|note| note.pitch).collect();
        pitches.sort_unstable();
        assert_eq!(pitches, [60, 62, 64]);
    }

    #[test]
    fn a_track_change_releases_notes_held_on_the_old_node() {
        let ctx = focused_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.computer_keyboard = true;
        // The demo's selected MIDI track owns a live node; a held note on a
        // different node belongs to the old target and must be released.
        studio
            .computer_keyboard_held
            .insert(egui::Key::A, (60, 100, 999));
        studio.computer_keyboard_input(&ctx);
        assert!(studio.computer_keyboard_held.is_empty());
    }

    #[test]
    fn text_focus_releases_and_does_not_start_notes() {
        let ctx = focused_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.computer_keyboard = true;
        studio
            .computer_keyboard_held
            .insert(egui::Key::A, (60, 100, 500001));
        let field = egui::Id::new("computer-keys-text");
        let mut text = String::new();
        // Two frames: the first hands focus to the field, the second is the
        // key event the computer keyboard must leave alone.
        let _ = ctx.run(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut text).id(field))
                        .request_focus();
                });
            },
        );
        let mut input = egui::RawInput {
            focused: true,
            events: vec![egui::Event::Key {
                key: egui::Key::S,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        input.modifiers = egui::Modifiers::NONE;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add(egui::TextEdit::singleline(&mut text).id(field));
            });
        });
        studio.computer_keyboard_input(&ctx);
        assert!(studio.computer_keyboard_held.is_empty());
    }

    #[test]
    fn a_modifier_shortcut_is_not_a_performance() {
        let ctx = ctx_with_keys(
            vec![egui::Key::S],
            egui::Modifiers {
                command: true,
                ctrl: true,
                ..Default::default()
            },
        );
        let mut studio = Studio::with_sample_rate(48_000);
        studio.computer_keyboard = true;
        studio.computer_keyboard_input(&ctx);
        assert!(
            studio.computer_keyboard_held.is_empty(),
            "ctrl+s must not start a note"
        );
    }

    fn ctx_with_keys(keys: Vec<egui::Key>, modifiers: egui::Modifiers) -> egui::Context {
        let ctx = eg_test_context();
        let events = keys
            .into_iter()
            .map(|key| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            })
            .collect();
        let _ = ctx.run(
            egui::RawInput {
                focused: true,
                modifiers,
                events,
                ..Default::default()
            },
            |_| {},
        );
        ctx
    }

    #[test]
    fn owns_only_its_keys_and_only_while_enabled() {
        let mut studio = Studio::with_sample_rate(48_000);
        assert!(!studio.computer_keyboard_owns_key(egui::Key::S));
        studio.computer_keyboard = true;
        assert!(studio.computer_keyboard_owns_key(egui::Key::S));
        assert!(
            studio.computer_keyboard_owns_key(egui::Key::Z),
            "octave control"
        );
        assert!(
            !studio.computer_keyboard_owns_key(egui::Key::Q),
            "not mapped by default"
        );
    }

    #[test]
    fn disabling_releases_the_held_notes() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.computer_keyboard = true;
        studio
            .computer_keyboard_held
            .insert(egui::Key::A, (60, 100, 500001));
        studio.set_computer_keyboard(false);
        assert!(!studio.computer_keyboard);
        assert!(studio.computer_keyboard_held.is_empty());
    }

    #[test]
    fn settings_midi_controls_persist_and_reload() {
        let dir = std::env::temp_dir().join(format!("rusty-computer-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.settings.config_dir = Some(dir.clone());
        studio.set_computer_keyboard(true);
        studio.computer_keyboard_shift_octave(1);
        studio.computer_keyboard_set_velocity(64);
        studio.computer_keyboard_assign(0, egui::Key::Q).unwrap();
        let saved = ComputerKeyboardPrefs::load(Some(&dir));
        assert!(saved.enabled);
        assert_eq!(saved.octave, 1);
        assert_eq!(saved.velocity, 64);
        assert_eq!(saved.layout[0], egui::Key::Q);
        // A restart reads the same file back.
        assert_eq!(ComputerKeyboardPrefs::load(Some(&dir)), saved);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn duplicate_live_addresses_share_a_stable_identity() {
        let entries = midi_port_entries([
            "UX18 virtual A:Keys 128:0".to_owned(),
            "UX18 virtual A:Keys 129:0".to_owned(),
            "UX18 virtual B:Keys 130:0".to_owned(),
        ]);
        assert_eq!(entries[0].stable, "UX18 virtual A:Keys");
        assert_eq!(
            entries[1].stable, "UX18 virtual A:Keys",
            "two devices named A"
        );
        assert_eq!(entries[2].stable, "UX18 virtual B:Keys");
        assert_eq!(entries[0].live, "UX18 virtual A:Keys 128:0");
        assert_eq!(entries[1].live, "UX18 virtual A:Keys 129:0");
        assert_ne!(
            entries[0].live, entries[1].live,
            "live connections stay distinct"
        );
        assert!(is_virtual_midi_loop("Midi Through:Midi Through Port-0"));
        assert!(!is_virtual_midi_loop("AIR 192 6:MIDI 1"));
    }

    #[test]
    fn midi_settings_page_renders_at_compact_width() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.computer_keyboard = true;
        studio.open_settings(SettingsSection::Midi);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(980.0, 700.0))),
                ..Default::default()
            },
            |ctx| studio.settings_window(ctx),
        );
        assert!(studio.settings.open);
        assert_eq!(studio.settings.section, SettingsSection::Midi);
    }

    #[test]
    fn key_repeat_holds_one_note_and_focus_loss_releases_it() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.computer_keyboard = true;
        studio
            .computer_keyboard_held
            .insert(egui::Key::A, (60, 100, 500001));
        let ctx = eg_test_context();
        let _ = ctx.run(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |_| {},
        );
        let modifiers = egui::Modifiers::NONE;
        let _ = ctx.run(
            egui::RawInput {
                focused: true,
                modifiers,
                events: vec![egui::Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: true,
                    modifiers,
                }],
                ..Default::default()
            },
            |_| {},
        );
        studio.computer_keyboard_input(&ctx);
        assert_eq!(
            studio.computer_keyboard_held.get(&egui::Key::A),
            Some(&(60, 100, 500001))
        );
        assert_eq!(
            studio.computer_keyboard_held.len(),
            1,
            "a repeat never adds another note"
        );
        // Losing focus while a key is down releases it.
        let _ = ctx.run(
            egui::RawInput {
                focused: false,
                ..Default::default()
            },
            |_| {},
        );
        studio.computer_keyboard_input(&ctx);
        assert!(studio.computer_keyboard_held.is_empty());
    }

    #[test]
    fn layout_remap_follows_another_layout_and_resets() {
        let mut studio = Studio::with_sample_rate(48_000);
        // A non-QWERTY layout (for example AZERTY): reassign the home row.
        studio.computer_keyboard_assign(0, egui::Key::Q).unwrap();
        assert!(studio.computer_keyboard_assign(2, egui::Key::Z).is_err());
        assert_eq!(studio.computer_key_map[0], egui::Key::Q);
        assert!(
            !studio.computer_keyboard_owns_key(egui::Key::Q),
            "disabled still owns nothing"
        );
        studio.computer_keyboard = true;
        assert!(
            studio.computer_keyboard_owns_key(egui::Key::Q),
            "S editor shortcut must not fire"
        );
        assert!(
            !studio.computer_keyboard_owns_key(egui::Key::A),
            "replaced key is free"
        );
        assert!(studio.computer_keyboard_owns_key(egui::Key::S));
        studio.computer_keyboard_reset_layout();
        assert_eq!(studio.computer_key_map, DEFAULT_COMPUTER_KEY_MAP);
        assert!(studio.computer_keyboard_owns_key(egui::Key::A));
    }

    #[test]
    fn default_note_keys_are_letters_shared_by_us_and_portuguese_layouts() {
        for key in DEFAULT_COMPUTER_KEY_MAP {
            let name = key.name();
            assert_eq!(name.chars().count(), 1, "{name} is one logical letter");
            assert!(name.chars().all(|c| c.is_ascii_uppercase()), "{name}");
        }
        // All five black-key letters and the eight white-key letters are
        // ordinary letters on US and Portuguese ABNT2 layouts.
        assert_eq!(DEFAULT_COMPUTER_KEY_MAP[0].name(), "A");
        assert_eq!(DEFAULT_COMPUTER_KEY_MAP[12].name(), "K");
    }

    #[test]
    fn a_performance_letter_does_not_split_the_selected_arrangement_clip() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        let clip_id = studio.project.tracks[0].clips[0].id;
        studio.selected_clip = Some(clip_id);
        studio.playhead_frame = 24_000; // one beat at 120 BPM / 48 kHz, inside the 4-bar clip
        let before = studio.project.clone();
        studio.computer_keyboard = true;
        let modifiers = egui::Modifiers::NONE;
        let _ = ctx.run(
            egui::RawInput {
                modifiers,
                events: vec![egui::Event::Key {
                    key: egui::Key::S,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            },
            |ctx| studio.editor_shortcuts(ctx),
        );
        assert_eq!(
            studio.project, before,
            "S plays D instead of splitting the arrangement clip"
        );
        // Turning the keys off gives the arrangement shortcut back.
        studio.computer_keyboard = false;
        let _ = ctx.run(
            egui::RawInput {
                modifiers,
                events: vec![egui::Event::Key {
                    key: egui::Key::S,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            },
            |ctx| studio.editor_shortcuts(ctx),
        );
        assert_ne!(
            studio.project, before,
            "S splits when computer keys are off"
        );
    }

    #[test]
    fn parsed_layout_deduplicates_keys() {
        let prefs = ComputerKeyboardPrefs::parse("map 0 Q\nmap 1 Q\nmap 2 S\nmap 3 Z\n");
        assert_eq!(prefs.layout[0], egui::Key::Q);
        assert_eq!(
            prefs.layout[1],
            egui::Key::W,
            "duplicate assignment rejected"
        );
        assert_eq!(prefs.layout[2], egui::Key::S);
        assert_eq!(
            prefs.layout[3],
            egui::Key::E,
            "reserved octave key rejected"
        );
    }

    #[test]
    fn an_armed_midi_track_is_the_target_when_another_kind_of_track_is_selected() {
        let mut studio = Studio::with_sample_rate(48_000);
        let midi_id = studio
            .project
            .tracks
            .iter()
            .find(|track| track.kind == TrackKind::Midi)
            .unwrap()
            .id;
        let audio_id = studio.add_audio_track_named("Audio 1");
        studio.selected_track = Some(audio_id);
        assert_eq!(
            studio.midi_selected_track_id(),
            None,
            "an unarmed project has no target"
        );
        studio.project.track_mut(midi_id).unwrap().armed = true;
        assert_eq!(
            studio.midi_selected_track_id(),
            Some(midi_id),
            "armed MIDI track receives notes"
        );
        studio.selected_track = Some(midi_id);
        studio.project.track_mut(midi_id).unwrap().armed = false;
        assert_eq!(
            studio.midi_selected_track_id(),
            Some(midi_id),
            "selected MIDI track wins"
        );
    }

    #[test]
    fn silence_reasons_distinguish_opt_out_from_missing_target() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio
            .midi_ports
            .insert("Keys".into(), MidiPortSetting::default());
        assert_eq!(
            studio.midi_silence_reason_with("Keys", false).as_deref(),
            Some("track off")
        );
        // A busy/failed port keeps its exact connection error visible.
        studio
            .midi_port_errors
            .insert("Keys 12:0".into(), "connect midi: resource busy".into());
        studio.midi_ports.insert(
            "Keys".into(),
            MidiPortSetting {
                track: true,
                ..Default::default()
            },
        );
        assert_eq!(
            studio
                .midi_silence_reason_with("Keys 12:0", false)
                .as_deref(),
            Some("not connected · connect midi: resource busy")
        );
        studio.midi_ports.insert(
            "Keys".into(),
            MidiPortSetting {
                remote: true,
                ..Default::default()
            },
        );
        assert!(
            studio
                .midi_silence_reason_with("Keys", false)
                .unwrap()
                .starts_with("remote only")
        );
        studio.midi_ports.insert(
            "Keys".into(),
            MidiPortSetting {
                track: true,
                ..Default::default()
            },
        );
        assert_eq!(
            studio.midi_silence_reason_with("Keys", false).as_deref(),
            Some("not connected")
        );
        studio.selected_track = None;
        assert_eq!(
            studio.midi_silence_reason_with("Keys", true).as_deref(),
            Some("no midi track selected")
        );
        studio
            .project
            .tracks
            .push(Track::new(99, "Empty Keys", TrackKind::Midi));
        studio.selected_track = Some(99);
        // A MIDI track with no assigned instrument plays the built-in sine.
        assert!(
            studio
                .midi_silence_reason_with("Keys", true)
                .unwrap()
                .contains("no audio stream yet")
        );
        let audio_id = studio.add_audio_track_named("Audio 1");
        studio.selected_track = Some(audio_id);
        assert_eq!(
            studio.midi_silence_reason_for_selection().as_deref(),
            Some("no midi track selected · select or arm a midi track to play notes")
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod virtual_midi_input_tests {
    use super::*;
    use midir::os::unix::VirtualOutput;

    /// A private ALSA virtual controller: a source port with no hardware
    /// connection whose events travel only to ports that subscribe to it.
    struct VirtualController {
        client: String,
        connection: midir::MidiOutputConnection,
    }

    impl VirtualController {
        fn new(client: &str) -> Option<Self> {
            let output = midir::MidiOutput::new(client).ok()?;
            let connection = output.create_virtual("Keys").ok()?;
            Some(Self {
                client: client.to_owned(),
                connection,
            })
        }

        fn stable(&self) -> String {
            format!("{}:Keys", self.client)
        }

        fn send(&mut self, bytes: &[u8]) -> bool {
            self.connection.send(bytes).is_ok()
        }
    }

    fn listed(stable: &str) -> Vec<MidiPortEntry> {
        Studio::midi_input_ports()
            .into_iter()
            .filter(|entry| entry.stable == stable)
            .collect()
    }

    /// Pump the UI input poll until `done` holds. Rescans are allowed each
    /// pass so a test does not wait out the one-second hotplug interval.
    fn pump_until(studio: &mut Studio, done: impl Fn(&Studio) -> bool) -> bool {
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(1200) {
            studio.midi_last_scan = None;
            studio.poll_midi_events();
            if done(studio) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        done(studio)
    }

    #[test]
    fn virtual_controller_connects_by_live_address_reports_activity_and_routes_to_the_selected_track()
     {
        let client = format!("UX18 test {} selected", std::process::id());
        let Some(mut controller) = VirtualController::new(&client) else {
            return; // No ALSA sequencer in this environment.
        };
        let stable = controller.stable();
        let entries = listed(&stable);
        assert_eq!(
            entries.len(),
            1,
            "virtual controller is OS-visible: {entries:?}"
        );
        let entry = entries[0].clone();
        assert!(entry.live.starts_with(&stable));
        assert_ne!(
            entry.live, stable,
            "midir appended the transient client:port address"
        );

        let mut studio = Studio::with_sample_rate(48_000);
        studio.playing = true; // keep this input test away from audio devices
        studio.midi_ports.insert(
            stable.clone(),
            MidiPortSetting {
                track: true,
                ..Default::default()
            },
        );
        studio.midi_last_scan = None;
        studio.midi_sync_connections();
        assert!(
            studio.midi_connections.contains_key(&entry.live),
            "opened by live address"
        );
        assert_eq!(
            studio.midi_port_setting(&entry.live),
            MidiPortSetting {
                track: true,
                remote: false,
                sync: false
            }
        );

        // The selected MIDI track's node is this live port's only target.
        studio.sync_live_midi();
        let target = studio
            .midi_port_targets
            .get(&entry.live)
            .unwrap()
            .lock()
            .unwrap()[0];
        let selected = studio.selected_track.expect("demo selects a MIDI track");
        assert_eq!(target.0, Studio::track_midi_node(selected).unwrap());

        assert!(
            controller.send(&[0x90, 60, 100]),
            "note-on C4 reaches the input subscription"
        );
        assert!(
            pump_until(&mut studio, |studio| {
                studio
                    .midi_port_last
                    .get(&entry.live)
                    .is_some_and(|(_, last)| last == "note C4 · 100")
            }),
            "activity is reported for the live port"
        );
        // Without a remote flag the control does not touch mappings.
        assert!(studio.midi_global_mappings.is_empty());
        assert!(studio.project.midi_mappings.is_empty());
    }

    #[test]
    fn appearing_or_reconnecting_controller_never_enables_remote_sync_or_recording_by_itself() {
        let client = format!("UX18 test {} optin", std::process::id());
        let Some(mut controller) = VirtualController::new(&client) else {
            return;
        };
        let stable = controller.stable();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.playing = true;
        // A device appeared; nobody enabled it. No connection, no clock, no recording.
        studio.midi_last_scan = None;
        studio.midi_sync_connections();
        assert!(
            studio.midi_connections.is_empty(),
            "appearance alone never connects"
        );
        assert!(!studio.midi_ports.contains_key(&stable));
        assert!(studio.midi_take.is_none());
        assert!(controller.send(&[0xfa]));
        let _ = controller.send(&[0xf8]);
        let _ = controller.send(&[0x90, 60, 100]);
        let _ = pump_until(&mut studio, |studio| {
            studio.midi_take.is_some()
                || studio.clock_transport_running
                || studio.recorder.is_some()
        });
        assert!(studio.midi_take.is_none());
        assert!(!studio.clock_transport_running);
        assert!(studio.midi_port_last.is_empty());

        // An explicit opt-out stays saved and keeps the port closed across reconnect.
        studio.midi_set_port_flag(&stable, false, false, false);
        studio.midi_last_scan = None;
        studio.midi_sync_connections();
        assert!(studio.midi_connections.is_empty());
        drop(controller);
        let Some(_again) = VirtualController::new(&client) else {
            return;
        };
        studio.midi_last_scan = None;
        studio.midi_sync_connections();
        assert!(
            studio.midi_connections.is_empty(),
            "saved opt-out survives reconnection"
        );
        assert_eq!(
            studio.midi_port_setting(&stable),
            MidiPortSetting::default()
        );
    }

    #[test]
    fn duplicate_connected_names_stay_quiet_until_one_remains_and_reconnect_keeps_only_saved_track()
    {
        let client = format!("UX18 test {} dup", std::process::id());
        let Some(_first) = VirtualController::new(&client) else {
            return;
        };
        let Some(second) = VirtualController::new(&client) else {
            return;
        };
        let stable = format!("{client}:Keys");
        let entries = listed(&stable);
        assert_eq!(
            entries.len(),
            2,
            "two live ports share one stable identity: {entries:?}"
        );
        assert_ne!(entries[0].live, entries[1].live);

        let mut studio = Studio::with_sample_rate(48_000);
        studio.playing = true;
        studio.midi_ports.insert(
            stable.clone(),
            MidiPortSetting {
                track: true,
                ..Default::default()
            },
        );
        studio.midi_last_scan = None;
        studio.midi_sync_connections();
        assert!(
            studio.midi_connections.is_empty(),
            "ambiguous duplicates stay quiet"
        );
        assert!(
            studio
                .midi_port_reason(&entries[0], true)
                .unwrap()
                .contains("same name")
        );

        // One identical device disappears: the remaining live address opens
        // with only the saved Track flag, never Remote or Sync.
        drop(second);
        studio.midi_last_scan = None;
        studio.midi_sync_connections();
        let remaining = listed(&stable);
        assert_eq!(remaining.len(), 1);
        assert!(studio.midi_connections.contains_key(&remaining[0].live));
        assert_eq!(
            studio.midi_port_setting(&remaining[0].live),
            MidiPortSetting {
                track: true,
                remote: false,
                sync: false
            }
        );
        let track_flag = studio
            .midi_port_track_flags
            .get(&remaining[0].live)
            .unwrap();
        assert!(track_flag.load(Ordering::Acquire));
        let clock_flag = studio.clock_flags.get(&remaining[0].live).unwrap();
        assert!(
            !clock_flag.load(Ordering::Acquire),
            "no clock follow without opt-in"
        );

        // The last port vanishes and the name comes back with a new address.
        drop(_first);
        studio.midi_last_scan = None;
        studio.midi_sync_connections();
        assert!(
            studio.midi_connections.is_empty(),
            "disconnect closes the live connection"
        );
        let Some(mut again) = VirtualController::new(&client) else {
            return;
        };
        studio.midi_last_scan = None;
        studio.midi_sync_connections();
        let back = listed(&stable);
        assert_eq!(back.len(), 1, "reconnected port is visible");
        assert!(studio.midi_connections.contains_key(&back[0].live));
        assert_eq!(
            studio.midi_port_setting(&back[0].live),
            MidiPortSetting {
                track: true,
                remote: false,
                sync: false
            }
        );
        // The fresh router has no held notes; a lone NoteOff cannot reach the engine.
        let mut fresh = LiveMidiRouter::with_port(
            studio.midi_live.clone(),
            Arc::from(back[0].live.as_str()),
            studio.midi_port_targets.get(&back[0].live).unwrap().clone(),
            studio
                .midi_port_track_flags
                .get(&back[0].live)
                .unwrap()
                .clone(),
        );
        let off = fresh.route(
            MidiInputEvent::NoteOff {
                channel: 0,
                note: 60,
            },
            1,
        );
        assert_eq!(
            off.node, None,
            "held state does not transfer across identities"
        );
        // The reconnected port is live and reaches the activity display.
        assert!(again.send(&[0x90, 64, 77]));
        assert!(pump_until(&mut studio, |studio| {
            studio
                .midi_port_last
                .get(&back[0].live)
                .is_some_and(|(_, last)| last == "note E4 · 77")
        }));
    }

    #[test]
    fn two_named_controllers_keep_independent_opt_ins_and_port_channel_filters() {
        let client_a = format!("UX18 test {} A", std::process::id());
        let client_b = format!("UX18 test {} B", std::process::id());
        let Some(mut first) = VirtualController::new(&client_a) else {
            return;
        };
        let Some(mut second) = VirtualController::new(&client_b) else {
            return;
        };
        let stable_a = first.stable();
        let stable_b = second.stable();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.playing = true;
        studio.midi_ports.insert(
            stable_a.clone(),
            MidiPortSetting {
                track: true,
                ..Default::default()
            },
        );
        studio.midi_last_scan = None;
        studio.midi_sync_connections();
        let entry_a = listed(&stable_a).into_iter().next().unwrap();
        let entry_b = listed(&stable_b).into_iter().next().unwrap();
        assert!(
            studio.midi_connections.contains_key(&entry_a.live),
            "opted-in controller opens"
        );
        assert!(
            !studio.midi_connections.contains_key(&entry_b.live),
            "other controller stays closed"
        );

        // The track's input filter follows stable identities and channels.
        let track_id = studio.midi_selected_track_id().unwrap();
        studio.project.track_mut(track_id).unwrap().midi_input =
            Some(daw_core::midi_map::TrackMidiInput {
                port: Some(stable_a.clone()),
                channel: Some(0),
            });
        studio.sync_live_midi();
        let targets_a = studio.midi_port_targets.get(&entry_a.live).unwrap();
        let targets_a = targets_a.lock().unwrap();
        assert_ne!(targets_a[0].0, NO_MIDI_NODE, "channel 1 passes the filter");
        assert_eq!(targets_a[1].0, NO_MIDI_NODE, "channel 2 is filtered out");
        drop(targets_a);

        assert!(first.send(&[0x90, 60, 100]));
        assert!(pump_until(&mut studio, |studio| {
            studio
                .midi_port_last
                .get(&entry_a.live)
                .is_some_and(|(_, last)| last == "note C4 · 100")
        }));
        // The other controller's identical note is not connected and leaves no activity.
        let _ = second.send(&[0x90, 60, 100]);
        studio.midi_last_scan = None;
        studio.poll_midi_events();
        std::thread::sleep(Duration::from_millis(20));
        studio.midi_last_scan = None;
        studio.poll_midi_events();
        assert!(!studio.midi_port_last.contains_key(&entry_b.live));
        // Opting it in now opens its own live connection without touching A.
        studio.midi_ports.insert(
            stable_b.clone(),
            MidiPortSetting {
                track: true,
                ..Default::default()
            },
        );
        studio.midi_last_scan = None;
        studio.midi_sync_connections();
        assert!(studio.midi_connections.contains_key(&entry_b.live));
        assert!(studio.midi_connections.contains_key(&entry_a.live));
        studio.sync_live_midi();
        assert!(second.send(&[0x90, 67, 90]));
        assert!(pump_until(&mut studio, |studio| {
            studio
                .midi_port_last
                .get(&entry_b.live)
                .is_some_and(|(_, last)| last == "note G4 · 90")
        }));
    }

    #[test]
    fn virtual_clock_messages_are_ignored_without_sync_and_follow_with_sync() {
        let client = format!("UX18 test {} clock", std::process::id());
        let Some(mut controller) = VirtualController::new(&client) else {
            return;
        };
        let stable = controller.stable();
        let entry = listed(&stable).into_iter().next().unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.playing = true; // keep the test off audio devices
        studio.midi_ports.insert(
            stable.clone(),
            MidiPortSetting {
                track: true,
                ..Default::default()
            },
        );
        studio.midi_last_scan = None;
        studio.midi_sync_connections();
        assert!(studio.midi_connections.contains_key(&entry.live));
        assert!(controller.send(&[0xfa]));
        for _ in 0..3 {
            let _ = controller.send(&[0xf8]);
        }
        studio.midi_last_scan = None;
        studio.poll_midi_events();
        assert!(
            studio.clock_input_bpm.is_none(),
            "clock bytes are ignored without sync"
        );
        assert!(!studio.clock_transport_running);
        assert!(
            !studio.midi_port_last.contains_key(&entry.live),
            "clock bytes are not note activity"
        );

        studio.midi_set_port_flag(&stable, false, false, true);
        studio.midi_last_scan = None;
        studio.poll_midi_events();
        let live = listed(&stable).into_iter().next().unwrap().live;
        assert!(
            studio.midi_connections.contains_key(&live),
            "clock-only port opens when sync is on"
        );
        for _ in 0..26 {
            let _ = controller.send(&[0xf8]);
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = controller.send(&[0xfa]);
        studio.midi_last_scan = None;
        studio.poll_midi_events();
        assert!(
            studio.clock_input_bpm.is_some(),
            "pulses follow into a tempo estimate"
        );
        assert!(studio.clock_transport_running);
        // Turning clock off resets the follow state and does not enable track notes.
        studio.midi_set_port_flag(&stable, false, false, false);
        assert!(studio.clock_input_bpm.is_none());
        assert_eq!(
            studio.midi_port_setting(&stable),
            MidiPortSetting::default()
        );
    }
}

#[cfg(test)]
mod live_midi_router_tests {
    use super::*;

    type MidiLog = Arc<Mutex<Vec<(u8, u8, u8, u8)>>>;

    struct TestTransportGuard {
        previous: bool,
    }

    impl TestTransportGuard {
        fn enable() -> Self {
            let previous = TEST_TRANSPORT_ENABLED.with(|enabled| enabled.replace(true));
            Self { previous }
        }
    }

    impl Drop for TestTransportGuard {
        fn drop(&mut self) {
            TEST_TRANSPORT_ENABLED.with(|enabled| enabled.set(self.previous));
        }
    }

    #[derive(Debug, Default)]
    struct MidiRecorder {
        messages: MidiLog,
    }

    impl daw_engine::instruments::Instrument for MidiRecorder {
        fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
        fn note_on(&mut self, _note: u8, _velocity: u8) {}
        fn note_off(&mut self, _note: u8) {}
        fn pitch_bend(&mut self, _value: u16) {}
        fn control_change(&mut self, _controller: u8, _value: u8) {}
        fn program_change(&mut self, _program: u8) {}
        fn all_notes_off(&mut self) {}
        fn reset(&mut self) {}
        fn midi_message(&mut self, channel: u8, command: u8, data1: u8, data2: u8) {
            self.messages
                .lock()
                .unwrap()
                .push((channel, command, data1, data2));
        }
    }

    fn engine_sender() -> LiveMidiSender {
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::midi(2))
            .add_node(NodeSpec::midi(3))
            .add_node(NodeSpec::master(9))
            .route(2, 9, 1.0)
            .route(3, 9, 1.0);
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

    fn member_node_table(node: u32) -> PortTargets {
        let mut table = [(NO_MIDI_NODE, 0u64); 16];
        for slot in table.iter_mut().skip(1) {
            *slot = (node, u64::from(node));
        }
        Arc::new(Mutex::new(table))
    }

    #[test]
    fn notes_follow_the_selected_track_and_release_where_they_started() {
        let shared = LiveMidiShared::default();
        let targets = table(&[]);
        let enabled = Arc::new(AtomicBool::new(true));
        let mut router = LiveMidiRouter::with_port(
            shared.clone(),
            "Keys".into(),
            Arc::clone(&targets),
            Arc::clone(&enabled),
        );
        let on = MidiInputEvent::NoteOn {
            channel: 0,
            note: 60,
            velocity: 100,
        };
        let off = MidiInputEvent::NoteOff {
            channel: 0,
            note: 60,
        };
        // No track selected: nothing is routed.
        assert_eq!(router.route(on, 1).node, None);
        // A track but no engine: routed, not delivered, not held.
        targets.lock().unwrap()[0] = (2, 2);
        let routed = router.route(on, 2);
        assert_eq!((routed.node, routed.delivered), (Some(2), false));
        assert_eq!(router.route(off, 3).node, None);
        *shared.sender.lock().unwrap() = Some(engine_sender());
        let routed = router.route(on, 4);
        assert_eq!(
            (
                routed.port.as_ref(),
                routed.node,
                routed.delivered,
                routed.time_ns
            ),
            ("Keys", Some(2), true, 4)
        );
        // Selecting another track keeps the held note's release on node 2.
        targets.lock().unwrap()[0] = (3, 3);
        let routed = router.route(off, 5);
        assert_eq!((routed.node, routed.delivered), (Some(2), true));
        let sustain = MidiInputEvent::Sustain {
            channel: 0,
            value: 127,
        };
        assert_eq!(router.route(sustain, 6).node, Some(3));
        targets.lock().unwrap()[0] = (2, 2);
        let release = MidiInputEvent::Sustain {
            channel: 0,
            value: 0,
        };
        assert_eq!(
            router.route(release, 7).node,
            Some(3),
            "sustain-off follows sustain-on"
        );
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
        let mut router = LiveMidiRouter::with_port(
            shared,
            "keys".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        for channel in [1, 2] {
            let on = decode_midi_message(&[0x90 | channel, 60, 100]).unwrap();
            assert!(router.route(on, 1).delivered);
            targets.lock().unwrap()[usize::from(channel)] = (99, 99);
        }
        for (status, note, owner) in [(0xa1, 60, Some(21)), (0xa2, 60, Some(22)), (0xa1, 61, None)]
        {
            let event = decode_midi_message(&[status, note, 93]).unwrap();
            let routed = router.route(event, 37);
            assert_eq!(
                (routed.node, routed.delivered, routed.time_ns),
                (owner, owner.is_some(), 37)
            );
        }
    }

    #[test]
    fn channels_and_ports_isolate_their_routes() {
        let shared = LiveMidiShared::default();
        let targets = table(&[(0, 2, 2), (3, 3, 3)]);
        let enabled = Arc::new(AtomicBool::new(true));
        *shared.sender.lock().unwrap() = Some(engine_sender());
        let mut router = LiveMidiRouter::with_port(shared, "Keys".into(), targets, enabled);
        let on = |channel| MidiInputEvent::NoteOn {
            channel,
            note: 64,
            velocity: 90,
        };
        // Channel 0 goes to node 2, channel 3 to node 3; other channels do not.
        assert_eq!(router.route(on(0), 1).node, Some(2));
        assert_eq!(router.route(on(3), 2).node, Some(3));
        assert_eq!(router.route(on(2), 3).node, None);
        assert_eq!(
            router
                .route(
                    MidiInputEvent::NoteOff {
                        channel: 0,
                        note: 64
                    },
                    4
                )
                .node,
            Some(2)
        );
        assert_eq!(
            router
                .route(
                    MidiInputEvent::NoteOff {
                        channel: 3,
                        note: 64
                    },
                    5
                )
                .node,
            Some(3)
        );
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
        let on = MidiInputEvent::NoteOn {
            channel: 0,
            note: 60,
            velocity: 100,
        };
        let off = MidiInputEvent::NoteOff {
            channel: 0,
            note: 60,
        };
        assert!(first.route(on, 1).delivered);
        assert!(second.route(on, 2).delivered);
        shared.reset.fetch_add(1, Ordering::Release);
        assert_eq!(first.route(off, 3).node, None);
        assert_eq!(second.route(off, 4).node, None);
    }

    #[test]
    fn live_router_same_pitch_and_channel_panic_stay_per_port() {
        let messages = Arc::new(Mutex::new(Vec::new()));
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Live identical ports", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        studio.sync_live_midi();
        let node = Studio::track_midi_node(1).unwrap();
        let mut builder = GraphBuilder::new(48_000);
        let mut node_spec = NodeSpec::midi(node);
        node_spec.source = Source::SoundFont {
            instrument: Box::new(MidiRecorder {
                messages: Arc::clone(&messages),
            }),
        };
        builder.add_node(node_spec).add_node(NodeSpec::master(9));
        builder.route(node, 9, 1.0);
        let (controller_engine, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        let shared = studio.midi_live.clone();
        *shared.sender.lock().unwrap() = Some(controller_engine.live_midi_sender());
        let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        for channel in 1..16 {
            targets.lock().unwrap()[channel] = (node, 1);
        }
        let mut port_a = LiveMidiRouter::with_port(
            shared.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_b = LiveMidiRouter::with_port(
            shared,
            "Port B".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let time = live_clock_ns();
        assert!(
            port_a
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 90
                    },
                    time,
                )
                .delivered
        );
        assert!(
            port_b
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 100
                    },
                    time,
                )
                .delivered
        );
        let mut block = [0.0_f32; 512];
        engine.process_interleaved_at(&mut block, 2, time + 10_000_000);
        let log = messages.lock().unwrap().clone();
        assert!(
            log.contains(&(1, 0x90, 60, 90)),
            "A voice on channel 1: {log:?}"
        );
        assert!(
            log.contains(&(2, 0x90, 60, 100)),
            "B same-pitch voice on channel 2: {log:?}"
        );
        messages.lock().unwrap().clear();
        assert!(
            port_a
                .route(MidiInputEvent::AllNotesOff { channel: 1 }, time + 1)
                .delivered
        );
        engine.process_interleaved_at(&mut block, 2, time + 20_000_000);
        let panic_log = messages.lock().unwrap().clone();
        assert!(
            panic_log.iter().any(|(channel, command, data1, _)| {
                *channel == 1 && *command == 0xB0 && *data1 == 120
            }),
            "Port A channel panic targets channel 1: {panic_log:?}"
        );
        assert!(
            !panic_log.iter().any(|(channel, _, _, _)| *channel == 2),
            "Port A panic must not touch Port B's same-pitch voice: {panic_log:?}"
        );
        messages.lock().unwrap().clear();
        assert!(
            port_b
                .route(
                    MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60
                    },
                    time + 2,
                )
                .delivered
        );
        engine.process_interleaved_at(&mut block, 2, time + 30_000_000);
        let release_log = messages.lock().unwrap().clone();
        assert_eq!(
            release_log,
            vec![(2, 0x80, 60, 0)],
            "Port B releases only its own channel-2 voice"
        );
    }

    #[test]
    fn disabled_mpe_preserves_ordinary_cc74_channel_for_raw_midi_destinations() {
        let messages = Arc::new(Mutex::new(Vec::new()));
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("CC74", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = false;
        studio.sync_live_midi();
        let node = Studio::track_midi_node(1).unwrap();
        let mut builder = GraphBuilder::new(48_000);
        let mut node_spec = NodeSpec::midi(node);
        node_spec.source = Source::SoundFont {
            instrument: Box::new(MidiRecorder {
                messages: Arc::clone(&messages),
            }),
        };
        builder.add_node(node_spec).add_node(NodeSpec::master(9));
        builder.route(node, 9, 1.0);
        let (controller_engine, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        let shared = studio.midi_live.clone();
        *shared.sender.lock().unwrap() = Some(controller_engine.live_midi_sender());
        let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        targets.lock().unwrap()[2] = (node, 1);
        let mut router = LiveMidiRouter::with_port(
            shared,
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let time = live_clock_ns();
        assert!(
            router
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 2,
                        note: 60,
                        velocity: 100
                    },
                    time,
                )
                .delivered
        );
        let routed = router.route(
            MidiInputEvent::ControlChange {
                channel: 2,
                controller: 74,
                value: 64,
            },
            time,
        );
        assert!(routed.delivered);
        let mut block = [0.0_f32; 512];
        engine.process_interleaved_at(&mut block, 2, time + 10_000_000);
        let log = messages.lock().unwrap().clone();
        assert!(
            log.iter().any(|(channel, command, data1, data2)| {
                *channel == 2 && *command == 0x90 && *data1 == 60 && *data2 == 100
            }),
            "generic raw-MIDI track receives the note on channel 2: {log:?}"
        );
        assert!(
            log.contains(&(2, 0xB0, 74, 64)),
            "ordinary disabled-MPE CC74 must preserve channel 2: {log:?}"
        );
        assert!(
            !log.contains(&(0, 0xB0, 74, 64)),
            "generic raw-MIDI destination must not be rewritten to channel 0: {log:?}"
        );
    }

    #[test]
    fn live_router_and_recorded_clip_keep_two_ports_independent() {
        use daw_core::model::NoteExpressionKind;
        let messages = Arc::new(Mutex::new(Vec::new()));
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Ports live", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        studio.sync_live_midi();
        let node = Studio::track_midi_node(1).unwrap();
        let mut builder = GraphBuilder::new(48_000);
        let mut node_spec = NodeSpec::midi(node);
        node_spec.source = Source::SoundFont {
            instrument: Box::new(MidiRecorder {
                messages: Arc::clone(&messages),
            }),
        };
        builder.add_node(node_spec).add_node(NodeSpec::master(9));
        builder.route(node, 9, 1.0);
        let (controller_engine, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        let shared = studio.midi_live.clone();
        *shared.sender.lock().unwrap() = Some(controller_engine.live_midi_sender());
        let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        for channel in 1..16 {
            targets.lock().unwrap()[channel] = (node, 1);
        }
        let mut port_a = LiveMidiRouter::with_port(
            shared.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_b = LiveMidiRouter::with_port(
            shared,
            "Port B".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        studio.midi_take = Some(take);
        let time = live_clock_ns();
        studio.playhead_frame = 0;
        let a_on = port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            time,
        );
        assert!(a_on.delivered);
        studio.apply_routed_midi(a_on);
        let b_on = port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            time,
        );
        assert!(b_on.delivered);
        studio.apply_routed_midi(b_on);
        studio.playhead_frame = 12_000;
        let a_bend = port_a.route(
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 13_000,
            },
            time,
        );
        assert!(a_bend.delivered);
        studio.apply_routed_midi(a_bend);
        let b_bend = port_b.route(
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 7_000,
            },
            time,
        );
        assert!(b_bend.delivered);
        studio.apply_routed_midi(b_bend);
        let a_pressure = port_a.route(
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 70,
            },
            time,
        );
        assert!(a_pressure.delivered);
        studio.apply_routed_midi(a_pressure);
        let b_timbre = port_b.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 110,
            },
            time,
        );
        assert!(b_timbre.delivered);
        studio.apply_routed_midi(b_timbre);
        studio.playhead_frame = 24_000;
        let a_off = port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            time,
        );
        assert!(a_off.delivered);
        studio.apply_routed_midi(a_off);
        let b_off = port_b.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
            time,
        );
        assert!(b_off.delivered);
        studio.apply_routed_midi(b_off);
        let mut block = [0.0_f32; 512];
        engine.process_interleaved_at(&mut block, 2, time + 10_000_000);
        let log = messages.lock().unwrap().clone();
        assert!(
            log.contains(&(1, 0x90, 60, 90)),
            "Port A note on channel 1: {log:?}"
        );
        assert!(
            log.contains(&(2, 0x90, 64, 100)),
            "Port B note on distinct channel 2: {log:?}"
        );
        assert!(
            log.iter().any(|(channel, command, data1, data2)| {
                *channel == 1
                    && *command == 0xE0
                    && (u16::from(*data1) | u16::from(*data2) << 7) == 13_000
            }),
            "Port A bend stays on channel 1: {log:?}"
        );
        assert!(
            log.iter().any(|(channel, command, data1, data2)| {
                *channel == 2
                    && *command == 0xE0
                    && (u16::from(*data1) | u16::from(*data2) << 7) == 7_000
            }),
            "Port B bend stays on channel 2: {log:?}"
        );
        assert!(
            !log.iter().any(|(channel, command, data1, data2)| {
                *channel == 1
                    && *command == 0xE0
                    && (u16::from(*data1) | u16::from(*data2) << 7) == 7_000
            }),
            "Port B must not overwrite Port A's response bend: {log:?}"
        );
        assert!(log.contains(&(1, 0x80, 60, 0)));
        assert!(log.contains(&(2, 0x80, 64, 0)));
        assert!(
            !log.contains(&(1, 0x80, 64, 0)),
            "Port B note-off must not release A's same channel"
        );

        let (_, clip, duration) = studio.midi_take.take().unwrap().finish(24_000);
        let a = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
        let b = clip.notes.iter().find(|note| note.pitch == 64).unwrap();
        let ae = a.expression.as_ref().unwrap();
        let be = b.expression.as_ref().unwrap();
        assert_eq!((ae.channel, be.channel), (Some(1), Some(2)));
        let a_pitch: Vec<u16> = ae
            .events(a.duration.ticks())
            .into_iter()
            .filter_map(|(_, kind)| match kind {
                NoteExpressionKind::Pitch(value) => Some(value),
                _ => None,
            })
            .collect();
        let b_pitch: Vec<u16> = be
            .events(b.duration.ticks())
            .into_iter()
            .filter_map(|(_, kind)| match kind {
                NoteExpressionKind::Pitch(value) => Some(value),
                _ => None,
            })
            .collect();
        assert!(
            a_pitch.contains(&13_000) && !a_pitch.contains(&7_000),
            "A recorded pitch {a_pitch:?}"
        );
        assert!(
            b_pitch.contains(&7_000) && !b_pitch.contains(&13_000),
            "B recorded pitch {b_pitch:?}"
        );
        assert_eq!(ae.pressure.last().map(|point| point.value), Some(70));
        assert_eq!(be.timbre.last().map(|point| point.value), Some(110));

        studio.project.tracks[0].clips.push(Clip {
            id: 100,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(duration),
            kind: ClipKind::Midi(clip),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.selected_clip = Some(100);
        let scheduled = studio.compiled_midi_events();
        assert!(
            scheduled.iter().any(|(_, command)| matches!(
                command,
                daw_engine::EngineCommand::LiveMidi {
                    channel: 1,
                    message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(13_000),
                    ..
                }
            )),
            "Arrangement schedules A bend on channel 1"
        );
        assert!(
            scheduled.iter().any(|(_, command)| matches!(
                command,
                daw_engine::EngineCommand::LiveMidi {
                    channel: 2,
                    message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(7_000),
                    ..
                }
            )),
            "Arrangement schedules B bend on channel 2"
        );
        let (bytes, _) = studio.midi_export_bytes(false).unwrap();
        let exported = daw_core::import_midi(&bytes).unwrap();
        let track1 = exported
            .tracks
            .iter()
            .find(|track| track.channel == 1)
            .unwrap();
        let track2 = exported
            .tracks
            .iter()
            .find(|track| track.channel == 2)
            .unwrap();
        let exported_pitches = |track: &daw_core::ImportedMidiTrack| {
            track
                .clip
                .notes
                .iter()
                .filter_map(|note| note.expression.as_ref())
                .flat_map(|expression| expression.pitch.iter().map(|point| point.value))
                .collect::<Vec<_>>()
        };
        assert!(exported_pitches(track1).contains(&13_000));
        assert!(exported_pitches(track2).contains(&7_000));
    }

    #[test]
    fn reopened_syn1_playback_and_offline_render_ignore_mpe_recording_preference() {
        use daw_core::model::{NoteExpression, NoteExpressionPoint};
        let mut source = Studio::with_sample_rate(48_000);
        source.project = Project::new("Saved SYN-1 expression", Tempo::default());
        let native = daw_engine::NativeKind::Poly;
        let mut track = Track::new(1, "SYN-1", TrackKind::Midi);
        track.instrument = Some(daw_core::BuiltinInstrument::native(
            native.bank(),
            native.presets()[0].name,
            native.default_values(),
        ));
        let mut midi = MidiClip::new(vec![
            MidiNote {
                expression: Some(NoteExpression {
                    channel: Some(1),
                    pitch: vec![NoteExpressionPoint {
                        tick: 0,
                        value: 9_000,
                    }],
                    pressure: vec![NoteExpressionPoint { tick: 0, value: 30 }],
                    timbre: vec![NoteExpressionPoint { tick: 0, value: 20 }],
                }),
                step: Default::default(),
                pitch: 60,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(2 * PPQ),
                velocity: 100,
                muted: false,
            },
            MidiNote {
                expression: Some(NoteExpression {
                    channel: Some(2),
                    pitch: vec![NoteExpressionPoint {
                        tick: 0,
                        value: 7_000,
                    }],
                    pressure: vec![NoteExpressionPoint { tick: 0, value: 90 }],
                    timbre: vec![NoteExpressionPoint {
                        tick: 0,
                        value: 110,
                    }],
                }),
                step: Default::default(),
                pitch: 64,
                start: MusicalTime::from_ticks(PPQ / 4),
                duration: MusicalTime::from_ticks(2 * PPQ),
                velocity: 100,
                muted: false,
            },
        ]);
        midi.midi_channel = Some(1);
        track.clips.push(Clip {
            id: 2,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(midi),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        source.project.tracks.push(track);
        source.next_id = 10;
        source.project.prepare_session().unwrap();
        let saved = daw_core::project_to_json(&source.project, false).unwrap();

        let playback = |mpe_recording: bool| -> Vec<f32> {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = daw_core::load_project_bytes(&saved).unwrap().project;
            studio.view = View::Arrangement;
            studio.selected_track = Some(1);
            studio.midi_mpe_recording = mpe_recording;
            let schedule = studio.compiled_arrangement_schedule();
            let mut graph = studio.compiled_graph_with_live(false).unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&schedule));
            let (mut controller, mut engine) = daw_engine::create_engine(graph);
            controller
                .immediate(EngineCommand::SetGain {
                    node: METRONOME_ID,
                    gain: 0.0,
                })
                .unwrap();
            controller.seek_arrangement(0, 1).unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            let mut out = Vec::new();
            let mut block = vec![0.0_f32; 512 * 2];
            for _ in 0..12 {
                engine.process_interleaved(&mut block, 2);
                out.extend(block.chunks_exact(2).map(|frame| frame[0]));
            }
            out
        };
        let default_pref = playback(false);
        let enabled_pref = playback(true);
        assert!(default_pref.iter().any(|sample| sample.abs() > 0.0001));
        assert_eq!(
            default_pref, enabled_pref,
            "saved SYN-1 clip playback must not depend on the MPE recording preference"
        );

        let dir =
            std::env::temp_dir().join(format!("rusty-syn1-preference-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let offline = |mpe_recording: bool, name: &str| -> Vec<f32> {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = daw_core::load_project_bytes(&saved).unwrap().project;
            studio.view = View::Arrangement;
            studio.selected_track = Some(1);
            studio.midi_mpe_recording = mpe_recording;
            let schedule = studio.compiled_arrangement_schedule();
            let graph = studio.compiled_graph_with_live(false).unwrap();
            let path = dir.join(name);
            render_mix_to_wav(graph, &schedule, 6_000, &path, 48_000).unwrap();
            let samples = hound::WavReader::open(&path)
                .unwrap()
                .into_samples::<f32>()
                .map(Result::unwrap)
                .collect::<Vec<_>>();
            let _ = std::fs::remove_file(path);
            samples
        };
        let offline_default = offline(false, "default.wav");
        let offline_enabled = offline(true, "enabled.wav");
        let _ = std::fs::remove_dir_all(dir);
        assert!(offline_default.iter().any(|sample| sample.abs() > 0.0001));
        assert_eq!(
            offline_default, offline_enabled,
            "offline SYN-1 render must not depend on the MPE recording preference"
        );
    }

    #[test]
    fn disabled_mpe_syn1_keeps_legacy_cc74_filter_routing_only_for_syn1() {
        let render = |mpe: bool, cc_channel: u8| {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = Project::new("SYN-1 CC74", Tempo::default());
            let native = daw_engine::NativeKind::Poly;
            let mut track = Track::new(1, "SYN-1", TrackKind::Midi);
            track.instrument = Some(daw_core::BuiltinInstrument::native(
                native.bank(),
                native.presets()[0].name,
                native.default_values(),
            ));
            studio.project.tracks.push(track);
            studio.selected_track = Some(1);
            studio.midi_mpe_recording = mpe;
            let node = Studio::track_midi_node(1).unwrap();
            let graph = studio.compiled_graph_with_live(false).unwrap();
            let (mut controller, mut engine) = daw_engine::create_engine(graph);
            controller.immediate(EngineCommand::Play).unwrap();
            controller
                .immediate(EngineCommand::LiveInputMidi {
                    node,
                    channel: 2,
                    message: LiveMidiMessage::NoteOn(60, 100),
                    generation: 0,
                })
                .unwrap();
            controller
                .immediate(EngineCommand::LiveInputMidi {
                    node,
                    channel: cc_channel,
                    message: LiveMidiMessage::ControlChange(74, 127),
                    generation: 0,
                })
                .unwrap();
            let mut out = Vec::new();
            for _ in 0..4 {
                let mut block = vec![0.0_f32; 128 * 2];
                engine.process_interleaved(&mut block, 2);
                out.extend(block.chunks_exact(2).map(|frame| frame[0]));
            }
            out
        };
        let legacy_ch2 = render(false, 2);
        let legacy_ch0 = render(false, 0);
        assert!(
            legacy_ch2.iter().any(|sample| sample.abs() > 0.000_001),
            "SYN-1 renders a note"
        );
        assert_eq!(
            legacy_ch2, legacy_ch0,
            "MPE-disabled SYN-1 channel-2 CC74 must match the legacy channel-0 filter path"
        );
        let mpe_ch2 = render(true, 2);
        let mpe_ch0 = render(true, 0);
        assert_ne!(
            mpe_ch2, mpe_ch0,
            "MPE-enabled SYN-1 keeps member-channel CC74 distinct from master cutoff"
        );
    }

    struct MemberRouterFixture {
        studio: Studio,
        port_a: LiveMidiRouter,
        port_b: LiveMidiRouter,
        messages: MidiLog,
        _controller: daw_engine::Controller,
        engine: daw_engine::RenderEngine,
        _node: u32,
    }

    fn member_router_fixture() -> MemberRouterFixture {
        let messages = Arc::new(Mutex::new(Vec::new()));
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Member router", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        studio.sync_live_midi();
        let node = Studio::track_midi_node(1).unwrap();
        let mut builder = GraphBuilder::new(48_000);
        let mut node_spec = NodeSpec::midi(node);
        node_spec.source = Source::SoundFont {
            instrument: Box::new(MidiRecorder {
                messages: Arc::clone(&messages),
            }),
        };
        builder.add_node(node_spec).add_node(NodeSpec::master(9));
        builder.route(node, 9, 1.0);
        let (controller, engine) = daw_engine::create_engine(builder.build().unwrap());
        let shared = studio.midi_live.clone();
        *shared.sender.lock().unwrap() = Some(controller.live_midi_sender());
        let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        for channel in 1..16 {
            targets.lock().unwrap()[channel] = (node, 1);
        }
        let port_a = LiveMidiRouter::with_port(
            shared.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let port_b = LiveMidiRouter::with_port(
            shared,
            "Port B".into(),
            targets,
            Arc::new(AtomicBool::new(true)),
        );
        MemberRouterFixture {
            studio,
            port_a,
            port_b,
            messages,
            _controller: controller,
            engine,
            _node: node,
        }
    }

    fn process_engine(engine: &mut daw_engine::RenderEngine, time_ns: u64) {
        let mut block = [0.0_f32; 512];
        engine.process_interleaved_at(&mut block, 2, time_ns);
    }

    fn advance_router_time(time: &mut u64) -> u64 {
        *time = time.saturating_add(100_000);
        *time
    }

    #[test]
    fn controller_only_member_traffic_reclaims_ephemeral_channels_and_scopes_by_destination() {
        let shared = LiveMidiShared::default();
        shared.mpe_recording.store(true, Ordering::Release);
        let targets = member_node_table(2);
        let mut port_a = LiveMidiRouter::with_port(
            shared.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        // Controller-only traffic with no engine delivery must not consume
        // strong note capacity.
        let time = live_clock_ns();
        for channel in 1..16u8 {
            assert!(
                !port_a
                    .route(
                        MidiInputEvent::PitchBend {
                            channel,
                            value: 9_000 + u16::from(channel),
                        },
                        time,
                    )
                    .delivered
            );
            assert!(
                !port_a
                    .route(
                        MidiInputEvent::ControlChange {
                            channel,
                            controller: 74,
                            value: 100,
                        },
                        time,
                    )
                    .delivered
            );
        }
        *shared.sender.lock().unwrap() = Some(engine_sender());
        let mut port_b = LiveMidiRouter::with_port(
            shared.clone(),
            "Port B".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let note_time = time + 1;
        let routed = port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            note_time,
        );
        assert!(
            routed.delivered,
            "controller-only A must not reject B's first note"
        );
        assert_eq!(routed.node, Some(2));
        assert!(matches!(
            shared.take_note_route(&Arc::from("Port B"), note_time, 1, 60),
            Some(RoutedMemberOutcome::Channel(_))
        ));

        // Per-destination ownership: filling destination 2 with strong groups
        // must not block destination 3 or leak via a route change.
        let node2 = member_node_table(2);
        let node3 = member_node_table(3);
        let shared = LiveMidiShared::default();
        shared.mpe_recording.store(true, Ordering::Release);
        *shared.sender.lock().unwrap() = Some(engine_sender());
        let mut a = LiveMidiRouter::with_port(
            shared.clone(),
            "A".into(),
            Arc::clone(&node2),
            Arc::new(AtomicBool::new(true)),
        );
        for channel in 1..16u8 {
            assert!(
                a.route(
                    MidiInputEvent::NoteOn {
                        channel,
                        note: 40 + channel,
                        velocity: 90,
                    },
                    time,
                )
                .delivered
            );
        }
        let mut other_destination = LiveMidiRouter::with_port(
            shared.clone(),
            "Other".into(),
            Arc::clone(&node3),
            Arc::new(AtomicBool::new(true)),
        );
        assert!(
            other_destination
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 64,
                        velocity: 100,
                    },
                    time + 2,
                )
                .delivered,
            "capacity must be scoped per destination node"
        );
        let mut changed_route = LiveMidiRouter::with_port(
            shared,
            "Changed".into(),
            node2,
            Arc::new(AtomicBool::new(true)),
        );
        // Switching the table to node 3 gives that destination its own book.
        *changed_route.targets.lock().unwrap() = *node3.lock().unwrap();
        assert!(
            changed_route
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 67,
                        velocity: 100,
                    },
                    time + 3,
                )
                .delivered
        );
    }

    #[test]
    fn reallocated_member_channel_restores_expression_for_each_owner() {
        use daw_core::model::NoteExpressionKind;
        let mut fixture = member_router_fixture();
        let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        let mut time = live_clock_ns();
        let next_time = |time: &mut u64| {
            *time = time.saturating_add(100_000);
            *time
        };
        let apply = |studio: &mut Studio, routed: RoutedMidi| studio.apply_routed_midi(routed);
        // Phase 1: Port A plays member 1 with non-neutral expression, then
        // releases the note. The channel becomes free but A's state remains.
        fixture.studio.playhead_frame = 0;
        let routed = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            next_time(&mut time),
        );
        apply(&mut fixture.studio, routed);
        fixture.studio.playhead_frame = 6_000;
        for event in [
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 13_000,
            },
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 80,
            },
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 110,
            },
        ] {
            let routed = fixture.port_a.route(event, next_time(&mut time));
            assert!(routed.delivered);
            apply(&mut fixture.studio, routed);
        }
        fixture.studio.playhead_frame = 12_000;
        let routed = fixture.port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            next_time(&mut time),
        );
        assert!(routed.delivered);
        apply(&mut fixture.studio, routed);
        process_engine(&mut fixture.engine, time + 1_000_000);
        fixture.messages.lock().unwrap().clear();

        // Phase 2: B plays the same member channel without sending expression.
        // Before NoteOn the worker must receive B's complete neutral state.
        fixture.studio.playhead_frame = 24_000;
        let routed = fixture.port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            next_time(&mut time),
        );
        assert!(routed.delivered);
        apply(&mut fixture.studio, routed);
        fixture.studio.playhead_frame = 30_000;
        let routed = fixture.port_b.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
            next_time(&mut time),
        );
        apply(&mut fixture.studio, routed);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let note_at = log
            .iter()
            .position(|&(channel, command, note, velocity)| {
                channel == 1 && command == 0x90 && note == 64 && velocity == 100
            })
            .unwrap_or_else(|| panic!("B note missing: {log:?}"));
        let bend_at = log
            .iter()
            .position(|&(channel, command, d1, d2)| {
                channel == 1 && command == 0xE0 && (u16::from(d1) | (u16::from(d2) << 7)) == 8192
            })
            .unwrap_or_else(|| panic!("B neutral bend restore missing: {log:?}"));
        let pressure_at = log
            .iter()
            .position(|&(channel, command, _, value)| channel == 1 && command == 0xD0 && value == 0)
            .unwrap_or_else(|| panic!("B neutral pressure restore missing: {log:?}"));
        let timbre_at = log
            .iter()
            .position(|&(channel, command, controller, value)| {
                channel == 1 && command == 0xB0 && controller == 74 && value == 64
            })
            .unwrap_or_else(|| panic!("B neutral timbre restore missing: {log:?}"));
        assert!(
            bend_at < note_at && pressure_at < note_at && timbre_at < note_at,
            "{log:?}"
        );
        assert!(
            !log.iter().any(|&(channel, command, d1, d2)| {
                channel == 1 && command == 0xE0 && (u16::from(d1) | (u16::from(d2) << 7)) == 13_000
            }),
            "B inherited A's bend: {log:?}"
        );
        fixture.messages.lock().unwrap().clear();

        // Phase 3: A returns. Its saved bend, pressure and timbre are restored
        // completely before the NoteOn.
        fixture.studio.playhead_frame = 36_000;
        let routed = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            next_time(&mut time),
        );
        assert!(routed.delivered);
        apply(&mut fixture.studio, routed);
        fixture.studio.playhead_frame = 42_000;
        let routed = fixture.port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            next_time(&mut time),
        );
        apply(&mut fixture.studio, routed);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let note_at = log
            .iter()
            .position(|&(channel, command, note, velocity)| {
                channel == 1 && command == 0x90 && note == 60 && velocity == 90
            })
            .unwrap_or_else(|| panic!("A return note missing: {log:?}"));
        let bend_at = log
            .iter()
            .position(|&(channel, command, d1, d2)| {
                channel == 1 && command == 0xE0 && (u16::from(d1) | (u16::from(d2) << 7)) == 13_000
            })
            .unwrap_or_else(|| panic!("A pitch restore missing: {log:?}"));
        let pressure_at = log
            .iter()
            .position(|&(channel, command, value, _)| {
                channel == 1 && command == 0xD0 && value == 80
            })
            .unwrap_or_else(|| panic!("A pressure restore missing: {log:?}"));
        let timbre_at = log
            .iter()
            .position(|&(channel, command, controller, value)| {
                channel == 1 && command == 0xB0 && controller == 74 && value == 110
            })
            .unwrap_or_else(|| panic!("A timbre restore missing: {log:?}"));
        assert!(
            bend_at < note_at && pressure_at < note_at && timbre_at < note_at,
            "{log:?}"
        );

        let (_, clip, _) = fixture.studio.midi_take.take().unwrap().finish(48_000);
        let b = clip
            .notes
            .iter()
            .find(|note| note.pitch == 64)
            .expect("B recorded note");
        let b_expression = b.expression.as_ref().unwrap();
        assert_eq!(b_expression.pitch[0].value, 8192);
        assert_eq!(b_expression.pressure[0].value, 0);
        assert_eq!(b_expression.timbre[0].value, 64);
        let a_return = clip
            .notes
            .iter()
            .filter(|note| note.pitch == 60 && note.velocity == 90)
            .max_by_key(|note| note.start.ticks())
            .expect("A return recorded note");
        let a_expression = a_return.expression.as_ref().unwrap();
        assert_eq!(a_expression.pitch[0].value, 13_000);
        assert_eq!(a_expression.pressure[0].value, 80);
        assert_eq!(a_expression.timbre[0].value, 110);
        let pitch_values: Vec<u16> = a_expression
            .events(a_return.duration.ticks())
            .into_iter()
            .filter_map(|(_, kind)| match kind {
                NoteExpressionKind::Pitch(value) => Some(value),
                _ => None,
            })
            .collect();
        assert!(pitch_values.contains(&13_000));
    }

    #[test]
    fn sustain_retains_member_ownership_and_releases_exact_channel() {
        let mut fixture = member_router_fixture();
        let mut time = live_clock_ns();
        let routed = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        let routed = fixture.port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let a_channel = log
            .iter()
            .find(|&&(_, command, note, _)| command == 0x90 && note == 60)
            .map(|&(channel, _, _, _)| channel)
            .unwrap_or_else(|| panic!("A note missing: {log:?}"));
        assert!(log.contains(&(a_channel, 0xB0, 64, 127)), "{log:?}");
        fixture.messages.lock().unwrap().clear();

        let routed = fixture.port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        let routed = fixture.port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        assert!(log.contains(&(a_channel, 0x80, 60, 0)), "{log:?}");
        let b_channel = log
            .iter()
            .find(|&&(_, command, note, _)| command == 0x90 && note == 64)
            .map(|&(channel, _, _, _)| channel)
            .unwrap_or_else(|| panic!("B note missing: {log:?}"));
        assert_ne!(
            b_channel, a_channel,
            "A's active sustain must retain its effective channel: {log:?}"
        );
        fixture.messages.lock().unwrap().clear();

        // Pedal-up must use the exact channel that received pedal-down, even
        // though B now owns another member channel.
        let routed = fixture.port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        assert!(log.contains(&(a_channel, 0xB0, 64, 0)), "{log:?}");
        assert!(!log.contains(&(b_channel, 0xB0, 64, 0)), "{log:?}");
        fixture.messages.lock().unwrap().clear();

        // Release B, then verify ChannelPanic drops A's obligation and lets a
        // new owner take the channel; a late pedal-up cannot touch B.
        let routed = fixture.port_b.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        let routed = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 67,
                velocity: 90,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        let routed = fixture.port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let panic_channel = log
            .iter()
            .find(|&&(_, command, note, _)| command == 0x90 && note == 67)
            .map(|&(channel, _, _, _)| channel)
            .unwrap_or_else(|| panic!("A second note missing: {log:?}"));
        fixture.messages.lock().unwrap().clear();
        let routed = fixture.port_a.route(
            MidiInputEvent::AllNotesOff { channel: 1 },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        assert!(
            log.contains(&(panic_channel, 0xB0, 120, 0)),
            "panic must target A's effective channel: {log:?}"
        );
        fixture.messages.lock().unwrap().clear();
        let mut port_c = LiveMidiRouter::with_port(
            fixture.port_a.shared.clone(),
            "Port C".into(),
            Arc::clone(&fixture.port_a.targets),
            Arc::new(AtomicBool::new(true)),
        );
        let routed = port_c.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 70,
                velocity: 100,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        assert!(
            log.iter().any(|&(channel, command, note, _)| {
                channel == a_channel && command == 0x90 && note == 70
            }),
            "panic released A's preferred channel for a fresh owner: {log:?}"
        );
        fixture.messages.lock().unwrap().clear();
        let routed = port_c.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 70,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        let routed = fixture.port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 62,
                velocity: 100,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let b_reclaimed = log
            .iter()
            .find(|&&(_, command, note, _)| command == 0x90 && note == 62)
            .map(|&(channel, _, _, _)| channel)
            .unwrap_or_else(|| panic!("B reclaimed note missing: {log:?}"));
        fixture.messages.lock().unwrap().clear();
        let routed = fixture.port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        assert!(
            !log.contains(&(b_reclaimed, 0xB0, 64, 0)),
            "A's post-panic pedal-up must not release B: {log:?}"
        );
        fixture.messages.lock().unwrap().clear();

        // A disconnect/reset generation clears the ownership book too.
        let routed = fixture.port_b.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 62,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        fixture.port_a.shared.reset.fetch_add(1, Ordering::Release);
        let routed = fixture.port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 65,
                velocity: 100,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        assert!(
            log.iter().any(|&(channel, command, note, _)| {
                channel == 1 && command == 0x90 && note == 65
            }),
            "disconnect generation resets routing book: {log:?}"
        );
    }

    #[test]
    fn pre_record_port_snapshots_seed_arrangement_and_session_take_initialization() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Snapshots start", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        let node = Studio::track_midi_node(1).unwrap();
        let routed = |port: &str, event| RoutedMidi {
            port: Arc::from(port),
            event,
            time_ns: 0,
            node: Some(node),
            delivered: true,
            retrigger_release: None,
            delivery_id: 0,
        };
        for (port, bend, pressure, timbre) in
            [("Port A", 13_000, 80, 110), ("Port B", 7_000, 20, 30)]
        {
            studio.apply_routed_midi(routed(
                port,
                MidiInputEvent::PitchBend {
                    channel: 1,
                    value: bend,
                },
            ));
            studio.apply_routed_midi(routed(
                port,
                MidiInputEvent::ChannelPressure {
                    channel: 1,
                    value: pressure,
                },
            ));
            studio.apply_routed_midi(routed(
                port,
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 74,
                    value: timbre,
                },
            ));
        }
        assert_eq!(studio.midi_expression_snapshots_for(1).len(), 2);

        // Arrangement uses the actual Studio start path.
        studio.computer_keyboard = true;
        let _transport = TestTransportGuard::enable();
        studio.playing = true;
        studio.playhead_frame = 0;
        studio.view = View::Arrangement;
        studio.start_midi_take(1);
        assert!(studio.midi_take.is_some(), "arrangement take started");
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
        ));
        studio.playhead_frame = 12_000;
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
        ));
        studio.playhead_frame = 24_000;
        studio.apply_routed_midi(routed(
            "Port A",
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
        ));
        studio.apply_routed_midi(routed(
            "Port B",
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
        ));
        let (_, clip, _) = studio.midi_take.take().unwrap().finish(24_000);
        let a = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
        let b = clip.notes.iter().find(|note| note.pitch == 64).unwrap();
        let a_expression = a.expression.as_ref().unwrap();
        let b_expression = b.expression.as_ref().unwrap();
        assert_eq!(
            (
                a_expression.pitch[0].value,
                a_expression.pressure[0].value,
                a_expression.timbre[0].value
            ),
            (13_000, 80, 110),
            "arrangement take seeded A's snapshot"
        );
        assert_eq!(
            (
                b_expression.pitch[0].value,
                b_expression.pressure[0].value,
                b_expression.timbre[0].value
            ),
            (7_000, 20, 30),
            "arrangement take seeded B's independent snapshot"
        );

        // Session start builds through the same initial_midi_take helper.
        let mut session_take = studio.initial_midi_take(1, 0, None);
        session_take.note_on_from_port(1, 60, 90, 0, Arc::from("Port A"));
        session_take.note_on_from_port(1, 64, 100, 0, Arc::from("Port B"));
        session_take.note_off_from_port(1, 60, 12_000, &Arc::from("Port A"));
        session_take.note_off_from_port(1, 64, 12_000, &Arc::from("Port B"));
        let (_, clip, _) = session_take.finish(12_000);
        let a = clip.notes.iter().find(|note| note.pitch == 60).unwrap();
        let b = clip.notes.iter().find(|note| note.pitch == 64).unwrap();
        let a_expression = a.expression.as_ref().unwrap();
        let b_expression = b.expression.as_ref().unwrap();
        assert_eq!(
            (
                a_expression.pitch[0].value,
                a_expression.pressure[0].value,
                a_expression.timbre[0].value
            ),
            (13_000, 80, 110),
            "session take seeded A's snapshot"
        );
        assert_eq!(
            (
                b_expression.pitch[0].value,
                b_expression.pressure[0].value,
                b_expression.timbre[0].value
            ),
            (7_000, 20, 30),
            "session take seeded B's independent snapshot"
        );
    }

    #[test]
    fn sixteenth_member_group_is_rejected_deterministically_and_disclosed() {
        let messages = Arc::new(Mutex::new(Vec::new()));
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Full members", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        studio.sync_live_midi();
        let node = Studio::track_midi_node(1).unwrap();
        let mut builder = GraphBuilder::new(48_000);
        let mut node_spec = NodeSpec::midi(node);
        node_spec.source = Source::SoundFont {
            instrument: Box::new(MidiRecorder {
                messages: Arc::clone(&messages),
            }),
        };
        builder.add_node(node_spec).add_node(NodeSpec::master(9));
        builder.route(node, 9, 1.0);
        let (controller_engine, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        let shared = studio.midi_live.clone();
        *shared.sender.lock().unwrap() = Some(controller_engine.live_midi_sender());
        let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        for channel in 1..16 {
            targets.lock().unwrap()[channel] = (node, 1);
        }
        let mut port_a = LiveMidiRouter::with_port(
            shared.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_b = LiveMidiRouter::with_port(
            shared,
            "Port B".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let time = live_clock_ns();
        for channel in 1..16u8 {
            let routed = port_a.route(
                MidiInputEvent::NoteOn {
                    channel,
                    note: 59 + channel,
                    velocity: 90,
                },
                time,
            );
            assert!(
                routed.delivered,
                "initial member group {channel} must allocate"
            );
        }
        let rejected = port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 80,
                velocity: 100,
            },
            time,
        );
        assert!(
            !rejected.delivered,
            "sixteenth simultaneous member group cannot collide"
        );
        assert_eq!(
            rejected.node, None,
            "rejected member note is not sent to the engine"
        );
        studio.apply_routed_midi(rejected);
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("member channels")),
            "the unrepresentable collision must be disclosed: {:?}",
            studio.error
        );
        let mut block = [0.0_f32; 512];
        engine.process_interleaved_at(&mut block, 2, time + 10_000_000);
        let log = messages.lock().unwrap().clone();
        assert_eq!(
            log.iter()
                .filter(|(_, command, _, _)| *command == 0x90)
                .count(),
            15,
            "only the fifteen representable member notes reach the instrument: {log:?}"
        );
        assert!(!log.contains(&(1, 0x90, 80, 100)));

        // Releasing one group frees its channel deterministically.
        assert!(
            port_a
                .route(
                    MidiInputEvent::NoteOff {
                        channel: 7,
                        note: 66
                    },
                    time + 1,
                )
                .delivered
        );
        let accepted = port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 80,
                velocity: 100,
            },
            time + 2,
        );
        assert!(
            accepted.delivered,
            "free channel 7 is allocated to the new group"
        );
        assert_eq!(accepted.node, Some(node));
        messages.lock().unwrap().clear();
        engine.process_interleaved_at(&mut block, 2, time + 20_000_000);
        let log = messages.lock().unwrap().clone();
        assert!(
            log.contains(&(7, 0x90, 80, 100)),
            "new group uses freed channel 7: {log:?}"
        );
        assert!(
            !log.iter().any(|(channel, command, note, _)| {
                *channel == 1 && *command == 0x90 && *note == 80
            }),
            "no silent fallback to source channel: {log:?}"
        );
    }

    #[test]
    fn failed_first_noteon_and_sustain_delivery_release_strong_reservations() {
        for failed_sustain in [false, true] {
            let shared = LiveMidiShared::default();
            shared.mpe_recording.store(true, Ordering::Release);
            let targets = member_node_table(2);
            let mut port_a = LiveMidiRouter::with_port(
                shared.clone(),
                "Port A".into(),
                Arc::clone(&targets),
                Arc::new(AtomicBool::new(true)),
            );
            let time = live_clock_ns();
            for channel in 1..16u8 {
                let event = if failed_sustain {
                    MidiInputEvent::Sustain {
                        channel,
                        value: 127,
                    }
                } else {
                    MidiInputEvent::NoteOn {
                        channel,
                        note: 60,
                        velocity: 90,
                    }
                };
                let routed = port_a.route(event, time + u64::from(channel));
                assert!(!routed.delivered, "delivery must fail without an engine");
            }
            *shared.sender.lock().unwrap() = Some(engine_sender());
            let mut port_b = LiveMidiRouter::with_port(
                shared.clone(),
                "Port B".into(),
                Arc::clone(&targets),
                Arc::new(AtomicBool::new(true)),
            );
            let routed = port_b.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 64,
                    velocity: 100,
                },
                time + 100,
            );
            assert!(
                routed.delivered,
                "failed {} delivery leaked strong reservations",
                if failed_sustain {
                    "sustain"
                } else {
                    "first NoteOn"
                }
            );
            assert!(matches!(
                shared.take_note_route(&Arc::from("Port B"), time + 100, 1, 64),
                Some(RoutedMemberOutcome::Channel(1))
            ));
        }
    }

    #[test]
    fn live_cc121_expands_mapped_rests_and_reclaims_member_sustain() {
        let mut fixture = member_router_fixture();
        let mut time = live_clock_ns();
        let routed = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        for event in [
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 13_000,
            },
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 80,
            },
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 110,
            },
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
        ] {
            assert!(
                fixture
                    .port_a
                    .route(event, advance_router_time(&mut time))
                    .delivered
            );
        }
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let a_channel = log
            .iter()
            .find(|&&(_, command, note, _)| command == 0x90 && note == 60)
            .map(|&(channel, _, _, _)| channel)
            .unwrap_or_else(|| panic!("A note missing: {log:?}"));
        fixture.messages.lock().unwrap().clear();
        // Release the note but keep the pedal down: the strong sustain
        // reservation keeps the channel until CC121 clears it.
        assert!(
            fixture
                .port_a
                .route(
                    MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60
                    },
                    advance_router_time(&mut time),
                )
                .delivered
        );
        let routed = fixture.port_a.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 121,
                value: 0,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        for wanted in [
            (a_channel, 0xE0, 0, 64),
            (a_channel, 0xB0, 1, 0),
            (a_channel, 0xD0, 0, 0),
            (a_channel, 0xB0, 64, 0),
            (a_channel, 0xB0, 11, 127),
            (a_channel, 0xB0, 74, 64),
            (a_channel, 0xB0, 121, 0),
        ] {
            assert!(log.contains(&wanted), "CC121 missing {wanted:?}: {log:?}");
        }
        assert!(
            !log.iter().any(|&(channel, command, controller, value)| {
                channel == 0 && command == 0xB0 && (controller, value) == (64, 0)
            }),
            "member CC121 leaked a master pedal reset: {log:?}"
        );
        fixture.messages.lock().unwrap().clear();
        // The released sustain reservation no longer blocks the channel.
        let routed = fixture.port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        assert!(
            log.contains(&(a_channel, 0x90, 64, 100)),
            "B did not reclaim/reset: {log:?}"
        );
    }

    #[test]
    fn recorded_member_sustain_preserves_channel_through_arrangement_and_export() {
        let mut fixture = member_router_fixture();
        let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        let mut time = live_clock_ns();
        fixture.studio.playhead_frame = 0;
        let apply = |studio: &mut Studio, routed: RoutedMidi| {
            assert!(routed.delivered);
            studio.apply_routed_midi(routed);
        };
        let routed = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            advance_router_time(&mut time),
        );
        apply(&mut fixture.studio, routed);
        let routed = fixture.port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            advance_router_time(&mut time),
        );
        apply(&mut fixture.studio, routed);
        let routed = fixture.port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            advance_router_time(&mut time),
        );
        apply(&mut fixture.studio, routed);
        let routed = fixture.port_b.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            advance_router_time(&mut time),
        );
        apply(&mut fixture.studio, routed);
        fixture.studio.playhead_frame = 12_000;
        for (port, note) in [(&mut fixture.port_a, 60), (&mut fixture.port_b, 64)] {
            let routed = port.route(
                MidiInputEvent::NoteOff { channel: 1, note },
                advance_router_time(&mut time),
            );
            apply(&mut fixture.studio, routed);
        }
        fixture.studio.playhead_frame = 24_000;
        for port in [&mut fixture.port_a, &mut fixture.port_b] {
            let routed = port.route(
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 0,
                },
                advance_router_time(&mut time),
            );
            apply(&mut fixture.studio, routed);
        }
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        assert!(
            log.contains(&(1, 0xB0, 64, 127)),
            "A sustain not on channel 1: {log:?}"
        );
        assert!(
            log.contains(&(2, 0xB0, 64, 127)),
            "B sustain not on channel 2: {log:?}"
        );
        assert!(!log.iter().any(|&(channel, command, controller, _)| {
            channel == 0 && command == 0xB0 && controller == 64
        }));
        let (_, clip, duration) = fixture.studio.midi_take.take().unwrap().finish(48_000);
        let mut lanes: Vec<_> = clip
            .controllers
            .iter()
            .filter(|lane| lane.target == ControllerTarget::Cc(64))
            .collect();
        assert_eq!(lanes.len(), 2, "member sustain lanes must stay split");
        lanes.sort_by_key(|lane| lane.midi_channel);
        assert_eq!(lanes[0].midi_channel, Some(1));
        assert_eq!(lanes[1].midi_channel, Some(2));
        for lane in lanes {
            assert!(lane.points.iter().all(|point| point.step));
            assert_eq!(
                ControllerTarget::Cc(64).to_raw(lane.points.first().unwrap().value),
                127
            );
            assert_eq!(
                ControllerTarget::Cc(64).to_raw(lane.points.last().unwrap().value),
                0
            );
        }
        fixture.studio.project.tracks[0].clips.clear();
        let clip_id = 100;
        fixture.studio.project.tracks[0].clips.push(Clip {
            id: clip_id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(duration),
            kind: ClipKind::Midi(clip.clone()),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        fixture.studio.view = View::Arrangement;
        let events = fixture.studio.compiled_midi_events();
        let has = |channel: u8, value: u8| {
            events.iter().any(|(_, command)| {
                matches!(
                    command,
                    EngineCommand::LiveMidi {
                        channel: event_channel,
                        message: LiveMidiMessage::ControlChange(64, event_value),
                        ..
                    } if *event_channel == channel && *event_value == value
                )
            })
        };
        assert!(
            has(1, 127) && has(2, 127),
            "Arrangement sustain lanes lost channel: {events:?}"
        );
        assert!(!has(0, 127), "recorded member sustain leaked onto master");
        let (bytes, _) = fixture.studio.midi_export_bytes(true).unwrap();
        let imported = daw_core::import_midi(&bytes).unwrap();
        let channel_1 = imported
            .tracks
            .iter()
            .find(|track| track.channel == 1)
            .unwrap_or_else(|| panic!("export missing channel 1: {imported:?}"));
        assert!(
            channel_1
                .clip
                .controller(ControllerTarget::Cc(64))
                .is_some(),
            "exported SMF lost channel-1 sustain"
        );
        assert!(
            imported
                .tracks
                .iter()
                .filter(|track| track.channel == 0)
                .all(|track| track.clip.controller(ControllerTarget::Cc(64)).is_none()),
            "exported SMF put member sustain on master: {imported:?}"
        );
    }

    #[test]
    fn recorded_member_cc121_resets_sustain_lane_and_reclaims_effective_channel() {
        let mut fixture = member_router_fixture();
        let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        let mut time = live_clock_ns();
        fixture.studio.playhead_frame = 0;
        let mut routed = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            advance_router_time(&mut time),
        );
        fixture.studio.apply_routed_midi(routed);
        routed = fixture.port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            advance_router_time(&mut time),
        );
        fixture.studio.apply_routed_midi(routed);
        routed = fixture.port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            advance_router_time(&mut time),
        );
        fixture.studio.apply_routed_midi(routed);
        fixture.studio.playhead_frame = 12_000;
        routed = fixture.port_a.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 121,
                value: 0,
            },
            advance_router_time(&mut time),
        );
        fixture.studio.apply_routed_midi(routed);
        let routed = fixture.port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            advance_router_time(&mut time),
        );
        let b_route =
            fixture
                .port_b
                .shared
                .take_note_route(&Arc::from("Port B"), routed.time_ns, 1, 64);
        assert!(
            matches!(b_route, Some(RoutedMemberOutcome::Channel(1))),
            "CC121 must release the sustained member reservation: {b_route:?}"
        );
        let (_, clip, _) = fixture.studio.midi_take.take().unwrap().finish(48_000);
        let lane = clip
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64))
            .expect("recorded sustain lane");
        assert_eq!(lane.midi_channel, Some(1));
        assert_eq!(
            lane.points
                .iter()
                .map(|point| (
                    point.time.ticks(),
                    ControllerTarget::Cc(64).to_raw(point.value)
                ))
                .collect::<Vec<_>>(),
            vec![(0, 127), (PPQ / 2 - 1, 127), (PPQ / 2, 0)],
            "member CC121 must record its neutral pedal reset at the reset tick"
        );
    }

    #[test]
    fn pre_record_snapshot_reset_keeps_live_state_across_playback_start() {
        let mut fixture = member_router_fixture();
        let mut time = live_clock_ns();
        fixture.studio.playhead_frame = 0;
        for event in [
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 13_000,
            },
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 80,
            },
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 110,
            },
        ] {
            let routed = fixture.port_a.route(event, advance_router_time(&mut time));
            assert!(routed.delivered);
            fixture.studio.apply_routed_midi(routed);
        }
        let node = fixture._node;
        assert_eq!(fixture.studio.midi_expression_snapshots_for(1).len(), 1);
        fixture.studio.midi_reset_routing_preserving_expression();
        assert_eq!(
            fixture.studio.midi_expression_snapshots_for(1).len(),
            1,
            "playback-start reset must preserve UI snapshots"
        );
        assert_eq!(
            fixture
                .studio
                .midi_live
                .member_expression
                .lock()
                .unwrap()
                .get(&(node, Arc::from("Port A"), 1))
                .map(|state| (state.pitch, state.pressure, state.timbre)),
            Some((13_000, 80, 110)),
            "playback-start reset must restore live router state"
        );
        let routed = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        fixture.studio.apply_routed_midi(routed);
    }
    #[test]
    fn shared_route_lock_orders_release_and_panic_before_reassignment() {
        for panic in [false, true] {
            let mut fixture = member_router_fixture();
            let base = live_clock_ns();
            let routed = fixture.port_a.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 90,
                },
                base,
            );
            assert!(routed.delivered);
            let shared = fixture.port_a.shared.clone();
            let (paused_tx, paused_rx) = std::sync::mpsc::sync_channel(0);
            let (resume_tx, resume_rx) = std::sync::mpsc::sync_channel(0);
            let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(0);
            let first_locked = Arc::new(AtomicBool::new(false));
            let point = if panic {
                "panic_before_send"
            } else {
                "noteoff_before_send"
            };
            let hook_first = Arc::clone(&first_locked);
            *shared.route_hook.lock().unwrap() = Some(Box::new(move |point_now| {
                if point_now == "route_locked" {
                    if hook_first.swap(true, Ordering::SeqCst) {
                        let _ = entered_tx.try_send(());
                    }
                } else if point_now == point {
                    let _ = paused_tx.send(());
                    let _ = resume_rx.recv();
                }
            }));
            let mut port_a = fixture.port_a;
            let mut port_b = fixture.port_b;
            let a_time = base + 100;
            let a_handle = std::thread::spawn(move || {
                let event = if panic {
                    MidiInputEvent::AllNotesOff { channel: 1 }
                } else {
                    MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60,
                    }
                };
                let routed = port_a.route(event, a_time);
                assert!(routed.delivered, "A event failed: {routed:?}");
            });
            paused_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("A did not reach its pause point");
            let b_time = base + 200;
            let b_handle = std::thread::spawn(move || {
                let routed = port_b.route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 64,
                        velocity: 100,
                    },
                    b_time,
                );
                assert!(routed.delivered, "B event failed: {routed:?}");
                routed
            });
            let entered_early = entered_rx.recv_timeout(Duration::from_millis(80)).is_ok();
            let _ = resume_tx.send(());
            a_handle.join().unwrap();
            let _ = b_handle.join().unwrap();
            assert!(
                !entered_early,
                "port B entered routing before A finished (panic={panic})"
            );
            assert!(matches!(
                shared.take_note_route(&Arc::from("Port B"), b_time, 1, 64),
                Some(RoutedMemberOutcome::Channel(1))
            ));
            process_engine(&mut fixture.engine, base + 10_000_000);
            let log = fixture.messages.lock().unwrap().clone();
            let a_done = log
                .iter()
                .position(|&(channel, command, note, value)| {
                    channel == 1
                        && if panic {
                            command == 0xB0 && note == 120 && value == 0
                        } else {
                            command == 0x80 && note == 60
                        }
                })
                .unwrap_or_else(|| panic!("A release/panic missing: {log:?}"));
            let b_note = log
                .iter()
                .position(|&(channel, command, note, velocity)| {
                    channel == 1 && command == 0x90 && note == 64 && velocity == 100
                })
                .unwrap_or_else(|| panic!("B note missing: {log:?}"));
            assert!(
                a_done < b_note,
                "A's late release/panic landed after B reassigned channel (panic={panic}): {log:?}"
            );
        }
    }

    #[test]
    fn shared_route_lock_keeps_controller_restoration_and_note_contiguous() {
        let mut fixture = member_router_fixture();
        let base = live_clock_ns();
        let shared = fixture.port_a.shared.clone();
        let (paused_tx, paused_rx) = std::sync::mpsc::sync_channel(0);
        let (resume_tx, resume_rx) = std::sync::mpsc::sync_channel(0);
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(0);
        let first_locked = Arc::new(AtomicBool::new(false));
        let restore_paused = Arc::new(AtomicBool::new(false));
        let hook_first = Arc::clone(&first_locked);
        let hook_paused = Arc::clone(&restore_paused);
        *shared.route_hook.lock().unwrap() = Some(Box::new(move |point| {
            if point == "route_locked" {
                if hook_first.swap(true, Ordering::SeqCst) {
                    let _ = entered_tx.try_send(());
                }
            } else if point == "restore_after_first" && !hook_paused.swap(true, Ordering::SeqCst) {
                let _ = paused_tx.send(());
                let _ = resume_rx.recv();
            }
        }));
        let mut port_a = fixture.port_a;
        let mut port_b = fixture.port_b;
        let a_time = base + 100;
        let a_handle = std::thread::spawn(move || {
            let routed = port_a.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 90,
                },
                a_time,
            );
            assert!(routed.delivered);
        });
        paused_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("A did not pause during restoration");
        let b_time = base + 200;
        let b_handle = std::thread::spawn(move || {
            let routed = port_b.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 64,
                    velocity: 100,
                },
                b_time,
            );
            assert!(routed.delivered);
            routed
        });
        let entered_early = entered_rx.recv_timeout(Duration::from_millis(80)).is_ok();
        let _ = resume_tx.send(());
        a_handle.join().unwrap();
        let _ = b_handle.join().unwrap();
        assert!(
            !entered_early,
            "port B interleaved while A was sending controller restoration"
        );
        process_engine(&mut fixture.engine, base + 10_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let a_bend = log
            .iter()
            .position(|&(channel, command, d1, d2)| {
                channel == 1 && command == 0xE0 && (u16::from(d1) | (u16::from(d2) << 7)) == 8192
            })
            .expect("A restore bend missing");
        let a_note = log
            .iter()
            .position(|&(channel, command, note, velocity)| {
                channel == 1 && command == 0x90 && note == 60 && velocity == 90
            })
            .expect("A note missing");
        let b_channel = log
            .iter()
            .find(|&&(_, command, note, _)| command == 0x90 && note == 64)
            .map(|&(channel, _, _, _)| channel)
            .expect("B note missing");
        assert_ne!(b_channel, 1, "A's held channel was not protected");
        assert!(
            log[a_bend..a_note]
                .iter()
                .all(|&(channel, _, _, _)| channel == 1),
            "another port interleaved into restoration: {log:?}"
        );
        let b_first = log
            .iter()
            .position(|&(channel, _, _, _)| channel == b_channel)
            .unwrap();
        assert!(
            b_first > a_note,
            "B controller restoration/note ran before A finished its transaction: {log:?}"
        );
    }
    #[test]
    fn emergency_release_keeps_independent_ports_identical_pitch_and_sustain() {
        #[derive(Debug, Default)]
        struct PanicRecorder {
            log: MidiLog,
            panics: Arc<std::sync::atomic::AtomicUsize>,
        }
        impl daw_engine::instruments::Instrument for PanicRecorder {
            fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
            fn note_on(&mut self, _note: u8, _velocity: u8) {}
            fn note_off(&mut self, _note: u8) {}
            fn pitch_bend(&mut self, _value: u16) {}
            fn control_change(&mut self, _controller: u8, _value: u8) {}
            fn program_change(&mut self, _program: u8) {}
            fn all_notes_off(&mut self) {
                self.panics.fetch_add(1, Ordering::SeqCst);
            }
            fn reset(&mut self) {}
            fn midi_message(&mut self, channel: u8, command: u8, data1: u8, data2: u8) {
                self.log
                    .lock()
                    .unwrap()
                    .push((channel, command, data1, data2));
            }
        }
        let log = Arc::new(Mutex::new(Vec::new()));
        let panics = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut studio = Studio::with_sample_rate(48_000);
        studio.backend = Backend::Alsa;
        studio.project = Project::new("Emergency ports", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        studio.view = View::Arrangement;
        let node = Studio::track_midi_node(1).unwrap();
        let mut builder = GraphBuilder::new(48_000);
        let mut spec = NodeSpec::midi(node);
        spec.source = Source::SoundFont {
            instrument: Box::new(PanicRecorder {
                log: Arc::clone(&log),
                panics: Arc::clone(&panics),
            }),
        };
        builder.add_node(spec).add_node(NodeSpec::master(9));
        builder.route(node, 9, 1.0);
        let config = DriverConfig {
            backend_preference: Backend::Alsa,
            promote_realtime: false,
            ..DriverConfig::default()
        };
        let driver = AudioDriver::start(builder.build().unwrap(), &config)
            .expect("private ALSA null playback driver");
        studio.driver = Some(driver);
        studio.sync_live_midi();
        let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        for channel in 1..16 {
            targets.lock().unwrap()[channel] = (node, 1);
        }
        let mut port_a = LiveMidiRouter::with_port(
            studio.midi_live.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_b = LiveMidiRouter::with_port(
            studio.midi_live.clone(),
            "Port B".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let mut time = live_clock_ns();
        let mut routed = port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        studio.apply_routed_midi(routed);
        routed = port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        studio.apply_routed_midi(routed);
        assert_eq!(
            studio.midi_held.len(),
            2,
            "two independent ports hold the same pitch"
        );
        routed = port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            advance_router_time(&mut time),
        );
        assert!(routed.delivered);
        studio.apply_routed_midi(routed);
        assert_eq!(
            studio.midi_held.len(),
            1,
            "releasing A must leave B's identical-pitch note mirrored"
        );
        assert!(studio.midi_held.contains_key(&(Arc::from("Port B"), 1, 60)));
        studio.midi_release_held_notes();
        let deadline = Instant::now() + Duration::from_secs(2);
        while panics.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            panics.load(Ordering::SeqCst) > 0,
            "emergency release must panic the node still holding B's note"
        );
        assert!(studio.midi_held.is_empty());
        for (port, value) in [(&mut port_a, 127), (&mut port_b, 127)] {
            let routed = port.route(
                MidiInputEvent::Sustain { channel: 1, value },
                advance_router_time(&mut time),
            );
            assert!(routed.delivered);
            studio.apply_routed_midi(routed);
        }
        assert_eq!(
            studio.midi_sustain_node.len(),
            2,
            "sustain ownership must stay port-specific"
        );
        assert!(
            studio
                .midi_sustain_node
                .contains_key(&(Arc::from("Port A"), 1))
        );
        assert!(
            studio
                .midi_sustain_node
                .contains_key(&(Arc::from("Port B"), 1))
        );
        studio.midi_release_held_notes();
        assert!(studio.midi_sustain_node.is_empty());
        studio.drop_all_drivers();
    }

    #[test]
    fn inverted_timestamps_preserve_engine_order_across_owner_reassignment() {
        for panic in [false, true] {
            let mut fixture = member_router_fixture();
            let base = live_clock_ns();
            let routed = fixture.port_a.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 90,
                },
                base,
            );
            assert!(routed.delivered);
            let a_time = base + 200_000;
            let b_time = base + 100_000;
            let a_routed = fixture.port_a.route(
                if panic {
                    MidiInputEvent::AllNotesOff { channel: 1 }
                } else {
                    MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60,
                    }
                },
                a_time,
            );
            assert!(a_routed.delivered, "A release/panic failed: {a_routed:?}");
            // B stamped earlier but only acquires the released channel after
            // A's later-stamped release/panic transaction completed.
            let b_routed = fixture.port_b.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100,
                },
                b_time,
            );
            assert!(b_routed.delivered, "B note failed: {b_routed:?}");
            assert!(
                b_routed.time_ns >= a_time,
                "ordered delivery timestamp must reach the notice: {:?} vs {a_time}",
                b_routed.time_ns
            );
            assert!(
                matches!(
                    fixture.port_b.shared.take_note_route(
                        &Arc::from("Port B"),
                        b_routed.time_ns,
                        1,
                        60
                    ),
                    Some(RoutedMemberOutcome::Channel(1))
                ),
                "B should reclaim channel 1 (panic={panic})"
            );
            process_engine(&mut fixture.engine, base + 10_000_000);
            let log = fixture.messages.lock().unwrap().clone();
            let a_done = log
                .iter()
                .position(|&(channel, command, data1, data2)| {
                    channel == 1
                        && if panic {
                            command == 0xB0 && data1 == 120 && data2 == 0
                        } else {
                            command == 0x80 && data1 == 60
                        }
                })
                .unwrap_or_else(|| panic!("A release/panic missing (panic={panic}): {log:?}"));
            let b_note = log
                .iter()
                .position(|&(channel, command, data1, data2)| {
                    channel == 1 && command == 0x90 && data1 == 60 && data2 == 100
                })
                .unwrap_or_else(|| panic!("B note missing (panic={panic}): {log:?}"));
            let restore_bend = log
                .iter()
                .enumerate()
                .skip(a_done + 1)
                .find(|&(_, &(channel, command, data1, data2))| {
                    channel == 1
                        && command == 0xE0
                        && (u16::from(data1) | (u16::from(data2) << 7)) == 8192
                })
                .map(|(index, _)| index)
                .unwrap_or_else(|| panic!("B restoration bend missing (panic={panic}): {log:?}"));
            assert!(
                a_done < restore_bend && restore_bend < b_note,
                "inverted timestamp reordered ownership transaction (panic={panic}): {log:?}"
            );
        }
    }

    #[test]
    fn overflow_and_disconnect_panic_unmirrored_delivered_destinations_and_drain_stale_notices() {
        #[derive(Debug, Default)]
        struct PanicRecorder {
            panics: Arc<std::sync::atomic::AtomicUsize>,
        }
        impl daw_engine::instruments::Instrument for PanicRecorder {
            fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
            fn note_on(&mut self, _note: u8, _velocity: u8) {}
            fn note_off(&mut self, _note: u8) {}
            fn pitch_bend(&mut self, _value: u16) {}
            fn control_change(&mut self, _controller: u8, _value: u8) {}
            fn program_change(&mut self, _program: u8) {}
            fn all_notes_off(&mut self) {
                self.panics.fetch_add(1, Ordering::SeqCst);
            }
            fn reset(&mut self) {}
            fn midi_message(&mut self, _: u8, _: u8, _: u8, _: u8) {}
        }
        for overflow in [true, false] {
            let panics = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let mut studio = Studio::with_sample_rate(48_000);
            studio.backend = Backend::Alsa;
            studio.project = Project::new("Unsaved destination", Tempo::default());
            studio.view = View::Arrangement;
            studio.playing = true;
            // No project MIDI track: the destination exists only in the live
            // router's authoritative ownership/ledger.
            let node = 77;
            let mut builder = GraphBuilder::new(48_000);
            let mut spec = NodeSpec::midi(node);
            spec.source = Source::SoundFont {
                instrument: Box::new(PanicRecorder {
                    panics: Arc::clone(&panics),
                }),
            };
            builder.add_node(spec).add_node(NodeSpec::master(9));
            builder.route(node, 9, 1.0);
            let config = DriverConfig {
                backend_preference: Backend::Alsa,
                promote_realtime: false,
                ..DriverConfig::default()
            };
            let driver = AudioDriver::start(builder.build().unwrap(), &config)
                .expect("private ALSA null playback driver");
            studio.driver = Some(driver);
            studio.sync_live_midi();
            let mut router = LiveMidiRouter::with_port(
                studio.midi_live.clone(),
                "Port A".into(),
                table(&[(0, node, 1)]),
                Arc::new(AtomicBool::new(true)),
            );
            let routed = router.route(
                MidiInputEvent::NoteOn {
                    channel: 0,
                    note: 60,
                    velocity: 90,
                },
                live_clock_ns(),
            );
            assert!(routed.delivered);
            assert!(
                studio.midi_held.is_empty(),
                "notice intentionally unmirrored"
            );
            let (stale_tx, stale_rx) = std::sync::mpsc::sync_channel::<RoutedMidi>(2048);
            for index in 0..1500 {
                stale_tx
                    .send(RoutedMidi {
                        port: Arc::from("Virtual"),
                        event: MidiInputEvent::NoteOn {
                            channel: 0,
                            note: (index % 120) as u8,
                            velocity: 100,
                        },
                        time_ns: index as u64,
                        node: Some(node),
                        delivered: true,
                        retrigger_release: None,
                        delivery_id: 0,
                    })
                    .unwrap();
            }
            studio.midi_receivers.push(("Virtual".into(), stale_rx));
            if overflow {
                studio.midi_overflow.store(true, Ordering::Release);
                studio.poll_midi_events();
                let receiver = &studio.midi_receivers[0].1;
                assert!(
                    receiver.try_recv().is_err(),
                    "overflow recovery must drain every old-generation notice"
                );
            } else {
                studio.midi_disconnect_port("Virtual", true);
            }
            assert!(studio.midi_held.is_empty());
            assert_eq!(studio.midi_sustain_node.len(), 0);
            let deadline = Instant::now() + Duration::from_secs(2);
            while panics.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(
                panics.load(Ordering::SeqCst) > 0,
                "unmirrored delivered note was not panicked (overflow={overflow})"
            );
            studio.drop_all_drivers();
        }
    }

    #[test]
    fn batched_live_resets_do_not_erase_newer_router_expression_on_reassignment() {
        for panic in [false, true] {
            let mut fixture = member_router_fixture();
            let mut time = live_clock_ns();
            fixture.studio.playhead_frame = 0;
            let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
            take.mpe_enabled = true;
            fixture.studio.midi_take = Some(take);
            let mut routed = fixture.port_a.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 90,
                },
                advance_router_time(&mut time),
            );
            assert!(routed.delivered);
            fixture.studio.apply_routed_midi(routed);
            routed = fixture.port_a.route(
                MidiInputEvent::PitchBend {
                    channel: 1,
                    value: 10_000,
                },
                advance_router_time(&mut time),
            );
            assert!(routed.delivered);
            fixture.studio.apply_routed_midi(routed);
            routed = fixture.port_a.route(
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
                advance_router_time(&mut time),
            );
            assert!(routed.delivered);
            fixture.studio.apply_routed_midi(routed);
            let reset_routed = fixture.port_a.route(
                if panic {
                    MidiInputEvent::AllNotesOff { channel: 1 }
                } else {
                    MidiInputEvent::ControlChange {
                        channel: 1,
                        controller: 121,
                        value: 0,
                    }
                },
                advance_router_time(&mut time),
            );
            assert!(reset_routed.delivered);
            let bend_routed = fixture.port_a.route(
                MidiInputEvent::PitchBend {
                    channel: 1,
                    value: 13_000,
                },
                advance_router_time(&mut time),
            );
            assert!(bend_routed.delivered);
            // Process both historical notices in one UI poll.
            fixture.studio.playhead_frame = 12_000;
            fixture.studio.apply_routed_midi(reset_routed);
            fixture.studio.apply_routed_midi(bend_routed);
            assert_eq!(
                fixture
                    .studio
                    .midi_live
                    .member_expression
                    .lock()
                    .unwrap()
                    .get(&(fixture._node, Arc::from("Port A"), 1))
                    .map(|state| state.pitch),
                Some(13_000),
                "delayed reset erased the newer router expression (panic={panic})"
            );
            assert_eq!(
                fixture
                    .studio
                    .midi_mpe_snapshots
                    .get(&(fixture._node, Arc::from("Port A"), 1))
                    .map(|state| state.0),
                Some(13_000)
            );
            fixture.studio.playhead_frame = 24_000;
            let b_routed = fixture.port_b.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 64,
                    velocity: 100,
                },
                advance_router_time(&mut time),
            );
            assert!(b_routed.delivered);
            fixture.studio.apply_routed_midi(b_routed);
            fixture.studio.playhead_frame = 36_000;
            let a_again = fixture.port_a.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 65,
                    velocity: 100,
                },
                advance_router_time(&mut time),
            );
            assert!(a_again.delivered);
            fixture.studio.apply_routed_midi(a_again);
            process_engine(&mut fixture.engine, time + 10_000_000);
            let log = fixture.messages.lock().unwrap().clone();
            let restore = log
                .iter()
                .position(|&(channel, command, data1, data2)| {
                    channel == 2
                        && command == 0xE0
                        && (u16::from(data1) | (u16::from(data2) << 7)) == 13_000
                })
                .unwrap_or_else(|| panic!("channel-2 restore lost 13000: {log:?}"));
            let note = log
                .iter()
                .position(|&(channel, command, data1, data2)| {
                    channel == 2 && command == 0x90 && data1 == 65 && data2 == 100
                })
                .unwrap_or_else(|| panic!("channel-2 note missing: {log:?}"));
            assert!(
                restore < note,
                "restore must precede reallocated note: {log:?}"
            );
            let off_a = fixture.port_a.route(
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 65,
                },
                advance_router_time(&mut time),
            );
            assert!(off_a.delivered);
            fixture.studio.apply_routed_midi(off_a);
            let off_b = fixture.port_b.route(
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 64,
                },
                advance_router_time(&mut time),
            );
            assert!(off_b.delivered);
            fixture.studio.apply_routed_midi(off_b);
            let (_, clip, _) = fixture.studio.midi_take.take().unwrap().finish(48_000);
            let recorded = clip
                .notes
                .iter()
                .find(|note| note.pitch == 65)
                .expect("recorded A re-entry");
            let expression = recorded.expression.as_ref().expect("A expression");
            assert_eq!(expression.channel, Some(2));
            assert_eq!(
                expression.pitch.first().map(|point| point.value),
                Some(13_000),
                "recorded A re-entry must start from the batched live gesture"
            );
        }
    }

    #[test]
    fn cc121_follows_saved_member_pedal_destination_after_reroute() {
        for available in [true, false] {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = Project::new("Reroute", Tempo::default());
            studio
                .project
                .tracks
                .push(Track::new(1, "A", TrackKind::Midi));
            studio
                .project
                .tracks
                .push(Track::new(2, "B", TrackKind::Midi));
            studio.selected_track = Some(1);
            studio.midi_mpe_recording = true;
            studio.next_id = 10;
            studio.view = View::Arrangement;
            let node1 = Studio::track_midi_node(1).unwrap();
            let node2 = Studio::track_midi_node(2).unwrap();
            let log1: MidiLog = Arc::new(Mutex::new(Vec::new()));
            let log2: MidiLog = Arc::new(Mutex::new(Vec::new()));
            let mut builder = GraphBuilder::new(48_000);
            let mut spec1 = NodeSpec::midi(node1);
            spec1.source = Source::SoundFont {
                instrument: Box::new(MidiRecorder {
                    messages: Arc::clone(&log1),
                }),
            };
            let mut spec2 = NodeSpec::midi(node2);
            spec2.source = Source::SoundFont {
                instrument: Box::new(MidiRecorder {
                    messages: Arc::clone(&log2),
                }),
            };
            builder
                .add_node(spec1)
                .add_node(spec2)
                .add_node(NodeSpec::master(9));
            builder.route(node1, 9, 1.0).route(node2, 9, 1.0);
            let (controller, mut engine) = daw_engine::create_engine(builder.build().unwrap());
            studio.sync_live_midi();
            let shared = studio.midi_live.clone();
            *shared.sender.lock().unwrap() = Some(controller.live_midi_sender());
            let table_a = table(&[(1, node1, 1)]);
            let table_b = table(&[(1, node1, 1)]);
            let mut port_a = LiveMidiRouter::with_port(
                shared.clone(),
                "Port A".into(),
                Arc::clone(&table_a),
                Arc::new(AtomicBool::new(true)),
            );
            let mut port_b = LiveMidiRouter::with_port(
                shared.clone(),
                "Port B".into(),
                table_b,
                Arc::new(AtomicBool::new(true)),
            );
            let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
            take.mpe_enabled = true;
            studio.midi_take = Some(take);
            let mut time = live_clock_ns();
            studio.playhead_frame = 0;
            let mut routed = port_a.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 90,
                },
                advance_router_time(&mut time),
            );
            assert!(routed.delivered);
            studio.apply_routed_midi(routed);
            routed = port_a.route(
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 127,
                },
                advance_router_time(&mut time),
            );
            assert!(routed.delivered);
            studio.apply_routed_midi(routed);
            assert!(
                studio
                    .midi_sustain_node
                    .contains_key(&(Arc::from("Port A"), 1))
            );
            routed = port_a.route(
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
                advance_router_time(&mut time),
            );
            assert!(routed.delivered);
            studio.apply_routed_midi(routed);
            table_a.lock().unwrap()[1] = if available {
                (node2, 2)
            } else {
                (NO_MIDI_NODE, 0)
            };
            studio.playhead_frame = 12_000;
            routed = port_a.route(
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 121,
                    value: 0,
                },
                advance_router_time(&mut time),
            );
            assert!(routed.delivered, "CC121 must reset the saved pedal node");
            studio.apply_routed_midi(routed);
            assert!(
                !studio
                    .midi_sustain_node
                    .contains_key(&(Arc::from("Port A"), 1)),
                "UI pedal mirror must clear after CC121 (available={available})"
            );
            let (_, clip, _) = studio.midi_take.take().unwrap().finish(24_000);
            let sustain = clip
                .controllers
                .iter()
                .find(|lane| {
                    lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1)
                })
                .expect("recorded member sustain lane");
            assert_eq!(
                ControllerTarget::Cc(64).to_raw(sustain.points.last().unwrap().value),
                0,
                "CC121 take reset must reach the saved member sustain lane"
            );
            let b_time = advance_router_time(&mut time);
            let b_routed = port_b.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 64,
                    velocity: 100,
                },
                b_time,
            );
            assert!(b_routed.delivered);
            assert!(
                matches!(
                    shared.take_note_route(&Arc::from("Port B"), b_time, 1, 64),
                    Some(RoutedMemberOutcome::Channel(1))
                ),
                "saved node channel 1 must be reclaimed (available={available})"
            );
            process_engine(&mut engine, time + 10_000_000);
            let log1 = log1.lock().unwrap().clone();
            let log2 = log2.lock().unwrap().clone();
            assert!(
                log1.contains(&(1, 0xB0, 64, 0)) && log1.contains(&(1, 0xB0, 121, 0)),
                "saved pedal destination did not receive CC121 rests: {log1:?}"
            );
            assert!(log1.contains(&(1, 0x90, 64, 100)));
            if available {
                assert!(
                    log2.contains(&(1, 0xB0, 121, 0)),
                    "current rerouted destination did not receive CC121: {log2:?}"
                );
            } else {
                assert!(
                    log2.is_empty(),
                    "unavailable target should not receive resets: {log2:?}"
                );
            }
        }
    }

    #[test]
    fn saturated_engine_queue_records_failed_channel_panic_destinations_for_recovery() {
        use daw_engine::LIVE_MIDI_CAPACITY;
        for complete in [false, true] {
            let shared = LiveMidiShared::default();
            shared.mpe_recording.store(true, Ordering::Release);
            let sender = engine_sender();
            *shared.sender.lock().unwrap() = Some(sender.clone());
            let targets = table(&[(1, 2, 1)]);
            let mut router = LiveMidiRouter::with_port(
                shared.clone(),
                "Port A".into(),
                Arc::clone(&targets),
                Arc::new(AtomicBool::new(true)),
            );
            let base = live_clock_ns();
            let first = router.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 90,
                },
                base,
            );
            assert!(first.delivered);
            targets.lock().unwrap()[1] = (3, 2);
            let second = router.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 64,
                    velocity: 92,
                },
                base + 1,
            );
            assert!(second.delivered);
            // Two fresh member bindings send 3 restore messages and a note each.
            let used = 8usize;
            let free = if complete { 0 } else { 3 };
            let capacity = LIVE_MIDI_CAPACITY;
            assert!(capacity > used + free);
            for _ in 0..capacity - used - free {
                assert!(sender.send(TimedLiveMidi {
                    time_ns: 0,
                    node: 99,
                    channel: 0,
                    message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(0),
                    generation: 0,
                    delivery_id: 0,
                }));
            }
            let routed = router.route(MidiInputEvent::AllNotesOff { channel: 1 }, base + 2);
            assert!(!routed.delivered, "complete={complete}");
            // Three free slots would take node 2's messages, but a panic shares
            // one delivery ID: none of it may be published without the rest.
            assert_eq!(routed.node, Some(2), "complete={complete}");
            let mut free_after = 0;
            while sender.send(TimedLiveMidi {
                time_ns: 0,
                node: 99,
                channel: 0,
                message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(0),
                generation: 0,
                delivery_id: 0,
            }) {
                free_after += 1;
                assert!(free_after <= capacity);
            }
            assert_eq!(free_after, free, "complete={complete}");
            let controls =
                shared.take_control_routes(&Arc::from("Port A"), routed.time_ns, 1, 2, 0);
            assert_eq!(controls, vec![(2, 1), (3, 1)], "complete={complete}");
            let mut studio = Studio::with_sample_rate(48_000);
            studio.midi_live = shared.clone();
            studio.midi_pending_panics.clear();
            studio.midi_collect_failed_destinations();
            let mut failed: Vec<u32> = studio.midi_pending_panics.iter().copied().collect();
            failed.sort_unstable();
            assert_eq!(
                failed,
                vec![2, 3],
                "failed channel panic destinations must enter the retry set (complete={complete})"
            );
        }
    }

    #[test]
    fn pending_failed_destination_panic_is_delivered_on_retry() {
        #[derive(Debug, Default)]
        struct PanicRecorder {
            panics: Arc<std::sync::atomic::AtomicUsize>,
        }
        impl daw_engine::instruments::Instrument for PanicRecorder {
            fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
            fn note_on(&mut self, _note: u8, _velocity: u8) {}
            fn note_off(&mut self, _note: u8) {}
            fn pitch_bend(&mut self, _value: u16) {}
            fn control_change(&mut self, _controller: u8, _value: u8) {}
            fn program_change(&mut self, _program: u8) {}
            fn all_notes_off(&mut self) {
                self.panics.fetch_add(1, Ordering::SeqCst);
            }
            fn reset(&mut self) {}
            fn midi_message(&mut self, _: u8, _: u8, _: u8, _: u8) {}
        }
        let panics = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let active_panics = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut studio = Studio::with_sample_rate(48_000);
        studio.backend = Backend::Alsa;
        studio.project = Project::new("Failed panic retry", Tempo::default());
        studio.view = View::Arrangement;
        studio.playing = true;
        let node = 77;
        let mut builder = GraphBuilder::new(48_000);
        let mut spec = NodeSpec::midi(node);
        spec.source = Source::SoundFont {
            instrument: Box::new(PanicRecorder {
                panics: Arc::clone(&panics),
            }),
        };
        let mut active_spec = NodeSpec::midi(node + 1);
        active_spec.source = Source::SoundFont {
            instrument: Box::new(PanicRecorder {
                panics: Arc::clone(&active_panics),
            }),
        };
        builder
            .add_node(spec)
            .add_node(active_spec)
            .add_node(NodeSpec::master(9));
        builder.route(node, 9, 1.0).route(node + 1, 9, 1.0);
        let config = DriverConfig {
            backend_preference: Backend::Alsa,
            promote_realtime: false,
            ..DriverConfig::default()
        };
        let driver = AudioDriver::start(builder.build().unwrap(), &config)
            .expect("private ALSA null playback driver");
        studio.driver = Some(driver);
        studio.midi_pending_panics.insert(node);
        // The global recovery fence invalidates already-accepted live work
        // for this other active destination too, so it must also be silenced.
        studio
            .midi_live
            .active_destinations
            .lock()
            .unwrap()
            .insert(node + 1);
        studio.midi_retry_panics();
        assert!(
            studio.midi_pending_panics.contains(&node),
            "recovery obligation stays retained until the callback acknowledges it"
        );
        assert!(studio.midi_panics_sent.contains_key(&node));
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            studio.midi_retry_panics();
            if panics.load(Ordering::SeqCst) > 0
                && active_panics.load(Ordering::SeqCst) > 0
                && studio.midi_pending_panics.is_empty()
                && studio.midi_panics_sent.is_empty()
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(panics.load(Ordering::SeqCst) > 0);
        assert!(
            active_panics.load(Ordering::SeqCst) > 0,
            "global recovery fence must silence other active destinations"
        );
        assert!(studio.midi_pending_panics.is_empty());
        assert!(studio.midi_panics_sent.is_empty());
        studio.drop_all_drivers();
    }

    #[test]
    fn ordered_cross_port_notices_keep_member_controller_gestures() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Ordered notices", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.sync_live_midi();
        let node = Studio::track_midi_node(1).unwrap();
        let sender = engine_sender();
        *studio.midi_live.sender.lock().unwrap() = Some(sender.clone());
        let targets = table(&[(1, node, 1)]);
        let mut port_a = LiveMidiRouter::with_port(
            studio.midi_live.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_b = LiveMidiRouter::with_port(
            studio.midi_live.clone(),
            "Port B".into(),
            targets,
            Arc::new(AtomicBool::new(true)),
        );
        let mut take = MidiTake::new(1, 0, 48_000, studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        studio.midi_take = Some(take);
        let base = live_clock_ns();
        assert!(port_a.route_ordered(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            base,
        ));
        assert!(port_a.route_ordered(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            base + 100_000_000,
        ));
        assert!(port_b.route_ordered(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            base + 200_000_000,
        ));
        let history = studio
            .midi_live
            .capture
            .lock()
            .unwrap()
            .history
            .for_node(node, base + 300_000_000);
        assert_eq!(
            history.len(),
            9,
            "three original events plus three ownership restores per new owner"
        );
        assert!(
            history
                .windows(2)
                .all(|pair| pair[0].sequence < pair[1].sequence)
        );
        studio.poll_midi_events();
        let (_, clip, _) = studio.midi_take.take().unwrap().finish(24_000);
        let lane = clip
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
            .expect("recorded sustain lane");
        assert_eq!(
            ControllerTarget::Cc(64).to_raw(lane.points.last().unwrap().value),
            127,
            "the last transaction is B's pedal-down, not A's earlier pedal-up"
        );
        // Retrospective capture replays the same authoritative sequence at
        // distinct recorded frames.
        studio.capture_recent_midi(base + 300_000_000);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let ClipKind::Midi(retrospective) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected captured MIDI clip")
        };
        let lane = retrospective
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
            .expect("retrospective sustain lane");
        let values: Vec<u16> = lane
            .points
            .iter()
            .map(|point| ControllerTarget::Cc(64).to_raw(point.value))
            .collect();
        assert_eq!(values, vec![127, 0, 127]);
        let ticks: Vec<i64> = lane.points.iter().map(|point| point.time.ticks()).collect();
        assert_eq!(ticks, vec![0, 192, 384]);
    }

    #[test]
    fn unowned_member_panic_does_not_reset_another_ports_recorded_pedal_lane() {
        let mut fixture = member_router_fixture();
        let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        fixture.studio.playhead_frame = 0;
        let mut time = live_clock_ns();
        let sustain = fixture.port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            advance_router_time(&mut time),
        );
        assert!(sustain.delivered);
        fixture.studio.apply_routed_midi(sustain);
        let unowned_panic = fixture.port_b.route(
            MidiInputEvent::AllNotesOff { channel: 1 },
            advance_router_time(&mut time),
        );
        assert!(unowned_panic.delivered);
        assert_eq!(unowned_panic.node, None);
        fixture.studio.apply_routed_midi(unowned_panic);
        let (_, clip, _) = fixture.studio.midi_take.take().unwrap().finish(24_000);
        let lane = clip
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
            .expect("A recorded member pedal lane");
        assert!(
            lane.points
                .iter()
                .all(|point| ControllerTarget::Cc(64).to_raw(point.value) == 127),
            "unowned B panic inserted a pedal-up into A's lane: {:?}",
            lane.points
        );
    }

    #[test]
    fn external_member_cc121_and_pedal_release_follow_routes_after_selection_changes() {
        for use_cc121 in [true, false] {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.view = View::Arrangement;
            studio.project = Project::new("Hardware redirect", Tempo::default());
            let mut a = Track::new(1, "A", TrackKind::Midi);
            a.midi_out = Some(daw_core::midi_map::MidiOutRoute {
                port: "Out A".into(),
                channel: 2,
                return_input: None,
                return_offset_ms: 0.0,
            });
            let mut b = Track::new(2, "B", TrackKind::Midi);
            b.midi_out = Some(daw_core::midi_map::MidiOutRoute {
                port: "Out B".into(),
                channel: 5,
                return_input: None,
                return_offset_ms: 0.0,
            });
            studio.project.tracks.push(a);
            studio.project.tracks.push(b);
            studio.selected_track = Some(1);
            studio.midi_mpe_recording = true;
            studio.next_id = 10;
            studio.sync_live_midi();
            let node_a = Studio::track_midi_node(1).unwrap();
            let node_b = Studio::track_midi_node(2).unwrap();
            let sender = engine_sender();
            *studio.midi_live.sender.lock().unwrap() = Some(sender.clone());
            let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
            for channel in 1..16 {
                targets.lock().unwrap()[channel] = (node_a, 1);
            }
            let mut router = LiveMidiRouter::with_port(
                studio.midi_live.clone(),
                "Port A".into(),
                Arc::clone(&targets),
                Arc::new(AtomicBool::new(true)),
            );
            test_hardware_begin();
            let base = live_clock_ns();
            for (event, at) in [
                (
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 100,
                    },
                    base,
                ),
                (
                    MidiInputEvent::Sustain {
                        channel: 1,
                        value: 127,
                    },
                    base + 100_000_000,
                ),
                (
                    MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60,
                    },
                    base + 200_000_000,
                ),
            ] {
                let routed = router.route(event, at);
                assert!(routed.delivered, "{event:?}");
                studio.apply_routed_midi(routed);
            }
            // The saved pedal output must remain the original port/channel,
            // not a later edit to the track's route.
            studio.project.tracks[0].midi_out = Some(daw_core::midi_map::MidiOutRoute {
                port: "Out A New".into(),
                channel: 9,
                return_input: None,
                return_offset_ms: 0.0,
            });
            studio.selected_track = Some(2);
            studio.sync_live_midi();
            *studio.midi_live.sender.lock().unwrap() = Some(sender.clone());
            for channel in 1..16 {
                targets.lock().unwrap()[channel] = (node_b, 2);
            }
            let _ = test_hardware_take();
            test_hardware_begin();
            let release = if use_cc121 {
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 121,
                    value: 0,
                }
            } else {
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 0,
                }
            };
            let release_at = base + 400_000_000;
            let routed = router.route(release, release_at);
            assert!(routed.delivered, "{release:?}");
            studio.apply_routed_midi(routed);
            let sink = test_hardware_take();
            if use_cc121 {
                for event in [
                    MidiInputEvent::PitchBend {
                        channel: 2,
                        value: 8192,
                    },
                    MidiInputEvent::ControlChange {
                        channel: 2,
                        controller: 1,
                        value: 0,
                    },
                    MidiInputEvent::ChannelPressure {
                        channel: 2,
                        value: 0,
                    },
                    MidiInputEvent::Sustain {
                        channel: 2,
                        value: 0,
                    },
                    MidiInputEvent::ControlChange {
                        channel: 2,
                        controller: 11,
                        value: 127,
                    },
                    MidiInputEvent::ControlChange {
                        channel: 2,
                        controller: 74,
                        value: 64,
                    },
                    MidiInputEvent::ControlChange {
                        channel: 2,
                        controller: 121,
                        value: 0,
                    },
                ] {
                    assert!(
                        sink.iter().any(|(port, channel, sent)| {
                            port == "Out A" && *channel == 2 && *sent == event
                        }),
                        "missing original hardware reset {event:?}: {sink:?}"
                    );
                }
                assert!(
                    sink.iter().any(|(port, channel, event)| {
                        port == "Out B"
                            && *channel == 5
                            && *event
                                == MidiInputEvent::ControlChange {
                                    channel: 5,
                                    controller: 121,
                                    value: 0,
                                }
                    }),
                    "current destination must also be reset: {sink:?}"
                );
            } else {
                assert_eq!(
                    sink,
                    vec![(
                        "Out A".to_owned(),
                        2,
                        MidiInputEvent::Sustain {
                            channel: 1,
                            value: 0,
                        }
                    )],
                    "saved pedal release must go only to its original output route"
                );
            }
            assert!(
                sink.iter()
                    .all(|(port, channel, _)| { port != "Out A New" && *channel != 9 }),
                "rerouted track output must not receive saved release: {sink:?}"
            );
            assert!(
                !studio
                    .midi_sustain_node
                    .contains_key(&(Arc::from("Port A"), 1))
            );
            // Return to A and capture the performance that began before the
            // selection change.
            studio.selected_track = Some(1);
            studio.sync_live_midi();
            *studio.midi_live.sender.lock().unwrap() = Some(sender.clone());
            for channel in 1..16 {
                targets.lock().unwrap()[channel] = (node_a, 1);
            }
            studio.capture_recent_midi(base + 500_000_000);
            assert!(studio.error.is_none(), "{:?}", studio.error);
            let ClipKind::Midi(captured) = &studio.project.tracks[0].clips[0].kind else {
                panic!("expected captured A clip")
            };
            assert!(captured.notes.iter().any(|note| note.pitch == 60));
            let sustain = captured
                .controllers
                .iter()
                .find(|lane| {
                    lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1)
                })
                .expect("captured sustain lane");
            assert_eq!(
                ControllerTarget::Cc(64).to_raw(sustain.points.last().unwrap().value),
                0,
                "retrospective capture lost the release after selection changed (cc121={use_cc121})"
            );
        }
    }

    #[test]
    fn ordinary_member_controllers_neutralize_new_owner_and_restore_returning_owner() {
        let mut fixture = member_router_fixture();
        let mut time = live_clock_ns();
        let first = fixture.port_a.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 11,
                value: 0,
            },
            advance_router_time(&mut time),
        );
        assert!(first.delivered);
        let b_note = fixture.port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            advance_router_time(&mut time),
        );
        assert!(b_note.delivered);
        let b_off = fixture.port_b.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            advance_router_time(&mut time),
        );
        assert!(b_off.delivered);
        let a_note = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 90,
            },
            advance_router_time(&mut time),
        );
        assert!(a_note.delivered);
        let a_off = fixture.port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
            advance_router_time(&mut time),
        );
        assert!(a_off.delivered);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let first_cc11_zero = log
            .iter()
            .position(|event| *event == (1, 0xB0, 11, 0))
            .expect("A controller-only CC11=0");
        let b_restore = log
            .iter()
            .enumerate()
            .skip(first_cc11_zero + 1)
            .find(|(_, event)| **event == (1, 0xB0, 11, 127))
            .map(|(index, _)| index)
            .expect("B fresh-owner CC11 neutralization");
        let b_note_at = log
            .iter()
            .enumerate()
            .skip(b_restore + 1)
            .find(|(_, event)| **event == (1, 0x90, 60, 100))
            .map(|(index, _)| index)
            .expect("B note");
        assert!(
            first_cc11_zero < b_restore && b_restore < b_note_at,
            "{log:?}"
        );
        let a_restore = log
            .iter()
            .enumerate()
            .skip(b_note_at + 1)
            .find(|(_, event)| **event == (1, 0xB0, 11, 0))
            .map(|(index, _)| index)
            .expect("returning A CC11 restoration");
        let a_note_at = log
            .iter()
            .enumerate()
            .skip(a_restore + 1)
            .find(|(_, event)| **event == (1, 0x90, 64, 90))
            .map(|(index, _)| index)
            .expect("A return note");
        assert!(b_note_at < a_restore && a_restore < a_note_at, "{log:?}");
    }

    #[test]
    fn member_panic_resets_ordinary_controllers_and_forgets_owner_state() {
        let mut fixture = member_router_fixture();
        let mut time = live_clock_ns();
        let first = fixture.port_a.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 11,
                value: 0,
            },
            advance_router_time(&mut time),
        );
        assert!(first.delivered);
        let panic = fixture.port_a.route(
            MidiInputEvent::AllNotesOff { channel: 1 },
            advance_router_time(&mut time),
        );
        assert!(panic.delivered);
        let b_note = fixture.port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            advance_router_time(&mut time),
        );
        assert!(b_note.delivered);
        let b_off = fixture.port_b.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            advance_router_time(&mut time),
        );
        assert!(b_off.delivered);
        let a_note = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 90,
            },
            advance_router_time(&mut time),
        );
        assert!(a_note.delivered);
        let a_off = fixture.port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
            advance_router_time(&mut time),
        );
        assert!(a_off.delivered);
        process_engine(&mut fixture.engine, time + 1_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let zero = log
            .iter()
            .position(|event| *event == (1, 0xB0, 11, 0))
            .expect("initial CC11=0");
        let panic_at = log
            .iter()
            .enumerate()
            .skip(zero + 1)
            .find(|(_, event)| **event == (1, 0xB0, 120, 0))
            .map(|(index, _)| index)
            .expect("channel panic");
        let reset_at = log
            .iter()
            .enumerate()
            .skip(panic_at + 1)
            .find(|(_, event)| **event == (1, 0xB0, 11, 127))
            .map(|(index, _)| index)
            .expect("panic ordinary controller reset");
        let b_note_at = log
            .iter()
            .enumerate()
            .skip(reset_at + 1)
            .find(|(_, event)| **event == (1, 0x90, 60, 100))
            .map(|(index, _)| index)
            .expect("B note");
        let a_note_at = log
            .iter()
            .enumerate()
            .skip(b_note_at + 1)
            .find(|(_, event)| **event == (1, 0x90, 64, 90))
            .map(|(index, _)| index)
            .expect("A return note");
        assert!(
            zero < panic_at && panic_at < reset_at && reset_at < b_note_at,
            "{log:?}"
        );
        assert!(
            !log[reset_at + 1..a_note_at].contains(&(1, 0xB0, 11, 0)),
            "panic must clear stale owner CC11 state: {log:?}"
        );
    }

    #[test]
    fn sustained_post_release_member_expression_reaches_recording_capture_and_export() {
        let mut fixture = member_router_fixture();
        let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        let base = live_clock_ns();
        let frame_ns = |frame: u64| base + (u128::from(frame) * 1_000_000_000 / 48_000) as u64;
        let events = [
            (
                0u64,
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100,
                },
            ),
            (
                6_000,
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 127,
                },
            ),
            (
                12_000,
                MidiInputEvent::PitchBend {
                    channel: 1,
                    value: 12_288,
                },
            ),
            (
                24_000,
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
            ),
            (
                36_000,
                MidiInputEvent::PitchBend {
                    channel: 1,
                    value: 10_000,
                },
            ),
            (
                42_000,
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 74,
                    value: 100,
                },
            ),
            (
                45_000,
                MidiInputEvent::ChannelPressure {
                    channel: 1,
                    value: 80,
                },
            ),
            (
                60_000,
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 0,
                },
            ),
        ];
        for (frame, event) in events {
            let routed = fixture.port_a.route(event, frame_ns(frame));
            assert!(routed.delivered, "{event:?}");
            fixture.studio.playhead_frame = frame;
            fixture.studio.apply_routed_midi(routed);
        }
        fixture.studio.playhead_frame = 60_000;
        // This fixture has no running audio thread. Decide delivery before
        // Stop, as the real callback does. Stalls are covered separately.
        process_engine(&mut fixture.engine, base + 5_000_000_000);
        fixture.studio.finish_midi_take();
        assert!(fixture.studio.error.is_none(), "{:?}", fixture.studio.error);
        let recorded = match &fixture.studio.project.tracks[0].clips[0].kind {
            ClipKind::Midi(midi) => midi.clone(),
            _ => panic!("recorded MIDI clip"),
        };
        let recorded_note = recorded.notes.iter().find(|note| note.pitch == 60).unwrap();
        assert_eq!(
            recorded_note.duration.ticks(),
            960,
            "post-release expression must not extend the key gate"
        );
        let note_pitch = recorded_note
            .expression
            .as_ref()
            .expect("recorded member expression")
            .events(recorded_note.duration.ticks())
            .into_iter()
            .filter_map(|(_, kind)| match kind {
                daw_core::model::NoteExpressionKind::Pitch(value) => Some(value),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(note_pitch.contains(&12_288));
        assert!(!note_pitch.contains(&10_000));

        let mut capture = Studio::with_sample_rate(48_000);
        capture.project = Project::new("Sustained capture", Tempo::from_bpm(120.0).unwrap());
        capture
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        capture.selected_track = Some(1);
        capture.midi_mpe_recording = true;
        capture.next_id = 10;
        capture.midi_live = fixture.studio.midi_live.clone();
        capture.capture_recent_midi(base + (72_000u64 * 1_000_000_000 / 48_000));
        assert!(capture.error.is_none(), "{:?}", capture.error);
        let captured = match &capture.project.tracks[0].clips[0].kind {
            ClipKind::Midi(midi) => midi.clone(),
            _ => panic!("captured MIDI clip"),
        };
        let captured_note = captured.notes.iter().find(|note| note.pitch == 60).unwrap();
        assert_eq!(captured_note.duration.ticks(), 960);
        let pitch_values = |clip: &MidiClip| {
            clip.notes
                .iter()
                .filter_map(|note| note.expression.as_ref())
                .flat_map(|expression| expression.events(960))
                .filter_map(|(_, kind)| match kind {
                    daw_core::model::NoteExpressionKind::Pitch(value) => Some(value),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(pitch_values(&captured), pitch_values(&recorded));

        let value_at = |clip: &MidiClip, target: ControllerTarget, tick: i64| -> Option<u16> {
            let events = daw_core::clip_controller_events(&clip.controllers, 2400, false);
            events
                .into_iter()
                .rfind(|event| event.target == target && event.tick <= tick)
                .map(|event| event.raw)
        };
        for (tick, target, expected) in [
            (1440, ControllerTarget::PitchBend, 10_000u16),
            (1680, ControllerTarget::Cc(74), 100),
            (1800, ControllerTarget::ChannelPressure, 80),
            (2399, ControllerTarget::Cc(64), 127),
        ] {
            assert_eq!(
                value_at(&recorded, target, tick),
                Some(expected),
                "recorded trajectory at {tick} for {target:?}"
            );
            assert_eq!(
                value_at(&captured, target, tick),
                Some(expected),
                "captured trajectory at {tick} for {target:?}"
            );
        }
        for clip in [&recorded, &captured] {
            let sustain = clip
                .controllers
                .iter()
                .find(|lane| {
                    lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1)
                })
                .expect("recorded sustain lane");
            assert_eq!(
                sustain
                    .points
                    .last()
                    .map(|point| ControllerTarget::Cc(64).to_raw(point.value)),
                Some(0),
                "sustain release point at the clip tail"
            );
        }

        let log = fixture.messages.lock().unwrap().clone();
        let note_off = log
            .iter()
            .position(|event| *event == (1, 0x80, 60, 0))
            .expect("monitored NoteOff");
        for wanted in [
            (1u8, 0xE0u8, 16u8, 78u8),
            (1, 0xB0, 74, 100),
            (1, 0xD0, 80, 0),
            (1, 0xB0, 64, 0),
        ] {
            assert!(
                log.iter()
                    .enumerate()
                    .skip(note_off + 1)
                    .any(|(_, event)| *event == wanted),
                "monitor missed {wanted:?} after NoteOff: {log:?}"
            );
        }

        fixture.studio.selected_track = Some(1);
        let (bytes, _) = fixture.studio.midi_export_bytes(true).unwrap();
        let imported = daw_core::import_midi(&bytes).unwrap();
        let track = imported
            .tracks
            .iter()
            .find(|track| track.channel == 1)
            .expect("exported member channel 1");
        let exported = &track.clip;
        let exported_note = exported.notes.iter().find(|note| note.pitch == 60).unwrap();
        assert_eq!(exported_note.duration.ticks(), 960);
        for (tick, target, expected) in [
            (1440, ControllerTarget::PitchBend, 10_000u16),
            (1680, ControllerTarget::Cc(74), 100),
            (1800, ControllerTarget::ChannelPressure, 80),
        ] {
            assert_eq!(
                value_at(exported, target, tick),
                Some(expected),
                "exported trajectory at {tick} for {target:?}"
            );
        }
    }

    #[test]
    fn router_master_panic_silences_sustained_syn1_through_split_channel_panic() {
        let native = daw_engine::NativeKind::Poly;
        let mut values = native.presets()[0].values.to_vec();
        values[3] = 0.0; // Poly mode.
        values[15] = 0.0; // Fast amp attack.
        values[17] = 1.0; // Full amp sustain.
        values[18] = 0.08; // Short release after panic.
        values[13] = 1.0;
        values[14] = 0.08;
        let store = daw_engine::NativeParamStore::new(&values);
        let instrument = daw_engine::build_native_instrument(native, 48_000, store);
        let node = 10;
        let mut builder = GraphBuilder::new(48_000);
        let mut spec = NodeSpec::midi(node);
        spec.source = Source::SoundFont { instrument };
        builder.add_node(spec).add_node(NodeSpec::master(9));
        builder.route(node, 9, 1.0);
        let (mut controller, mut engine) = daw_engine::create_engine(builder.build().unwrap());
        controller
            .immediate(EngineCommand::SetMonitoring(true))
            .unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("SYN-1 router panic", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "SYN-1", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.sync_live_midi();
        *studio.midi_live.sender.lock().unwrap() = Some(controller.live_midi_sender());
        let mut router = LiveMidiRouter::with_port(
            studio.midi_live.clone(),
            "Port A".into(),
            table(&[(0, node, 1)]),
            Arc::new(AtomicBool::new(true)),
        );
        let mut now = live_clock_ns();
        let mut render = |engine: &mut daw_engine::RenderEngine, blocks: usize| -> f32 {
            let mut peak = 0.0_f32;
            let mut block = [0.0_f32; 512];
            for _ in 0..blocks {
                now = now.saturating_add(2_000_000);
                engine.process_interleaved_at(&mut block, 2, now);
                peak = peak.max(
                    block
                        .iter()
                        .fold(0.0_f32, |acc, value| acc.max(value.abs())),
                );
            }
            peak
        };
        let on = router.route(
            MidiInputEvent::NoteOn {
                channel: 0,
                note: 48,
                velocity: 100,
            },
            live_clock_ns(),
        );
        assert!(on.delivered);
        assert!(render(&mut engine, 6) > 0.0001, "SYN-1 note must sound");
        let sustain = router.route(
            MidiInputEvent::Sustain {
                channel: 0,
                value: 127,
            },
            live_clock_ns(),
        );
        assert!(sustain.delivered);
        assert!(render(&mut engine, 2) >= 0.0);
        let off = router.route(
            MidiInputEvent::NoteOff {
                channel: 0,
                note: 48,
            },
            live_clock_ns(),
        );
        assert!(off.delivered);
        let mut sustained = 0.0_f32;
        for _ in 0..20 {
            sustained = sustained.max(render(&mut engine, 1));
        }
        assert!(
            sustained > 0.0001,
            "pedal-held SYN-1 voice must still sound after NoteOff"
        );
        let panic = router.route(MidiInputEvent::AllNotesOff { channel: 0 }, live_clock_ns());
        assert!(panic.delivered);
        let mut silenced = false;
        for _ in 0..400 {
            if render(&mut engine, 1) < 0.000001 {
                silenced = true;
                break;
            }
        }
        assert!(
            silenced,
            "router master panic must release SYN-1's sustained master voice"
        );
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
        studio.midi_ports.insert(
            port.clone(),
            MidiPortSetting {
                sync: true,
                ..Default::default()
            },
        );
        let (other, receive) = std::sync::mpsc::sync_channel(4);
        studio.clock_receivers.insert("inactive".into(), receive);
        other.send((ClockMessage::SongPosition(99), 0)).unwrap();
        for pulse in 0..=48 {
            send.send((ClockMessage::Pulse, pulse * 20_833_333))
                .unwrap();
        }
        send.send((ClockMessage::SongPosition(8), 1_000_000_000))
            .unwrap();
        studio.poll_incoming_clock();
        assert!((studio.clock_input_bpm.unwrap() - 120.).abs() < 0.1);
        assert_eq!(studio.playhead_frame, studio.tick_to_frame(2 * PPQ));
        assert!(!studio.playing);
        studio.reset_incoming_clock();
        assert_eq!(studio.clock_input_bpm, None);
    }

    #[test]
    fn manual_all_notes_off_keeps_queued_clock_transport_messages() {
        let mut studio = Studio::with_sample_rate(48_000);
        let port = String::from("clock");
        let (send, receive) = std::sync::mpsc::sync_channel(8);
        studio.clock_receivers.insert(port.clone(), receive);
        studio.midi_ports.insert(
            port.clone(),
            MidiPortSetting {
                sync: true,
                ..Default::default()
            },
        );
        send.send((ClockMessage::SongPosition(8), 1_000_000_000))
            .unwrap();
        studio.midi_release_held_notes();
        studio.poll_incoming_clock();
        assert_eq!(
            studio.playhead_frame,
            studio.tick_to_frame(2 * PPQ),
            "manual All Notes Off must preserve queued external clock transport"
        );
    }

    #[test]
    fn clock_stop_supersedes_routes_extracted_in_the_same_poll() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.project.tracks[0].midi_out = Some(MidiOutRoute {
            port: "Out A".into(),
            channel: 2,
            return_input: None,
            return_offset_ms: 0.0,
        });
        let port = String::from("clock");
        let (send, receive) = std::sync::mpsc::sync_channel(8);
        studio.clock_receivers.insert(port.clone(), receive);
        studio.midi_ports.insert(
            port,
            MidiPortSetting {
                sync: true,
                ..Default::default()
            },
        );
        studio.playing = true;
        let node = Studio::track_midi_node(1).unwrap();
        let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        targets.lock().unwrap()[1] = (node, 1);
        let mut router = LiveMidiRouter::with_port(
            studio.midi_live.clone(),
            "Port A".into(),
            targets,
            Arc::new(AtomicBool::new(true)),
        );
        test_hardware_begin();
        assert!(router.route_ordered(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            live_clock_ns(),
        ));
        // The clock Stop is processed after the ordered notice is extracted
        // but before it is applied to hardware.
        send.send((ClockMessage::Stop, 0)).unwrap();
        studio.poll_midi_events();
        let sink = test_hardware_take();
        assert!(
            !sink
                .iter()
                .any(|(_, _, event)| matches!(event, MidiInputEvent::NoteOn { note: 60, .. })),
            "a Stop in the same poll must invalidate the extracted onset: {sink:?}"
        );
        assert!(
            studio.midi_held.is_empty(),
            "superseded notice must not leave a held hardware note"
        );
        assert!(!studio.playing);
    }

    #[test]
    fn clock_overflow_recovery_drains_stale_start_and_stop_stream() {
        let mut studio = Studio::with_sample_rate(48_000);
        let port = String::from("clock");
        let (send, receive) = std::sync::mpsc::sync_channel(2);
        studio.clock_receivers.insert(port.clone(), receive);
        studio.midi_ports.insert(
            port,
            MidiPortSetting {
                sync: true,
                ..Default::default()
            },
        );
        send.send((ClockMessage::Start, 0)).unwrap();
        send.send((ClockMessage::Pulse, 20_000_000)).unwrap();
        assert!(
            send.try_send((ClockMessage::Stop, 40_000_000)).is_err(),
            "fixture clock receiver must overflow on the trailing Stop"
        );
        studio.midi_overflow.store(true, Ordering::Release);
        // The poll_midi_events overflow branch sequence.
        studio.finish_midi_take();
        studio.reset_incoming_clock();
        studio.midi_release_overflow();
        assert!(!studio.playing);
        assert!(!studio.clock_transport_running);
        assert!(
            studio.clock_receivers[&String::from("clock")]
                .try_recv()
                .is_err(),
            "overflow recovery must drain the incomplete clock stream"
        );
        studio.poll_incoming_clock();
        assert!(
            !studio.playing && !studio.clock_transport_running && studio.playhead_frame == 0,
            "a stale queued Start must not restart transport after overflow"
        );
        send.send((ClockMessage::SongPosition(8), 50_000_000))
            .unwrap();
        studio.poll_incoming_clock();
        assert_eq!(
            studio.playhead_frame,
            studio.tick_to_frame(2 * PPQ),
            "fresh clock synchronization must still route after overflow recovery"
        );
    }
}

#[cfg(test)]
mod followup_review_regression_tests {
    use super::*;

    type LocalLog = Arc<Mutex<Vec<(u8, u8, u8, u8)>>>;

    #[derive(Debug, Default)]
    struct LocalRecorder {
        messages: LocalLog,
    }

    impl daw_engine::instruments::Instrument for LocalRecorder {
        fn render(&mut self, _left: &mut [f32], _right: &mut [f32]) {}
        fn note_on(&mut self, _note: u8, _velocity: u8) {}
        fn note_off(&mut self, _note: u8) {}
        fn pitch_bend(&mut self, _value: u16) {}
        fn control_change(&mut self, _controller: u8, _value: u8) {}
        fn program_change(&mut self, _program: u8) {}
        fn all_notes_off(&mut self) {}
        fn reset(&mut self) {}
        fn midi_message(&mut self, channel: u8, command: u8, data1: u8, data2: u8) {
            self.messages
                .lock()
                .unwrap()
                .push((channel, command, data1, data2));
        }
    }

    struct LocalFixture {
        studio: Studio,
        port_a: LiveMidiRouter,
        port_b: LiveMidiRouter,
        _controller: daw_engine::Controller,
        engine: daw_engine::RenderEngine,
        messages: LocalLog,
    }

    fn local_fixture() -> LocalFixture {
        let messages: LocalLog = Arc::new(Mutex::new(Vec::new()));
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Follow-up regression", Tempo::from_bpm(120.0).unwrap());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        studio.sync_live_midi();
        let node = Studio::track_midi_node(1).unwrap();
        let mut builder = GraphBuilder::new(48_000);
        let mut spec = NodeSpec::midi(node);
        spec.source = Source::SoundFont {
            instrument: Box::new(LocalRecorder {
                messages: Arc::clone(&messages),
            }),
        };
        builder.add_node(spec).add_node(NodeSpec::master(9));
        builder.route(node, 9, 1.0);
        let (controller, engine) = daw_engine::create_engine(builder.build().unwrap());
        let shared = studio.midi_live.clone();
        *shared.sender.lock().unwrap() = Some(controller.live_midi_sender());
        let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        for channel in 1..16 {
            targets.lock().unwrap()[channel] = (node, 1);
        }
        let port_a = LiveMidiRouter::with_port(
            shared.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let port_b = LiveMidiRouter::with_port(
            shared,
            "Port B".into(),
            targets,
            Arc::new(AtomicBool::new(true)),
        );
        LocalFixture {
            studio,
            port_a,
            port_b,
            _controller: controller,
            engine,
            messages,
        }
    }

    fn process_local_at(fixture: &mut LocalFixture, now: u64) {
        let mut out = [0.0_f32; 1024];
        fixture.engine.process_interleaved_at(&mut out, 2, now);
    }

    #[test]
    fn ordered_control_route_lookups_require_the_matching_transaction_sequence() {
        let shared = LiveMidiShared::default();
        let port: Arc<str> = Arc::from("Port B");
        shared.record_control_route(&port, 100, 7, 1, 1, 11, 2, 2);
        shared.record_control_route(&port, 100, 8, 1, 1, 11, 3, 2);
        assert_eq!(
            shared.take_control_routes_at(&port, 100, Some(7), 1, 1, 11),
            vec![(2, 2)]
        );
        assert_eq!(
            shared.take_control_routes_at(&port, 100, Some(8), 1, 1, 11),
            vec![(3, 2)]
        );
        assert!(
            shared
                .take_control_routes_at(&port, 100, Some(7), 1, 1, 11)
                .is_empty()
        );
    }

    #[test]
    fn editor_output_route_change_lifts_saved_sustain_and_retries_failed_release() {
        for fail_first in [false, true] {
            let mut fixture = local_fixture();
            fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
                port: "Out A".into(),
                channel: 2,
                return_input: None,
                return_offset_ms: 0.0,
            });
            test_hardware_begin();
            let base = live_clock_ns();
            for (event, at) in [
                (
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 100,
                    },
                    base,
                ),
                (
                    MidiInputEvent::Sustain {
                        channel: 1,
                        value: 127,
                    },
                    base + 100_000_000,
                ),
                (
                    MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60,
                    },
                    base + 200_000_000,
                ),
            ] {
                let routed = fixture.port_a.route(event, at);
                assert!(routed.delivered, "{event:?}");
                fixture.studio.apply_routed_midi(routed);
            }
            let _ = test_hardware_take();
            test_hardware_begin();
            if fail_first {
                test_hardware_fail_port("Out A", true);
            }
            let current = fixture.studio.project.tracks[0].midi_out.clone();
            fixture.studio.midi_commit_out_route(
                1,
                current,
                MidiOutRoute {
                    port: "Out B".into(),
                    channel: 5,
                    return_input: None,
                    return_offset_ms: 0.0,
                },
            );
            if fail_first {
                assert!(
                    fixture.studio.midi_pending_output_panics.contains("Out A"),
                    "failed release obligation must be retained"
                );
                assert!(
                    fixture
                        .studio
                        .midi_external_held
                        .values()
                        .any(|(port, _)| port == "Out A"),
                    "failed output panic must keep the saved obligations"
                );
                test_hardware_fail_port("Out A", false);
                fixture.studio.midi_output_panic_retry_at = None;
                fixture.studio.midi_retry_output_panics();
            } else {
                assert!(fixture.studio.midi_pending_output_panics.is_empty());
            }
            let sink = test_hardware_take();
            let pedal_up = sink
                .iter()
                .position(|(port, channel, event)| {
                    port == "Out A"
                        && *channel == 2
                        && *event
                            == MidiInputEvent::Sustain {
                                channel: 2,
                                value: 0,
                            }
                })
                .unwrap_or_else(|| panic!("original output must receive pedal-up: {sink:?}"));
            let emergency = sink
                .iter()
                .position(|(port, channel, event)| {
                    port == "Out A"
                        && *channel == 2
                        && *event == MidiInputEvent::AllNotesOff { channel: 2 }
                })
                .unwrap_or_else(|| {
                    panic!("original output must receive emergency silence: {sink:?}")
                });
            assert!(
                pedal_up < emergency,
                "pedal-up must precede All Notes Off (fail_first={fail_first}): {sink:?}"
            );
            assert!(
                sink.iter()
                    .all(|(port, _, _)| port != "Out B" && port != "Out A New"),
                "new route must not receive the old output's panic: {sink:?}"
            );
            assert!(
                !fixture
                    .studio
                    .midi_external_held
                    .values()
                    .any(|(port, _)| port == "Out A"),
                "successful panic retires the original obligations"
            );
            assert!(fixture.studio.midi_pending_output_panics.is_empty());
        }
    }

    #[test]
    fn stateful_midi_controllers_are_not_replayed_as_scalar_restore_values() {
        let mut fixture = local_fixture();
        let base = live_clock_ns();
        for (event, offset) in [
            (
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 101,
                    value: 0,
                },
                0,
            ),
            (
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 100,
                    value: 0,
                },
                100_000,
            ),
            (
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 6,
                    value: 12,
                },
                200_000,
            ),
        ] {
            let routed = fixture.port_a.route(event, base + offset);
            assert!(routed.delivered, "{event:?}");
        }
        let b_note = fixture.port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base + 300_000,
        );
        assert!(b_note.delivered);
        process_local_at(&mut fixture, base + 10_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let setup = log
            .iter()
            .position(|event| *event == (1, 0xB0, 6, 12))
            .expect("RPN data entry reached the destination");
        let note = log
            .iter()
            .position(|event| *event == (1, 0x90, 60, 100))
            .expect("new owner note reached destination");
        assert!(
            log[setup + 1..note]
                .iter()
                .all(|&(_, command, controller, _)| {
                    command != 0xB0 || !matches!(controller, 0 | 6 | 32 | 38 | 96..=101 | 120..=127)
                }),
            "ownership restoration replayed stateful controllers: {:?}",
            &log[setup + 1..note]
        );
        assert!(
            !log[setup + 1..note].is_empty(),
            "restore still runs for ordinary expression state"
        );
    }

    #[test]
    fn selection_changes_keep_destination_controller_bookkeeping() {
        let mut fixture = local_fixture();
        fixture
            .studio
            .project
            .tracks
            .push(Track::new(2, "Other", TrackKind::Midi));
        fixture.studio.sync_live_midi();
        let restore_sender = |fixture: &mut LocalFixture| {
            let sender = fixture._controller.live_midi_sender();
            *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender);
        };
        restore_sender(&mut fixture);
        let base = live_clock_ns();
        let first = fixture.port_a.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 11,
                value: 0,
            },
            base,
        );
        assert!(first.delivered);
        fixture.studio.selected_track = Some(2);
        fixture.studio.sync_live_midi();
        restore_sender(&mut fixture);
        fixture.studio.selected_track = Some(1);
        fixture.studio.sync_live_midi();
        restore_sender(&mut fixture);
        let note = fixture.port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base + 100_000,
        );
        assert!(note.delivered);
        process_local_at(&mut fixture, base + 10_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let restore = log
            .iter()
            .position(|event| *event == (1, 0xB0, 11, 127))
            .expect("new owner must neutralize the surviving CC11=0 on the destination");
        let note_at = log
            .iter()
            .position(|event| *event == (1, 0x90, 60, 100))
            .expect("new owner note");
        assert!(restore < note_at, "{log:?}");
    }

    #[test]
    fn active_and_retrospective_takes_include_synthetic_controller_restores() {
        let mut fixture = local_fixture();
        let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        let base = live_clock_ns();
        let apply = |fixture: &mut LocalFixture,
                     which: u8,
                     event: MidiInputEvent,
                     time: u64,
                     frame: u64| {
            let ok = if which == 0 {
                fixture.port_a.route_ordered(event, time)
            } else {
                fixture.port_b.route_ordered(event, time)
            };
            assert!(ok, "{event:?}");
            fixture.studio.playhead_frame = frame;
            fixture.studio.poll_midi_events();
            let sender = fixture._controller.live_midi_sender();
            *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender);
        };
        apply(
            &mut fixture,
            0,
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 11,
                value: 0,
            },
            base,
            0,
        );
        apply(
            &mut fixture,
            1,
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base + 100_000_000,
            4_800,
        );
        apply(
            &mut fixture,
            1,
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            base + 200_000_000,
            9_600,
        );
        apply(
            &mut fixture,
            0,
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 90,
            },
            base + 300_000_000,
            14_400,
        );
        apply(
            &mut fixture,
            0,
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
            base + 400_000_000,
            19_200,
        );
        fixture.studio.playhead_frame = 24_000;
        fixture.studio.finish_midi_take();
        let ClipKind::Midi(recorded) = &fixture.studio.project.tracks[0].clips[0].kind else {
            panic!("recorded clip")
        };
        let recorded = recorded.clone();
        let tick_b = fixture.studio.tick_at_frame(4_800);
        let tick_a = fixture.studio.tick_at_frame(14_400);
        let lane = recorded
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
            .expect("recorded member CC11 lane");
        let raw_at = |tick: i64| ControllerTarget::Cc(11).to_raw(lane.value_at(tick).unwrap());
        assert_eq!(
            raw_at(tick_b - 1),
            0,
            "A's CC11=0 holds until B's transition"
        );
        assert_eq!(raw_at(tick_b), 127, "B must be neutralized before its note");
        assert_eq!(
            raw_at(tick_a - 1),
            127,
            "B's restored CC11=127 holds until A returns"
        );
        assert_eq!(
            raw_at(tick_a),
            0,
            "returning A restores its CC11=0 before its note"
        );
        process_local_at(&mut fixture, base + 500_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let b_note = log
            .iter()
            .position(|event| *event == (1, 0x90, 60, 100))
            .expect("B note");
        let b_restore = log[..b_note]
            .iter()
            .rposition(|event| *event == (1, 0xB0, 11, 127))
            .expect("B controller restore before note");
        let a_note = log
            .iter()
            .position(|event| *event == (1, 0x90, 64, 90))
            .expect("A return note");
        let a_restore = log[..a_note]
            .iter()
            .rposition(|event| *event == (1, 0xB0, 11, 0))
            .expect("A controller restore before note");
        assert!(
            b_restore < b_note && b_note < a_restore && a_restore < a_note,
            "{log:?}"
        );

        fixture.studio.selected_track = Some(1);
        let (bytes, _) = fixture.studio.midi_export_bytes(true).unwrap();
        let imported = daw_core::import_midi(&bytes).unwrap();
        let track = imported
            .tracks
            .iter()
            .find(|track| track.channel == 1)
            .expect("exported member channel 1");
        let exported_lane = track
            .clip
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(11))
            .expect("exported CC11 lane");
        for (tick, expected) in [
            (tick_b - 1, 0),
            (tick_b, 127),
            (tick_a - 1, 127),
            (tick_a, 0),
        ] {
            assert_eq!(
                ControllerTarget::Cc(11).to_raw(exported_lane.value_at(tick).unwrap()),
                expected,
                "exported synthetic restoration must step at {tick}"
            );
        }

        let mut capture = Studio::with_sample_rate(48_000);
        capture.project = Project::new("Capture restore", Tempo::from_bpm(120.0).unwrap());
        capture
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        capture.selected_track = Some(1);
        capture.midi_mpe_recording = true;
        capture.next_id = 10;
        capture.sync_live_midi();
        capture.midi_live = fixture.studio.midi_live.clone();
        capture.capture_recent_midi(base + 500_000_000);
        let ClipKind::Midi(captured) = &capture.project.tracks[0].clips[0].kind else {
            panic!("retrospective clip")
        };
        let captured_lane = captured
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
            .expect("retrospective member CC11 lane");
        for (tick, expected) in [
            (tick_b - 1, 0),
            (tick_b, 127),
            (tick_a - 1, 127),
            (tick_a, 0),
        ] {
            assert_eq!(
                ControllerTarget::Cc(11).to_raw(captured_lane.value_at(tick).unwrap()),
                expected,
                "captured synthetic restoration must step at {tick}"
            );
        }
    }

    #[test]
    fn repeated_pedal_held_timbre_tail_survives_a_new_owner_note() {
        let mut fixture = local_fixture();
        let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        let base = live_clock_ns();
        let apply =
            |fixture: &mut LocalFixture, which: u8, event: MidiInputEvent, at: u64, frame: u64| {
                let ok = if which == 0 {
                    fixture.port_a.route_ordered(event, base + at)
                } else {
                    fixture.port_b.route_ordered(event, base + at)
                };
                assert!(ok, "{event:?}");
                fixture.studio.playhead_frame = frame;
                fixture.studio.poll_midi_events();
                let sender = fixture._controller.live_midi_sender();
                *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender);
            };
        apply(
            &mut fixture,
            0,
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            0,
            0,
        );
        apply(
            &mut fixture,
            0,
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            100_000_000,
            2_400,
        );
        apply(
            &mut fixture,
            0,
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            200_000_000,
            4_800,
        );
        apply(
            &mut fixture,
            0,
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 100,
            },
            300_000_000,
            7_200,
        );
        apply(
            &mut fixture,
            0,
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            400_000_000,
            9_600,
        );
        apply(
            &mut fixture,
            1,
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            500_000_000,
            12_000,
        );
        apply(
            &mut fixture,
            1,
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            600_000_000,
            14_400,
        );
        apply(
            &mut fixture,
            1,
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 64,
            },
            700_000_000,
            16_800,
        );
        apply(
            &mut fixture,
            1,
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 100,
            },
            800_000_000,
            19_200,
        );
        apply(
            &mut fixture,
            1,
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            900_000_000,
            21_600,
        );
        fixture.studio.playhead_frame = 24_000;
        fixture.studio.finish_midi_take();
        let ClipKind::Midi(recorded) = &fixture.studio.project.tracks[0].clips[0].kind else {
            panic!("recorded clip")
        };
        let lane = recorded
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(74) && lane.midi_channel == Some(1))
            .expect("member CC74 tail lane");
        let ticks: Vec<(i64, u16)> = lane
            .points
            .iter()
            .map(|point| {
                (
                    point.time.ticks(),
                    ControllerTarget::Cc(74).to_raw(point.value),
                )
            })
            .filter(|(_, raw)| *raw == 100)
            .collect();
        assert!(
            ticks.len() >= 2,
            "both sustained-tail CC74=100 gestures must be recorded: {:?}",
            lane.points
        );
        assert!(
            ticks[0].0 < ticks[1].0,
            "repeated tail gesture must land at its own later tick: {ticks:?}"
        );
    }

    #[test]
    fn retrospective_release_from_another_track_does_not_pollute_track_a() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Capture isolation", Tempo::from_bpm(120.0).unwrap());
        studio
            .project
            .tracks
            .push(Track::new(1, "A", TrackKind::Midi));
        studio
            .project
            .tracks
            .push(Track::new(2, "B", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.midi_mpe_recording = true;
        studio.next_id = 10;
        studio.sync_live_midi();
        let node_a = Studio::track_midi_node(1).unwrap();
        let node_b = Studio::track_midi_node(2).unwrap();
        let shared = studio.midi_live.clone();
        let targets_a = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        let targets_b = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        for channel in 1..16 {
            targets_a.lock().unwrap()[channel] = (node_a, 1);
            targets_b.lock().unwrap()[channel] = (node_b, 2);
        }
        let mut port_p = LiveMidiRouter::with_port(
            shared.clone(),
            "Port P".into(),
            targets_a,
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_q = LiveMidiRouter::with_port(
            shared,
            "Port Q".into(),
            targets_b,
            Arc::new(AtomicBool::new(true)),
        );
        port_p.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            },
            0,
        );
        port_p.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            100_000_000,
        );
        port_p.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            150_000_000,
        );
        studio.selected_track = Some(2);
        studio.sync_live_midi();
        port_q.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            200_000_000,
        );
        port_q.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 121,
                value: 0,
            },
            220_000_000,
        );
        studio.selected_track = Some(1);
        studio.sync_live_midi();
        studio.capture_recent_midi(400_000_000);
        let ClipKind::Midi(midi) = &studio.project.tracks[0].clips[0].kind else {
            panic!("captured A clip")
        };
        assert_eq!(midi.notes.len(), 1, "A note should still be captured");
        let sustain = midi
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
            .expect("A sustain lane");
        assert!(
            sustain
                .points
                .iter()
                .all(|point| { ControllerTarget::Cc(64).to_raw(point.value) == 127 }),
            "Q's pedal-up leaked into A's lane: {:?}",
            sustain.points
        );
    }
    #[test]
    fn manual_panic_invalidates_stale_ordered_notices_before_recording_or_hardware() {
        let mut fixture = local_fixture();
        fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
            port: "Out A".into(),
            channel: 2,
            return_input: None,
            return_offset_ms: 0.0,
        });
        test_hardware_begin();
        let base = live_clock_ns();
        for index in 0..300u64 {
            assert!(fixture.port_a.route_ordered(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100
                },
                base + index * 1_000,
            ));
        }
        fixture.studio.midi_release_held_notes();
        let _ = test_hardware_take();
        test_hardware_begin();
        let fresh = base + 5_000_000;
        assert!(fixture.port_a.route_ordered(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 90
            },
            fresh,
        ));
        fixture.studio.poll_midi_events();
        let sink = test_hardware_take();
        assert_eq!(
            sink,
            vec![(
                "Out A".to_owned(),
                2,
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 64,
                    velocity: 90
                }
            )],
            "manual panic must discard >256 stale notices and keep the fresh one"
        );
    }

    #[test]
    fn cross_track_retrigger_closes_a_and_does_not_record_new_note_on_a() {
        let mut fixture = local_fixture();
        fixture
            .studio
            .project
            .tracks
            .push(Track::new(2, "B", TrackKind::Midi));
        let node_a = Studio::track_midi_node(1).unwrap();
        let node_b = Studio::track_midi_node(2).unwrap();
        fixture.studio.selected_track = Some(1);
        fixture.studio.sync_live_midi();
        let restore_sender = |fixture: &mut LocalFixture| {
            let sender = fixture._controller.live_midi_sender();
            *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender);
        };
        restore_sender(&mut fixture);
        let base = live_clock_ns();
        fixture.port_a.targets.lock().unwrap()[1] = (node_a, 1);
        assert!(
            fixture
                .port_a
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 90
                    },
                    base,
                )
                .delivered
        );
        fixture.studio.selected_track = Some(2);
        fixture.studio.sync_live_midi();
        restore_sender(&mut fixture);
        fixture.port_a.targets.lock().unwrap()[1] = (node_b, 2);
        assert!(
            fixture
                .port_a
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 100
                    },
                    base + 100_000_000,
                )
                .delivered
        );
        fixture.studio.selected_track = Some(1);
        fixture.studio.sync_live_midi();
        restore_sender(&mut fixture);
        let expected_duration = fixture.studio.tick_at_frame(4_800);
        fixture.studio.capture_recent_midi(base + 500_000_000);
        let ClipKind::Midi(midi) = &fixture.studio.project.tracks[0].clips[0].kind else {
            panic!("captured A clip")
        };
        assert_eq!(midi.notes.len(), 1, "A must not receive B's retrigger");
        let duration = midi.notes[0].duration.ticks();
        assert!(
            duration.abs_diff(expected_duration) <= 2,
            "A note must close at the synthetic NoteOff ({expected_duration} ticks), got {duration}"
        );
    }

    #[test]
    fn active_take_filters_multi_destination_resets_to_its_node() {
        for panic in [false, true] {
            let mut fixture = local_fixture();
            fixture
                .studio
                .project
                .tracks
                .push(Track::new(2, "B", TrackKind::Midi));
            let node_a = Studio::track_midi_node(1).unwrap();
            let node_b = Studio::track_midi_node(2).unwrap();
            fixture.studio.selected_track = Some(1);
            fixture.studio.sync_live_midi();
            let restore_sender = |fixture: &mut LocalFixture| {
                let sender = fixture._controller.live_midi_sender();
                *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender);
            };
            restore_sender(&mut fixture);
            let targets = Arc::clone(&fixture.port_a.targets);
            targets.lock().unwrap()[1] = (node_a, 1);
            let base = live_clock_ns();
            assert!(
                fixture
                    .port_a
                    .route(
                        MidiInputEvent::NoteOn {
                            channel: 1,
                            note: 60,
                            velocity: 100
                        },
                        base,
                    )
                    .delivered
            );
            let mut take = MidiTake::new(2, 0, 48_000, fixture.studio.project.tempo_map.clone());
            take.mpe_enabled = true;
            fixture.studio.midi_take = Some(take);
            fixture.studio.selected_track = Some(2);
            fixture.studio.sync_live_midi();
            restore_sender(&mut fixture);
            targets.lock().unwrap()[1] = (node_b, 2);
            let mut at = base + 100_000;
            let mut apply = |fixture: &mut LocalFixture, event: MidiInputEvent, frame: u64| {
                let routed = fixture.port_b.route(event, at);
                assert!(routed.delivered, "{event:?}");
                fixture.studio.playhead_frame = frame;
                fixture.studio.apply_routed_midi(routed);
                at += 100_000;
            };
            apply(
                &mut fixture,
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 90,
                },
                4_800,
            );
            apply(
                &mut fixture,
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 11,
                    value: 0,
                },
                9_600,
            );
            let routed = fixture.port_a.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 64,
                    velocity: 100,
                },
                at,
            );
            assert!(routed.delivered);
            fixture.studio.playhead_frame = 14_400;
            fixture.studio.apply_routed_midi(routed);
            at += 100_000;
            let reset = if panic {
                MidiInputEvent::AllNotesOff { channel: 1 }
            } else {
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 121,
                    value: 0,
                }
            };
            let routed = fixture.port_a.route(reset, at);
            assert!(routed.delivered);
            fixture.studio.playhead_frame = 19_200;
            fixture.studio.apply_routed_midi(routed);
            fixture.studio.playhead_frame = 24_000;
            fixture.studio.finish_midi_take();
            let ClipKind::Midi(recorded) = &fixture.studio.project.tracks[1].clips[0].kind else {
                panic!("recorded B clip")
            };
            let q_lane = recorded
                .controllers
                .iter()
                .find(|lane| {
                    lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1)
                })
                .expect("Q recorded CC11 lane on effective 1");
            assert!(
                q_lane
                    .points
                    .iter()
                    .all(|point| { ControllerTarget::Cc(11).to_raw(point.value) == 0 }),
                "P's reset (panic={panic}) must not reset Q's effective channel 1: {:?}",
                q_lane.points
            );
        }
    }

    #[test]
    fn failed_ordinary_hardware_releases_keep_obligations_for_retry() {
        for release in 0..3u8 {
            let mut fixture = local_fixture();
            fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
                port: "Out A".into(),
                channel: 2,
                return_input: None,
                return_offset_ms: 0.0,
            });
            test_hardware_begin();
            let base = live_clock_ns();
            let mut initial = vec![(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100,
                },
                0,
            )];
            if release != 0 {
                initial.push((
                    MidiInputEvent::Sustain {
                        channel: 1,
                        value: 127,
                    },
                    100_000,
                ));
                initial.push((
                    MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60,
                    },
                    200_000,
                ));
            }
            for (event, offset) in initial {
                let routed = fixture.port_a.route(event, base + offset);
                assert!(routed.delivered, "{event:?}");
                fixture.studio.apply_routed_midi(routed);
            }
            let _ = test_hardware_take();
            test_hardware_begin();
            test_hardware_fail_port("Out A", true);
            let event = match release {
                0 => MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
                1 => MidiInputEvent::Sustain {
                    channel: 1,
                    value: 0,
                },
                _ => MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 121,
                    value: 0,
                },
            };
            let routed = fixture.port_a.route(event, base + 300_000);
            assert!(routed.delivered, "{event:?}");
            fixture.studio.apply_routed_midi(routed);
            assert!(
                fixture.studio.midi_pending_output_panics.contains("Out A"),
                "release {release} failure must register retry"
            );
            assert!(
                fixture
                    .studio
                    .midi_external_held
                    .values()
                    .any(|(port, _)| port == "Out A"),
                "release {release} failure must retain saved output obligations"
            );
            test_hardware_fail_port("Out A", false);
            fixture.studio.midi_output_panic_retry_at = None;
            fixture.studio.midi_retry_output_panics();
            let sink = test_hardware_take();
            assert!(
                sink.iter().any(|(port, channel, sent)| {
                    port == "Out A"
                        && *channel == 2
                        && *sent
                            == MidiInputEvent::Sustain {
                                channel: 2,
                                value: 0,
                            }
                }),
                "release {release} retry missing pedal-up: {sink:?}"
            );
            assert!(
                sink.iter().any(|(port, channel, sent)| {
                    port == "Out A"
                        && *channel == 2
                        && *sent == MidiInputEvent::AllNotesOff { channel: 2 }
                }),
                "release {release} retry missing emergency silence: {sink:?}"
            );
            assert!(
                !fixture
                    .studio
                    .midi_external_held
                    .values()
                    .any(|(port, _)| port == "Out A")
            );
            assert!(fixture.studio.midi_pending_output_panics.is_empty());
        }
    }

    #[test]
    fn armed_retrospective_copy_keeps_synthetic_controller_restoration() {
        let mut fixture = local_fixture();
        fixture
            .studio
            .project
            .tracks
            .push(Track::new(2, "Armed", TrackKind::Midi));
        fixture.studio.project.tracks[1].armed = true;
        fixture.studio.selected_track = Some(1);
        fixture.studio.sync_live_midi();
        let restore_sender = |fixture: &mut LocalFixture| {
            let sender = fixture._controller.live_midi_sender();
            *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender);
        };
        restore_sender(&mut fixture);
        let base = live_clock_ns();
        assert!(
            fixture
                .port_a
                .route(
                    MidiInputEvent::ControlChange {
                        channel: 1,
                        controller: 11,
                        value: 0
                    },
                    base,
                )
                .delivered
        );
        assert!(
            fixture
                .port_b
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 100
                    },
                    base + 100_000_000,
                )
                .delivered
        );
        fixture.studio.selected_track = Some(2);
        fixture.studio.sync_live_midi();
        restore_sender(&mut fixture);
        fixture.studio.capture_recent_midi(base + 500_000_000);
        let ClipKind::Midi(midi) = &fixture.studio.project.tracks[1].clips[0].kind else {
            panic!("armed retrospective clip")
        };
        let lane = midi
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
            .expect("armed copy CC11 lane");
        assert!(
            lane.points
                .iter()
                .any(|point| { ControllerTarget::Cc(11).to_raw(point.value) == 127 }),
            "armed copy missed synthetic CC11=127 restoration: {:?}",
            lane.points
        );
    }

    #[test]
    fn cc121_preserves_untouched_cc7_for_next_owner_restoration() {
        let mut fixture = local_fixture();
        let base = live_clock_ns();
        assert!(
            fixture
                .port_a
                .route(
                    MidiInputEvent::ControlChange {
                        channel: 1,
                        controller: 7,
                        value: 0
                    },
                    base,
                )
                .delivered
        );
        assert!(
            fixture
                .port_a
                .route(
                    MidiInputEvent::ControlChange {
                        channel: 1,
                        controller: 121,
                        value: 0
                    },
                    base + 100_000,
                )
                .delivered
        );
        assert!(
            fixture
                .port_b
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 100
                    },
                    base + 200_000,
                )
                .delivered
        );
        process_local_at(&mut fixture, base + 10_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let restore = log
            .iter()
            .position(|event| *event == (1, 0xB0, 7, 100))
            .expect("CC121 must not forget destination CC7=0; next owner needs CC7=100 rest");
        let note = log
            .iter()
            .position(|event| *event == (1, 0x90, 60, 100))
            .expect("new owner note");
        assert!(restore < note, "{log:?}");
    }

    #[test]
    fn recovery_and_manual_panic_close_hardware_and_active_take() {
        for manual in [false, true] {
            let mut fixture = local_fixture();
            fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
                port: "Out A".into(),
                channel: 2,
                return_input: None,
                return_offset_ms: 0.0,
            });
            test_hardware_begin();
            let base = live_clock_ns();
            let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
            take.mpe_enabled = true;
            fixture.studio.midi_take = Some(take);
            fixture.studio.playhead_frame = 0;
            assert!(fixture.port_a.route_ordered(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100,
                },
                base,
            ));
            fixture.studio.poll_midi_events();
            let sender = fixture._controller.live_midi_sender();
            *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender.clone());
            let sink = test_hardware_take();
            assert!(sink.iter().any(|(port, channel, event)| {
                port == "Out A"
                    && *channel == 2
                    && *event
                        == MidiInputEvent::NoteOn {
                            channel: 1,
                            note: 60,
                            velocity: 100,
                        }
            }));
            assert!(
                fixture
                    .studio
                    .midi_take
                    .as_ref()
                    .unwrap()
                    .holds_port_note("Port A", 1, 60,)
            );
            assert!(!fixture.studio.midi_external_held.is_empty());
            fixture.studio.playhead_frame = 4_800;
            test_hardware_begin();
            if manual {
                fixture.studio.midi_release_held_notes();
            } else {
                let mut filled = 0usize;
                while sender.send(TimedLiveMidi {
                    time_ns: 0,
                    node: 99,
                    channel: 0,
                    message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(0),
                    generation: 0,
                    delivery_id: 0,
                }) {
                    filled += 1;
                    assert!(filled <= daw_engine::LIVE_MIDI_CAPACITY);
                }
                assert!(filled > 0 && filled <= daw_engine::LIVE_MIDI_CAPACITY);
                assert!(fixture.port_a.route_ordered(
                    MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60,
                    },
                    base + 100_000_000,
                ));
                fixture.studio.poll_midi_events();
            }
            assert!(
                fixture.studio.midi_take.as_ref().unwrap().held.is_empty(),
                "manual={manual}: panic/recovery must close held recorded notes"
            );
            assert!(
                fixture.studio.midi_external_held.is_empty(),
                "manual={manual}: hardware obligations must be retired"
            );
            assert!(fixture.studio.midi_pending_output_panics.is_empty());
            let sink = test_hardware_take();
            assert!(
                sink.iter().any(|(port, _, event)| {
                    port == "Out A"
                        && matches!(
                            event,
                            MidiInputEvent::Sustain { value: 0, .. }
                                | MidiInputEvent::AllNotesOff { .. }
                        )
                }),
                "manual={manual}: recovered output must be silenced: {sink:?}"
            );
            fixture.studio.playhead_frame = 9_600;
            let panic_tick = fixture.studio.tick_at_frame(4_800);
            let finish_tick = fixture.studio.tick_at_frame(9_600);
            fixture.studio.finish_midi_take();
            let ClipKind::Midi(midi) = &fixture.studio.project.tracks[0].clips[0].kind else {
                panic!("expected recorded clip")
            };
            let note = midi
                .notes
                .iter()
                .find(|note| note.pitch == 60)
                .expect("note");
            assert!(
                note.duration.ticks() <= panic_tick && note.duration.ticks() < finish_tick,
                "manual={manual}: held note must close at recovery/panic, not take finish: {note:?}"
            );
        }
    }

    #[test]
    fn fenced_restoration_keeps_controller_dirty_for_next_owner() {
        use daw_engine::LIVE_MIDI_CAPACITY;
        let shared = LiveMidiShared::default();
        shared.mpe_recording.store(true, Ordering::Release);
        let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        targets.lock().unwrap()[1] = (2, 1);
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(NodeSpec::midi(2))
            .add_node(NodeSpec::master(9))
            .route(2, 9, 1.0);
        let (initial_controller, _initial_engine) =
            daw_engine::create_engine(builder.build().unwrap());
        let sender = initial_controller.live_midi_sender();
        *shared.sender.lock().unwrap() = Some(sender.clone());
        let mut port_a = LiveMidiRouter::with_port(
            shared.clone(),
            "Port A".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_b = LiveMidiRouter::with_port(
            shared.clone(),
            "Port B".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let base = live_clock_ns();
        let first = port_a.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 7,
                value: 0,
            },
            base,
        );
        assert!(first.delivered);
        // P's fresh binding used 4 messages (3 expression restores + CC7=0).
        for _ in 0..(LIVE_MIDI_CAPACITY - 8) {
            assert!(sender.send(TimedLiveMidi {
                time_ns: 0,
                node: 99,
                channel: 0,
                message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(0),
                generation: 0,
                delivery_id: 0,
            }));
        }
        // Leave exactly 4 slots: B's 3 expression restores + CC7=100 fit,
        // but its NoteOn is rejected and schedules recovery.
        let failed = port_b.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base + 100_000,
        );
        assert!(!failed.delivered, "NoteOn must be the failing message");
        let mut studio = Studio::with_sample_rate(48_000);
        studio.midi_live = shared.clone();
        studio.midi_pending_panics.insert(2);
        studio.midi_retry_panics();
        // A fresh sender models the post-fence ring: all queued old-generation
        // restorations are gone. The next owner must still emit CC7=100.
        let messages: LocalLog = Arc::new(Mutex::new(Vec::new()));
        let mut builder = GraphBuilder::new(48_000);
        let mut spec = NodeSpec::midi(2);
        spec.source = Source::SoundFont {
            instrument: Box::new(LocalRecorder {
                messages: Arc::clone(&messages),
            }),
        };
        builder
            .add_node(spec)
            .add_node(NodeSpec::master(9))
            .route(2, 9, 1.0);
        let (final_controller, mut final_engine) =
            daw_engine::create_engine(builder.build().unwrap());
        *shared.sender.lock().unwrap() = Some(final_controller.live_midi_sender());
        let mut port_c = LiveMidiRouter::with_port(
            shared,
            "Port C".into(),
            targets,
            Arc::new(AtomicBool::new(true)),
        );
        let next = port_c.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base + 200_000,
        );
        assert!(next.delivered);
        let mut out = [0.0_f32; 1024];
        final_engine.process_interleaved_at(&mut out, 2, base + 10_000_000);
        let log = messages.lock().unwrap().clone();
        let restore = log
            .iter()
            .position(|event| *event == (1, 0xB0, 7, 100))
            .expect("post-fence owner must restore CC7=100");
        let note = log
            .iter()
            .position(|event| *event == (1, 0x90, 60, 100))
            .expect("post-fence note");
        assert!(restore < note, "{log:?}");
    }

    #[test]
    fn failed_member_noteon_delivery_is_not_retrospectively_captured() {
        use daw_engine::LIVE_MIDI_CAPACITY;
        let node = Studio::track_midi_node(1).unwrap();
        for saturated in [false, true] {
            let mut fixture = local_fixture();
            let base = live_clock_ns();
            if saturated {
                let sender = fixture._controller.live_midi_sender();
                for _ in 0..LIVE_MIDI_CAPACITY {
                    assert!(sender.send(TimedLiveMidi {
                        time_ns: 0,
                        node: 99,
                        channel: 0,
                        message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(0),
                        generation: 0,
                        delivery_id: 0,
                    }));
                }
            }
            let routed = fixture.port_a.route(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100,
                },
                base,
            );
            assert_eq!(routed.delivered, !saturated);
            let captured = fixture
                .studio
                .midi_live
                .capture
                .lock()
                .unwrap()
                .history
                .for_node(node, base + 500_000_000);
            let captured_notes = captured
                .iter()
                .filter(|event| {
                    matches!(
                        event.message,
                        daw_engine::live_plugin::LiveMidiMessage::NoteOn(..)
                    )
                })
                .count();
            if saturated {
                assert_eq!(
                    captured_notes, 0,
                    "failed delivery must not enter retrospective capture: {captured:?}"
                );
            } else {
                assert_eq!(captured_notes, 1, "control delivery must be captured");
            }
        }
    }

    #[test]
    fn cross_track_retrigger_releases_the_original_hardware_output() {
        let mut fixture = local_fixture();
        let node_a = Studio::track_midi_node(1).unwrap();
        fixture
            .studio
            .project
            .tracks
            .push(Track::new(2, "B", TrackKind::Midi));
        let node_b = Studio::track_midi_node(2).unwrap();
        fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
            port: "Out A".into(),
            channel: 2,
            return_input: None,
            return_offset_ms: 0.0,
        });
        fixture.studio.project.tracks[1].midi_out = Some(MidiOutRoute {
            port: "Out B".into(),
            channel: 5,
            return_input: None,
            return_offset_ms: 0.0,
        });
        test_hardware_begin();
        let targets = Arc::clone(&fixture.port_a.targets);
        targets.lock().unwrap()[1] = (node_a, 1);
        let base = live_clock_ns();
        let first = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base,
        );
        assert!(first.delivered);
        fixture.studio.apply_routed_midi(first);
        let sink = test_hardware_take();
        assert!(sink.iter().any(|(port, _, event)| {
            port == "Out A" && matches!(event, MidiInputEvent::NoteOn { note: 60, .. })
        }));
        test_hardware_begin();
        targets.lock().unwrap()[1] = (node_b, 2);
        let retrigger = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base + 100_000_000,
        );
        assert!(retrigger.delivered);
        fixture.studio.apply_routed_midi(retrigger);
        let sink = test_hardware_take();
        let old_off = sink
            .iter()
            .position(|(port, channel, event)| {
                port == "Out A"
                    && *channel == 2
                    && *event
                        == MidiInputEvent::NoteOff {
                            channel: 1,
                            note: 60,
                        }
            })
            .expect("retrigger must release the original hardware output");
        let new_on = sink
            .iter()
            .position(|(port, channel, event)| {
                port == "Out B"
                    && *channel == 5
                    && *event
                        == MidiInputEvent::NoteOn {
                            channel: 1,
                            note: 60,
                            velocity: 100,
                        }
            })
            .expect("retrigger must sound on the new hardware output");
        assert!(old_off < new_on, "{sink:?}");
        test_hardware_begin();
        let off = fixture.port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            base + 200_000_000,
        );
        assert!(off.delivered);
        fixture.studio.apply_routed_midi(off);
        let sink = test_hardware_take();
        assert!(sink.iter().any(|(port, channel, event)| {
            port == "Out B"
                && *channel == 5
                && *event
                    == MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60,
                    }
        }));
        assert!(fixture.studio.midi_external_held.is_empty());
    }

    #[test]
    fn old_track_pedal_release_does_not_cut_the_new_takes_sustain() {
        let mut fixture = local_fixture();
        let node_a = Studio::track_midi_node(1).unwrap();
        fixture
            .studio
            .project
            .tracks
            .push(Track::new(2, "B", TrackKind::Midi));
        let node_b = Studio::track_midi_node(2).unwrap();
        let targets = Arc::clone(&fixture.port_a.targets);
        targets.lock().unwrap()[1] = (node_a, 1);
        let base = live_clock_ns();
        let p_down = fixture.port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            base,
        );
        assert!(p_down.delivered);
        fixture.studio.apply_routed_midi(p_down);
        let mut take = MidiTake::new(2, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        fixture.studio.playhead_frame = 0;
        targets.lock().unwrap()[1] = (node_b, 2);
        let q_down = fixture.port_b.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            },
            base + 100_000,
        );
        assert!(q_down.delivered);
        fixture.studio.playhead_frame = 4_800;
        fixture.studio.apply_routed_midi(q_down);
        let p_up = fixture.port_a.route(
            MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            base + 200_000,
        );
        assert!(p_up.delivered);
        fixture.studio.playhead_frame = 9_600;
        fixture.studio.apply_routed_midi(p_up);
        fixture.studio.playhead_frame = 14_400;
        fixture.studio.finish_midi_take();
        let ClipKind::Midi(midi) = &fixture.studio.project.tracks[1].clips[0].kind else {
            panic!("expected B take clip")
        };
        let lane = midi
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
            .expect("Q sustain lane");
        assert!(
            !lane.points.is_empty()
                && lane
                    .points
                    .iter()
                    .all(|point| { ControllerTarget::Cc(64).to_raw(point.value) == 127 }),
            "old track P's pedal-up must not enter B's take: {:?}",
            lane.points
        );
    }

    #[test]
    fn armed_copy_gets_restoration_after_destination_selection_changes() {
        let mut fixture = local_fixture();
        fixture
            .studio
            .project
            .tracks
            .push(Track::new(2, "Armed", TrackKind::Midi));
        fixture.studio.project.tracks[1].armed = true;
        fixture.studio.selected_track = Some(1);
        let restore_sender = |fixture: &mut LocalFixture| {
            let sender = fixture._controller.live_midi_sender();
            *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender);
        };
        fixture.studio.sync_live_midi();
        restore_sender(&mut fixture);
        let node_a = Studio::track_midi_node(1).unwrap();
        let node_b = Studio::track_midi_node(2).unwrap();
        let targets = Arc::clone(&fixture.port_a.targets);
        targets.lock().unwrap()[1] = (node_a, 1);
        let base = live_clock_ns();
        assert!(
            fixture
                .port_a
                .route(
                    MidiInputEvent::ControlChange {
                        channel: 1,
                        controller: 11,
                        value: 0,
                    },
                    base,
                )
                .delivered
        );
        fixture.studio.project.tracks[1].armed = false;
        fixture.studio.selected_track = Some(2);
        fixture.studio.sync_live_midi();
        restore_sender(&mut fixture);
        targets.lock().unwrap()[1] = (node_b, 2);
        assert!(
            fixture
                .port_b
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 100,
                    },
                    base + 100_000_000,
                )
                .delivered
        );
        fixture.studio.capture_recent_midi(base + 500_000_000);
        let ClipKind::Midi(midi) = &fixture.studio.project.tracks[1].clips[0].kind else {
            panic!("expected armed copy")
        };
        let lane = midi
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
            .expect("armed copy CC11 lane");
        assert!(
            lane.points
                .iter()
                .any(|point| ControllerTarget::Cc(11).to_raw(point.value) == 127),
            "selection change lost CC11=127 restoration in armed copy: {:?}",
            lane.points
        );
    }

    #[test]
    fn channel_panic_records_rests_for_all_tracked_member_controllers() {
        for (controller, rest) in [(7u8, 100u16), (10, 64), (11, 127)] {
            let mut fixture = local_fixture();
            let base = live_clock_ns();
            let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
            take.mpe_enabled = true;
            fixture.studio.midi_take = Some(take);
            fixture.studio.playhead_frame = 0;
            let routed = fixture.port_a.route(
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller,
                    value: 0,
                },
                base,
            );
            assert!(routed.delivered);
            fixture.studio.apply_routed_midi(routed);
            fixture.studio.playhead_frame = 4_800;
            let panic = fixture
                .port_a
                .route(MidiInputEvent::AllNotesOff { channel: 1 }, base + 100_000);
            assert!(panic.delivered);
            fixture.studio.apply_routed_midi(panic);
            fixture.studio.playhead_frame = 9_600;
            fixture.studio.finish_midi_take();
            let ClipKind::Midi(midi) = &fixture.studio.project.tracks[0].clips[0].kind else {
                panic!("expected recorded clip")
            };
            let lane = midi
                .controllers
                .iter()
                .find(|lane| {
                    lane.target == ControllerTarget::Cc(controller) && lane.midi_channel == Some(1)
                })
                .unwrap_or_else(|| panic!("missing recorded member CC{controller} lane"));
            let reset_tick = fixture.studio.tick_at_frame(4_800);
            assert_eq!(
                ControllerTarget::Cc(controller).to_raw(lane.value_at(reset_tick).unwrap()),
                rest,
                "CC{controller} recorded panic rest: {:?}",
                lane.points
            );
        }
    }

    #[test]
    fn hardware_retry_does_not_silence_a_fresh_note_or_postpone_earlier_deadline() {
        let mut fixture = local_fixture();
        fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
            port: "Out A".into(),
            channel: 2,
            return_input: None,
            return_offset_ms: 0.0,
        });
        test_hardware_begin();
        let base = live_clock_ns();
        let on = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base,
        );
        assert!(on.delivered);
        fixture.studio.apply_routed_midi(on);
        let _ = test_hardware_take();
        test_hardware_begin();
        test_hardware_fail_port("Out A", true);
        let off = fixture.port_a.route(
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            base + 100_000_000,
        );
        assert!(off.delivered);
        fixture.studio.apply_routed_midi(off);
        assert!(fixture.studio.midi_pending_output_panics.contains("Out A"));
        test_hardware_fail_port("Out A", false);
        let _ = test_hardware_take();
        test_hardware_begin();
        // Output is restored but emergency retry has not run yet.
        let fresh = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            base + 200_000_000,
        );
        assert!(fresh.delivered);
        fixture.studio.apply_routed_midi(fresh);
        let sink = test_hardware_take();
        assert!(
            !sink
                .iter()
                .any(|(_, _, event)| { matches!(event, MidiInputEvent::NoteOn { note: 64, .. }) }),
            "fresh hardware note must wait until recovery completes: {sink:?}"
        );
        test_hardware_begin();
        fixture.studio.midi_output_panic_retry_at = None;
        fixture.studio.midi_retry_output_panics();
        let sink = test_hardware_take();
        assert!(
            sink.iter().any(|(port, _, event)| {
                port == "Out A" && matches!(event, MidiInputEvent::AllNotesOff { .. })
            }),
            "recovery must panic old obligations: {sink:?}"
        );
        assert!(
            !sink
                .iter()
                .any(|(_, _, event)| { matches!(event, MidiInputEvent::NoteOn { note: 64, .. }) }),
            "fresh note must not enter the retry panic snapshot: {sink:?}"
        );
        test_hardware_begin();
        let later = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 65,
                velocity: 100,
            },
            base + 300_000_000,
        );
        assert!(later.delivered);
        fixture.studio.apply_routed_midi(later);
        let sink = test_hardware_take();
        assert!(sink.iter().any(|(port, channel, event)| {
            port == "Out A"
                && *channel == 2
                && *event
                    == MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 65,
                        velocity: 100,
                    }
        }));

        let mut deadline_studio = Studio::with_sample_rate(48_000);
        deadline_studio.midi_schedule_output_panic("Out A");
        let first = deadline_studio.midi_output_panic_retry_at.unwrap();
        std::thread::sleep(std::time::Duration::from_millis(3));
        deadline_studio.midi_schedule_output_panic("Out B");
        assert_eq!(
            deadline_studio.midi_output_panic_retry_at,
            Some(first),
            "another port's later failure must not postpone the earlier retry"
        );
        deadline_studio.midi_output_panic_retry_at =
            Some(Instant::now() - Duration::from_millis(1));
        let overdue = deadline_studio.midi_output_panic_retry_at.unwrap();
        deadline_studio.midi_schedule_output_panic("Out C");
        assert_eq!(
            deadline_studio.midi_output_panic_retry_at,
            Some(overdue),
            "an already-overdue retry must remain immediately eligible"
        );
    }

    #[test]
    fn ordinary_transport_stop_and_pause_release_hardware_obligations() {
        for pause in [false, true] {
            let mut fixture = local_fixture();
            fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
                port: "Out A".into(),
                channel: 2,
                return_input: None,
                return_offset_ms: 0.0,
            });
            test_hardware_begin();
            let base = live_clock_ns();
            fixture.studio.playhead_frame = 0;
            assert!(fixture.port_a.route_ordered(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100,
                },
                base,
            ));
            fixture.studio.poll_midi_events();
            let sink = test_hardware_take();
            assert!(sink.iter().any(|(port, channel, event)| {
                port == "Out A"
                    && *channel == 2
                    && *event
                        == MidiInputEvent::NoteOn {
                            channel: 1,
                            note: 60,
                            velocity: 100,
                        }
            }));
            *fixture.studio.midi_live.sender.lock().unwrap() =
                Some(fixture._controller.live_midi_sender());
            assert!(fixture.port_a.route_ordered(
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
                base + 100_000_000,
            ));
            test_hardware_begin();
            if pause {
                fixture.studio.pause_playback();
            } else {
                fixture.studio.stop_playback();
            }
            let sink = test_hardware_take();
            assert!(
                sink.iter().any(|(port, channel, event)| {
                    port == "Out A"
                        && *channel == 2
                        && (*event
                            == MidiInputEvent::NoteOff {
                                channel: 1,
                                note: 60,
                            }
                            || matches!(event, MidiInputEvent::AllNotesOff { .. }))
                }),
                "pause={pause}: queued hardware release obligation was lost: {sink:?}"
            );
            assert!(fixture.studio.midi_external_held.is_empty());
            assert!(fixture.studio.midi_pending_output_panics.is_empty());
        }
    }

    #[test]
    fn recorded_sustain_releases_at_manual_and_recovery_panic_tick() {
        for manual in [false, true] {
            let mut fixture = local_fixture();
            let base = live_clock_ns();
            let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
            take.mpe_enabled = true;
            fixture.studio.midi_take = Some(take);
            fixture.studio.playhead_frame = 0;
            assert!(fixture.port_a.route_ordered(
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100,
                },
                base,
            ));
            fixture.studio.poll_midi_events();
            let sender = fixture._controller.live_midi_sender();
            *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender.clone());
            fixture.studio.playhead_frame = 4_800;
            assert!(fixture.port_a.route_ordered(
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 127,
                },
                base + 50_000_000,
            ));
            fixture.studio.poll_midi_events();
            *fixture.studio.midi_live.sender.lock().unwrap() = Some(sender.clone());
            fixture.studio.playhead_frame = 9_600;
            if manual {
                fixture.studio.midi_release_held_notes();
            } else {
                let mut filled = 0usize;
                while sender.send(TimedLiveMidi {
                    time_ns: 0,
                    node: 99,
                    channel: 0,
                    message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(0),
                    generation: 0,
                    delivery_id: 0,
                }) {
                    filled += 1;
                    assert!(filled <= daw_engine::LIVE_MIDI_CAPACITY);
                }
                assert!(fixture.port_a.route_ordered(
                    MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60,
                    },
                    base + 100_000_000,
                ));
                fixture.studio.poll_midi_events();
            }
            fixture.studio.playhead_frame = 19_200;
            fixture.studio.finish_midi_take();
            let ClipKind::Midi(midi) = &fixture.studio.project.tracks[0].clips[0].kind else {
                panic!("nope")
            };
            let lane = midi
                .controllers
                .iter()
                .find(|lane| {
                    lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1)
                })
                .expect("recorded member sustain lane");
            let sustain_tick = fixture.studio.tick_at_frame(4_800);
            let panic_tick = fixture.studio.tick_at_frame(9_600);
            assert_eq!(
                ControllerTarget::Cc(64).to_raw(lane.value_at(sustain_tick).unwrap()),
                127,
                "manual={manual}: sustain down must be recorded: {:?}",
                lane.points
            );
            assert_eq!(
                ControllerTarget::Cc(64).to_raw(lane.value_at(panic_tick - 1).unwrap()),
                127,
                "manual={manual}: sustain must hold until panic tick: {:?}",
                lane.points
            );
            assert_eq!(
                ControllerTarget::Cc(64).to_raw(lane.value_at(panic_tick).unwrap()),
                0,
                "manual={manual}: recorded pedal must release at panic/recovery tick: {:?}",
                lane.points
            );
        }
    }

    #[test]
    fn rejected_member_restore_publishes_nothing_and_next_owner_restores_explicit_rests() {
        use daw_engine::LIVE_MIDI_CAPACITY;
        let mut fixture = local_fixture();
        let node = Studio::track_midi_node(1).unwrap();
        let shared = fixture.studio.midi_live.clone();
        *shared.sender.lock().unwrap() = Some(fixture._controller.live_midi_sender());
        let targets = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        for channel in 1..16u8 {
            targets.lock().unwrap()[usize::from(channel)] = (node, 1);
        }
        let mut port_p = LiveMidiRouter::with_port(
            shared.clone(),
            "Port P".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_q = LiveMidiRouter::with_port(
            shared.clone(),
            "Port Q".into(),
            Arc::clone(&targets),
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_r = LiveMidiRouter::with_port(
            shared,
            "Port R".into(),
            targets,
            Arc::new(AtomicBool::new(true)),
        );
        let base = live_clock_ns();
        assert!(
            port_p
                .route(
                    MidiInputEvent::ControlChange {
                        channel: 1,
                        controller: 7,
                        value: 0,
                    },
                    base + 10_000_000,
                )
                .delivered
        );
        assert!(
            port_p
                .route(
                    MidiInputEvent::ControlChange {
                        channel: 1,
                        controller: 10,
                        value: 0,
                    },
                    base + 20_000_000,
                )
                .delivered
        );
        process_local_at(&mut fixture, base + 100_000_000);
        assert!(
            port_q
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 100,
                    },
                    base + 120_000_000,
                )
                .delivered
        );
        process_local_at(&mut fixture, base + 200_000_000);
        let sender = fixture._controller.live_midi_sender();
        for _ in 0..(LIVE_MIDI_CAPACITY - 4) {
            assert!(sender.send(TimedLiveMidi {
                time_ns: base + 250_000_000,
                node: 99,
                channel: 0,
                message: daw_engine::live_plugin::LiveMidiMessage::NoteOff(0),
                generation: 0,
                delivery_id: 0,
            }));
        }
        // P moves to member 2: 3 expression restores, CC7, CC10 and CC11 need
        // six slots, and four are free.
        let rejected = port_p.route(
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 11,
                value: 100,
            },
            base + 260_000_000,
        );
        assert!(
            !rejected.delivered,
            "the whole restoration must be rejected in this setup"
        );
        process_local_at(&mut fixture, base + 400_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        assert!(
            log.iter().all(|&(channel, ..)| channel != 2),
            "no part of the rejected restoration may reach member 2: {log:?}"
        );
        fixture.messages.lock().unwrap().clear();
        assert!(
            port_r
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 64,
                        velocity: 100,
                    },
                    base + 500_000_000,
                )
                .delivered
        );
        process_local_at(&mut fixture, base + 600_000_000);
        let log = fixture.messages.lock().unwrap().clone();
        let restore = log
            .iter()
            .position(|event| *event == (2, 0xB0, 7, 100))
            .expect("next owner on member 2 must receive CC7=100: {log:?}");
        let note = log
            .iter()
            .position(|event| *event == (2, 0x90, 64, 100))
            .expect("next owner note");
        assert!(restore < note, "{log:?}");
    }

    fn leave_free_ring_slots(sender: &LiveMidiSender, free: usize) {
        let filler = TimedLiveMidi {
            time_ns: 0,
            node: 99,
            channel: 0,
            message: daw_engine::live_plugin::LiveMidiMessage::PitchBend(8_192),
            generation: 0,
            delivery_id: 0,
        };
        // The tests start with an empty ring.
        for _ in free..daw_engine::LIVE_MIDI_CAPACITY {
            assert!(sender.send(filler));
        }
    }

    #[test]
    fn retrigger_and_restore_need_exactly_their_own_ring_slots() {
        // An unbound member retrigger has 1 release, 3 expression restores,
        // CC7 and the onset; without MPE it is a release and an onset.
        for (mpe, needed) in [(false, 2), (true, 6)] {
            for free in [needed - 1, needed] {
                let mut fixture = local_fixture();
                let shared = fixture.studio.midi_live.clone();
                shared.mpe_recording.store(mpe, Ordering::Release);
                let node = Studio::track_midi_node(1).unwrap();
                let base = live_clock_ns();
                let note = MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100,
                };
                if mpe {
                    let volume = MidiInputEvent::ControlChange {
                        channel: 1,
                        controller: 7,
                        value: 20,
                    };
                    assert!(fixture.port_a.route(volume, base).delivered);
                }
                assert!(fixture.port_a.route(note, base).delivered);
                shared
                    .member_channels
                    .lock()
                    .unwrap()
                    .invalidate_destination_controllers(node, 1);
                process_local_at(&mut fixture, base);
                process_local_at(&mut fixture, base + 10_666_667);
                fixture.messages.lock().unwrap().clear();
                let _ = shared.take_failed_destinations();
                shared.clear_ordered_routes(None);

                let sender = fixture._controller.live_midi_sender();
                leave_free_ring_slots(&sender, free);
                let fits = free == needed;
                assert_eq!(fixture.port_a.route_len(note), needed, "mpe={mpe}");
                assert!(fixture.port_a.route_ordered(note, base + 11_000_000));
                let notices = shared.take_ordered_notices(16);
                let restores = notices
                    .iter()
                    .filter(|notice| matches!(notice, OrderedNotice::Restore(_)))
                    .count();
                assert_eq!(restores, if fits && mpe { 4 } else { 0 });
                assert!(matches!(
                    notices.last(),
                    Some(OrderedNotice::Routed(queued)) if queued.routed.delivered == fits
                ));
                assert_eq!(
                    shared.take_failed_destinations(),
                    if fits { vec![] } else { vec![node] },
                    "mpe={mpe}: a lost release must request recovery"
                );
                process_local_at(&mut fixture, base + 21_333_334);
                process_local_at(&mut fixture, base + 32_000_001);
                let log = fixture.messages.lock().unwrap().clone();
                for command in [0x80, 0x90] {
                    assert_eq!(
                        log.iter().filter(|event| event.1 == command).count(),
                        usize::from(fits),
                        "mpe={mpe} free={free}: {log:?}"
                    );
                }
                assert!(fits || log.is_empty(), "mpe={mpe}: {log:?}");
            }
        }
    }

    #[test]
    fn route_len_matches_every_published_route() {
        for mpe in [false, true] {
            let mut fixture = local_fixture();
            let shared = fixture.studio.midi_live.clone();
            shared.mpe_recording.store(mpe, Ordering::Release);
            let mut time = live_clock_ns();
            let on = |note| MidiInputEvent::NoteOn {
                channel: 1,
                note,
                velocity: 100,
            };
            let control = |controller, value| MidiInputEvent::ControlChange {
                channel: 1,
                controller,
                value,
            };
            for event in [
                on(60),
                on(60),
                on(64),
                MidiInputEvent::PolyPressure {
                    channel: 1,
                    note: 60,
                    value: 9,
                },
                control(7, 20),
                control(74, 90),
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 127,
                },
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 100,
                },
                control(121, 0),
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 0,
                },
                control(10, 5),
                MidiInputEvent::AllNotesOff { channel: 1 },
                MidiInputEvent::PitchBend {
                    channel: 1,
                    value: 9_000,
                },
                MidiInputEvent::ChannelPressure {
                    channel: 1,
                    value: 33,
                },
                control(121, 0),
                MidiInputEvent::AllNotesOff { channel: 1 },
                MidiInputEvent::ProgramChange {
                    channel: 1,
                    program: 3,
                },
            ] {
                time += 1_000;
                let expected = fixture.port_a.route_len(event);
                let sender = shared.sender.lock().unwrap().clone().unwrap();
                let free = |sender: &LiveMidiSender| {
                    (0..=daw_engine::LIVE_MIDI_CAPACITY)
                        .rev()
                        .find(|&len| sender.reserve_group(len).is_some())
                        .unwrap()
                };
                let before = free(&sender);
                let _ = fixture.port_a.route(event, time);
                assert_eq!(before - free(&sender), expected, "mpe={mpe}: {event:?}");
            }
        }
    }

    #[test]
    fn callback_rejects_a_member_retrigger_with_its_restores_as_one_delivery() {
        let mut fixture = local_fixture();
        let node = Studio::track_midi_node(1).unwrap();
        let base = live_clock_ns();
        let note = MidiInputEvent::NoteOn {
            channel: 1,
            note: 60,
            velocity: 100,
        };
        assert!(fixture.port_a.route(note, base).delivered);
        process_local_at(&mut fixture, base);
        process_local_at(&mut fixture, base + 10_666_667);
        // A queued note on this node: failing closed discards it and frees
        // its slot in the middle of the rejected retrigger.
        let other = MidiInputEvent::NoteOn {
            channel: 2,
            note: 67,
            velocity: 100,
        };
        let queued = fixture.port_b.route(other, base + 1_000_000_000);
        assert!(queued.delivered);
        process_local_at(&mut fixture, base + 21_333_334);
        for _ in 0..daw_engine::engine::MAX_PENDING_COMMANDS - 4 {
            fixture
                ._controller
                .schedule(daw_engine::ScheduledCommand {
                    at_engine_frame: 1_000_000,
                    command: daw_engine::EngineCommand::ResetClipMeters,
                })
                .unwrap();
        }
        process_local_at(&mut fixture, base + 32_000_001);
        fixture.messages.lock().unwrap().clear();
        fixture
            .studio
            .midi_live
            .member_channels
            .lock()
            .unwrap()
            .invalidate_destination_controllers(node, 1);
        let routed = fixture.port_a.route(note, base + 1_000_000_001);
        assert!(routed.delivered, "the live ring has room");
        // Past the one-second mark, where an admitted onset would play.
        for block in 4..110 {
            process_local_at(&mut fixture, base + block * 10_666_667);
        }
        let registry = fixture._controller.live_midi_sender().delivery_rejections();
        assert!(registry.is_rejected(routed.delivery_id));
        assert!(registry.is_rejected(queued.delivery_id));
        let log = fixture.messages.lock().unwrap().clone();
        assert!(
            log.iter().all(|&(_, command, ..)| command != 0x90),
            "a rejected onset must not sound: {log:?}"
        );
    }

    #[test]
    fn rejected_cross_track_retrigger_still_releases_original_hardware_output() {
        let mut fixture = local_fixture();
        let node_a = Studio::track_midi_node(1).unwrap();
        fixture
            .studio
            .project
            .tracks
            .push(Track::new(2, "B", TrackKind::Midi));
        let node_b = Studio::track_midi_node(2).unwrap();
        fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
            port: "Out A".into(),
            channel: 2,
            return_input: None,
            return_offset_ms: 0.0,
        });
        fixture.studio.project.tracks[1].midi_out = Some(MidiOutRoute {
            port: "Out B".into(),
            channel: 5,
            return_input: None,
            return_offset_ms: 0.0,
        });
        test_hardware_begin();
        let targets = Arc::clone(&fixture.port_a.targets);
        for channel in 1..16u8 {
            targets.lock().unwrap()[usize::from(channel)] = (node_a, 1);
        }
        let base = live_clock_ns();
        let first = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base,
        );
        assert!(first.delivered);
        fixture.studio.apply_routed_midi(first);
        let _ = test_hardware_take();
        test_hardware_begin();
        for channel in 1..16u8 {
            targets.lock().unwrap()[usize::from(channel)] = (node_b, 2);
        }
        for channel in 1..16u8 {
            let reserve = fixture.port_b.route(
                MidiInputEvent::NoteOn {
                    channel,
                    note: 70 + channel,
                    velocity: 90,
                },
                base + 100_000_000,
            );
            assert!(reserve.delivered, "reserve member channel {channel}");
        }
        targets.lock().unwrap()[1] = (node_b, 2);
        let rejected = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base + 200_000_000,
        );
        assert!(!rejected.delivered);
        assert_eq!(rejected.node, None);
        fixture.studio.apply_routed_midi(rejected);
        let sink = test_hardware_take();
        assert!(
            sink.iter().any(|(port, channel, event)| {
                port == "Out A"
                    && *channel == 2
                    && *event
                        == MidiInputEvent::NoteOff {
                            channel: 1,
                            note: 60,
                        }
            }),
            "rejected replacement must still release the old hardware voice: {sink:?}"
        );
        assert!(sink.iter().all(|(port, _, event)| {
            !(port == "Out B" && matches!(event, MidiInputEvent::NoteOn { .. }))
        }));
        assert!(fixture.studio.midi_external_held.is_empty());
    }

    #[test]
    fn retrospective_sustain_is_isolated_from_another_ports_release() {
        let mut fixture = local_fixture();
        fixture
            .studio
            .project
            .tracks
            .push(Track::new(2, "B", TrackKind::Midi));
        let node_a = Studio::track_midi_node(1).unwrap();
        let node_b = Studio::track_midi_node(2).unwrap();
        let shared = fixture.studio.midi_live.clone();
        let targets_a = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        let targets_b = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        for channel in 1..16u8 {
            targets_a.lock().unwrap()[usize::from(channel)] = (node_a, 1);
            targets_b.lock().unwrap()[usize::from(channel)] = (node_b, 2);
        }
        let mut port_p = LiveMidiRouter::with_port(
            shared.clone(),
            "Port P".into(),
            targets_a,
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_q = LiveMidiRouter::with_port(
            shared,
            "Port Q".into(),
            targets_b,
            Arc::new(AtomicBool::new(true)),
        );
        let base = live_clock_ns();
        fixture.studio.selected_track = Some(1);
        fixture.studio.sync_live_midi();
        *fixture.studio.midi_live.sender.lock().unwrap() =
            Some(fixture._controller.live_midi_sender());
        assert!(
            port_p
                .route(
                    MidiInputEvent::Sustain {
                        channel: 1,
                        value: 127,
                    },
                    base,
                )
                .delivered
        );
        fixture.studio.selected_track = Some(2);
        fixture.studio.sync_live_midi();
        *fixture.studio.midi_live.sender.lock().unwrap() =
            Some(fixture._controller.live_midi_sender());
        assert!(
            port_q
                .route(
                    MidiInputEvent::Sustain {
                        channel: 1,
                        value: 127,
                    },
                    base + 100_000_000,
                )
                .delivered
        );
        assert!(
            port_p
                .route(
                    MidiInputEvent::Sustain {
                        channel: 1,
                        value: 0,
                    },
                    base + 200_000_000,
                )
                .delivered
        );
        fixture.studio.capture_recent_midi(base + 400_000_000);
        let ClipKind::Midi(midi) = &fixture.studio.project.tracks[1].clips[0].kind else {
            panic!("expected captured B clip")
        };
        let lane = midi
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(64) && lane.midi_channel == Some(1))
            .expect("B sustain lane");
        assert!(
            lane.points
                .iter()
                .all(|point| ControllerTarget::Cc(64).to_raw(point.value) >= 64),
            "P's release contaminated B's sustain lane: {:?}",
            lane.points
        );
    }

    #[test]
    fn armed_copy_change_forces_retained_binding_restoration() {
        let mut fixture = local_fixture();
        fixture
            .studio
            .project
            .tracks
            .push(Track::new(2, "B", TrackKind::Midi));
        let node_a = Studio::track_midi_node(1).unwrap();
        let node_b = Studio::track_midi_node(2).unwrap();
        let shared = fixture.studio.midi_live.clone();
        let targets_a = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        let targets_b = Arc::new(Mutex::new([(NO_MIDI_NODE, 0u64); 16]));
        for channel in 1..16u8 {
            targets_a.lock().unwrap()[usize::from(channel)] = (node_a, 1);
            targets_b.lock().unwrap()[usize::from(channel)] = (node_b, 2);
        }
        let mut port_p = LiveMidiRouter::with_port(
            shared.clone(),
            "Port P".into(),
            targets_a,
            Arc::new(AtomicBool::new(true)),
        );
        let mut port_q = LiveMidiRouter::with_port(
            shared,
            "Port Q".into(),
            targets_b,
            Arc::new(AtomicBool::new(true)),
        );
        let base = live_clock_ns();
        fixture.studio.selected_track = Some(2);
        fixture.studio.sync_live_midi();
        *fixture.studio.midi_live.sender.lock().unwrap() =
            Some(fixture._controller.live_midi_sender());
        assert!(
            port_q
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 60,
                        velocity: 90,
                    },
                    base,
                )
                .delivered
        );
        assert!(
            port_q
                .route(
                    MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60,
                    },
                    base + 10_000_000,
                )
                .delivered
        );
        fixture.studio.project.tracks[1].armed = true;
        fixture.studio.selected_track = Some(1);
        fixture.studio.sync_live_midi();
        *fixture.studio.midi_live.sender.lock().unwrap() =
            Some(fixture._controller.live_midi_sender());
        assert!(
            port_p
                .route(
                    MidiInputEvent::ControlChange {
                        channel: 1,
                        controller: 11,
                        value: 0,
                    },
                    base + 100_000_000,
                )
                .delivered
        );
        fixture.studio.project.tracks[1].armed = false;
        fixture.studio.selected_track = Some(2);
        fixture.studio.sync_live_midi();
        *fixture.studio.midi_live.sender.lock().unwrap() =
            Some(fixture._controller.live_midi_sender());
        assert!(
            port_q
                .route(
                    MidiInputEvent::NoteOn {
                        channel: 1,
                        note: 64,
                        velocity: 100,
                    },
                    base + 200_000_000,
                )
                .delivered
        );
        fixture.studio.capture_recent_midi(base + 400_000_000);
        let ClipKind::Midi(midi) = &fixture.studio.project.tracks[1].clips[0].kind else {
            panic!("expected armed copy")
        };
        let lane = midi
            .controllers
            .iter()
            .find(|lane| lane.target == ControllerTarget::Cc(11) && lane.midi_channel == Some(1))
            .expect("armed copy CC11 lane");
        let raws: Vec<u16> = lane
            .points
            .iter()
            .map(|point| ControllerTarget::Cc(11).to_raw(point.value))
            .collect();
        assert!(
            raws.contains(&0) && raws.contains(&127),
            "armed copy must contain mirrored CC11=0 and returning-owner CC11=127: {raws:?}"
        );
        let note = midi.notes.iter().find(|note| note.pitch == 64).unwrap();
        assert_eq!(
            ControllerTarget::Cc(11).to_raw(
                lane.value_at(note.start.ticks())
                    .expect("CC11 at returning note")
            ),
            127,
            "returning owner's CC11=127 restoration must precede its note: {raws:?}"
        );
    }

    #[test]
    fn cc121_recording_preserves_cc7_and_cc10_while_panic_resets_them() {
        for panic_control in [false, true] {
            let mut fixture = local_fixture();
            let base = live_clock_ns();
            let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
            take.mpe_enabled = true;
            fixture.studio.midi_take = Some(take);
            let apply =
                |fixture: &mut LocalFixture, event: MidiInputEvent, time: u64, frame: u64| {
                    let routed = fixture.port_a.route(event, time);
                    assert!(routed.delivered, "{event:?}");
                    fixture.studio.playhead_frame = frame;
                    fixture.studio.apply_routed_midi(routed);
                };
            apply(
                &mut fixture,
                MidiInputEvent::NoteOn {
                    channel: 1,
                    note: 60,
                    velocity: 100,
                },
                base,
                0,
            );
            apply(
                &mut fixture,
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 7,
                    value: 0,
                },
                base + 10_000_000,
                2_400,
            );
            apply(
                &mut fixture,
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 10,
                    value: 20,
                },
                base + 20_000_000,
                4_800,
            );
            if panic_control {
                apply(
                    &mut fixture,
                    MidiInputEvent::AllNotesOff { channel: 1 },
                    base + 30_000_000,
                    7_200,
                );
            } else {
                apply(
                    &mut fixture,
                    MidiInputEvent::ControlChange {
                        channel: 1,
                        controller: 121,
                        value: 0,
                    },
                    base + 30_000_000,
                    7_200,
                );
                apply(
                    &mut fixture,
                    MidiInputEvent::NoteOff {
                        channel: 1,
                        note: 60,
                    },
                    base + 40_000_000,
                    9_600,
                );
            }
            process_local_at(&mut fixture, base + 100_000_000);
            let log = fixture.messages.lock().unwrap().clone();
            if !panic_control {
                assert!(!log.contains(&(1, 0xB0, 7, 100)), "{log:?}");
                assert!(!log.contains(&(1, 0xB0, 10, 64)), "{log:?}");
            }
            fixture.studio.playhead_frame = 12_000;
            fixture.studio.finish_midi_take();
            let ClipKind::Midi(midi) = &fixture.studio.project.tracks[0].clips[0].kind else {
                panic!("expected recorded clip")
            };
            let lane_raw = |target: ControllerTarget| {
                midi.controllers
                    .iter()
                    .find(|lane| lane.target == target && lane.midi_channel == Some(1))
                    .and_then(|lane| lane.points.last())
                    .map(|point| target.to_raw(point.value))
                    .unwrap_or_else(|| panic!("missing recorded {target:?}"))
            };
            if panic_control {
                assert_eq!(lane_raw(ControllerTarget::Cc(7)), 100);
                assert_eq!(lane_raw(ControllerTarget::Cc(10)), 64);
            } else {
                assert_eq!(lane_raw(ControllerTarget::Cc(7)), 0);
                assert_eq!(lane_raw(ControllerTarget::Cc(10)), 20);
            }
            let mut capture = Studio::with_sample_rate(48_000);
            capture.project = Project::new("CC121 capture", Tempo::from_bpm(120.0).unwrap());
            capture
                .project
                .tracks
                .push(Track::new(1, "Keys", TrackKind::Midi));
            capture.selected_track = Some(1);
            capture.midi_mpe_recording = true;
            capture.next_id = 10;
            capture.sync_live_midi();
            capture.midi_live = fixture.studio.midi_live.clone();
            capture.capture_recent_midi(base + 150_000_000);
            let ClipKind::Midi(captured) = &capture.project.tracks[0].clips[0].kind else {
                panic!("expected retrospective clip")
            };
            let captured_raw = |target: ControllerTarget| {
                captured
                    .controllers
                    .iter()
                    .find(|lane| lane.target == target && lane.midi_channel == Some(1))
                    .and_then(|lane| lane.points.last())
                    .map(|point| target.to_raw(point.value))
                    .unwrap_or_else(|| panic!("missing retrospective {target:?}"))
            };
            if panic_control {
                assert_eq!(captured_raw(ControllerTarget::Cc(7)), 100);
                assert_eq!(captured_raw(ControllerTarget::Cc(10)), 64);
            } else {
                assert_eq!(captured_raw(ControllerTarget::Cc(7)), 0);
                assert_eq!(captured_raw(ControllerTarget::Cc(10)), 20);
            }
        }
    }

    #[test]
    fn callback_pending_rejection_invalidates_history_and_active_take() {
        use daw_engine::EngineCommand;
        use daw_engine::engine::MAX_PENDING_COMMANDS;
        let mut fixture = local_fixture();
        let node = Studio::track_midi_node(1).unwrap();
        let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        let base = live_clock_ns();
        fixture
            ._controller
            .immediate(EngineCommand::SetMonitoring(true))
            .unwrap();
        // An independently accepted note must survive the rejection rollback.
        // Let it execute before filling the pending store, which the callback
        // drains before the live ring.
        for event in [
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 48,
                velocity: 90,
            },
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 48,
            },
        ] {
            let routed = fixture.port_a.route(event, base + 1_000_000);
            assert!(routed.delivered, "{event:?}");
            fixture.studio.apply_routed_midi(routed);
        }
        assert_eq!(fixture.studio.midi_take.as_ref().unwrap().notes.len(), 1);
        process_local_at(&mut fixture, base + 20_000_000);
        let accepted = fixture.messages.lock().unwrap().clone();
        assert!(
            accepted
                .iter()
                .any(|&(_, cmd, pitch, _)| cmd == 0x90 && pitch == 48)
        );
        assert!(
            accepted
                .iter()
                .any(|&(_, cmd, pitch, _)| cmd == 0x80 && pitch == 48)
        );
        for _ in 0..MAX_PENDING_COMMANDS {
            fixture
                ._controller
                .schedule(daw_engine::ScheduledCommand {
                    at_engine_frame: 1_000_000,
                    command: EngineCommand::ResetClipMeters,
                })
                .unwrap();
        }
        process_local_at(&mut fixture, base + 40_000_000);
        let routed_time = base + 45_000_000;
        for event in [
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
        ] {
            assert!(fixture.port_a.route_ordered(event, routed_time));
        }
        fixture.studio.playhead_frame = 0;
        fixture.studio.poll_midi_events();
        assert!(
            fixture
                .studio
                .midi_take
                .as_ref()
                .unwrap()
                .notes
                .iter()
                .any(|note| note.pitch == 60),
            "optimistic UI mirror should have completed the rejected pair"
        );
        let before = fixture
            .studio
            .midi_live
            .capture
            .lock()
            .unwrap()
            .history
            .for_node(node, routed_time + 1_000_000);
        assert!(before.iter().any(|event| {
            matches!(
                event.message,
                daw_engine::live_plugin::LiveMidiMessage::NoteOn(60, 100)
            )
        }));
        process_local_at(&mut fixture, base + 65_000_000);
        let after = fixture
            .studio
            .midi_live
            .capture
            .lock()
            .unwrap()
            .history
            .for_node(node, base + 75_000_000);
        assert!(after.iter().any(|event| matches!(
            event.message,
            daw_engine::live_plugin::LiveMidiMessage::NoteOn(48, 90)
        )));
        assert!(
            !after.iter().any(|event| {
                matches!(
                    event.message,
                    daw_engine::live_plugin::LiveMidiMessage::NoteOn(60, 100)
                )
            }),
            "callback-side rejected note must leave retrospective history: {after:?}"
        );
        fixture.studio.playhead_frame = 4_800;
        fixture.studio.poll_midi_events();
        assert!(
            !fixture
                .studio
                .midi_take
                .as_ref()
                .unwrap()
                .holds_port_note("Port A", 1, 60,),
            "callback-side rejection must roll back active-take mirror"
        );
        assert!(fixture.studio.midi_take.as_ref().unwrap().held.is_empty());
        let (_, clip, _) = fixture.studio.midi_take.take().unwrap().finish(24_000);
        let pitches: Vec<u8> = clip.notes.iter().map(|note| note.pitch).collect();
        assert_eq!(
            pitches,
            vec![48],
            "rollback must keep the independent note and remove only the rejected pair"
        );
    }

    #[test]
    fn no_driver_recovery_retires_engine_obligations_once_and_keeps_fresh_input() {
        let mut fixture = local_fixture();
        let node = Studio::track_midi_node(1).unwrap();
        let base = live_clock_ns();
        let mut take = MidiTake::new(1, 0, 48_000, fixture.studio.project.tempo_map.clone());
        take.mpe_enabled = true;
        fixture.studio.midi_take = Some(take);
        fixture.studio.midi_pending_panics.insert(node);
        fixture.studio.midi_panics_sent.insert(node, 42);
        fixture.studio.midi_pending_barrier = Some(7);
        test_hardware_begin();
        test_hardware_fail_port("Out A", true);
        fixture
            .studio
            .midi_pending_output_panics
            .insert("Out A".into());
        fixture.studio.midi_output_panic_retry_at =
            Some(Instant::now() + Duration::from_secs(3600));
        fixture.studio.poll_midi_events();
        assert!(fixture.studio.midi_pending_panics.is_empty());
        assert!(fixture.studio.midi_panics_sent.is_empty());
        assert!(fixture.studio.midi_pending_barrier.is_none());
        assert!(
            fixture.studio.midi_pending_output_panics.contains("Out A"),
            "independent output retry must survive engine obligation retirement"
        );
        let panic_count = |fixture: &LocalFixture| {
            fixture
                .studio
                .midi_live
                .capture
                .lock()
                .unwrap()
                .history
                .for_node(node, base + 500_000_000)
                .into_iter()
                .filter(|event| event.message == daw_engine::live_plugin::LiveMidiMessage::Panic)
                .count()
        };
        let first_panics = panic_count(&fixture);
        assert_eq!(first_panics, 1, "one cleanup panic expected");
        *fixture.studio.midi_live.sender.lock().unwrap() =
            Some(fixture._controller.live_midi_sender());
        assert!(fixture.port_a.route_ordered(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 64,
                velocity: 100,
            },
            base + 100_000_000,
        ));
        fixture.studio.playhead_frame = 4_800;
        fixture.studio.poll_midi_events();
        assert!(
            fixture
                .studio
                .midi_take
                .as_ref()
                .unwrap()
                .holds_port_note("Port A", 1, 64,),
            "second poll must retain fresh routed activity"
        );
        assert_eq!(
            panic_count(&fixture),
            first_panics,
            "no-driver cleanup must not add another synthetic panic on later polls"
        );
        test_hardware_fail_port("Out A", false);
        fixture.studio.midi_output_panic_retry_at = None;
        fixture.studio.midi_retry_output_panics();
        assert!(fixture.studio.midi_pending_output_panics.is_empty());
    }

    #[test]
    fn project_replacement_stop_keeps_monitor_quiet_and_retires_hardware_voice() {
        let mut fixture = local_fixture();
        fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
            port: "Out A".into(),
            channel: 2,
            return_input: None,
            return_offset_ms: 0.0,
        });
        TEST_FORCE_MIDI_CONNECTION.with(|forced| forced.set(true));
        test_hardware_begin();
        let base = live_clock_ns();
        let on = fixture.port_a.route(
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            },
            base,
        );
        assert!(on.delivered);
        fixture.studio.apply_routed_midi(on);
        assert!(!fixture.studio.midi_external_held.is_empty());
        let _ = test_hardware_take();
        test_hardware_begin();
        let compiles = fixture.studio.graph_compiles;
        fixture.studio.stop_playback_inner(false);
        assert_eq!(
            fixture.studio.graph_compiles, compiles,
            "project replacement rebuilt the outgoing monitor"
        );
        let sink = test_hardware_take();
        assert!(
            sink.iter().any(|(port, _, event)| {
                port == "Out A"
                    && matches!(
                        event,
                        MidiInputEvent::AllNotesOff { .. }
                            | MidiInputEvent::Sustain { value: 0, .. }
                    )
            }),
            "project replacement left an external voice hanging: {sink:?}"
        );
        assert!(fixture.studio.midi_external_held.is_empty());
        assert!(fixture.studio.midi_pending_output_panics.is_empty());
        TEST_FORCE_MIDI_CONNECTION.with(|forced| forced.set(false));
    }

    #[test]
    fn rejected_release_events_still_release_hardware() {
        for kind in ["note_off", "sustain_up", "panic"] {
            check_hardware_release(kind, false, false);
            check_hardware_release(kind, true, false);
            check_hardware_release(kind, true, true);
        }
    }

    fn route_take_test_event(
        fixture: &mut LocalFixture,
        event: MidiInputEvent,
        time_ns: u64,
        frame: u64,
    ) -> u64 {
        fixture.studio.playhead_frame = frame;
        let routed = fixture.port_a.route(event, time_ns);
        assert!(routed.delivered, "{event:?} must reach the live ring");
        let id = routed.delivery_id;
        fixture.studio.apply_routed_midi(routed);
        id
    }

    fn controller_take_fixture() -> LocalFixture {
        let mut fixture = local_fixture();
        fixture.studio.midi_mpe_recording = false;
        fixture.studio.sync_live_midi();
        *fixture.studio.midi_live.sender.lock().unwrap() =
            Some(fixture._controller.live_midi_sender());
        fixture.studio.midi_take = Some(MidiTake::new(
            1,
            0,
            48_000,
            fixture.studio.project.tempo_map.clone(),
        ));
        fixture
    }

    fn saturate_next_take_callback(fixture: &mut LocalFixture) {
        for _ in 0..daw_engine::engine::MAX_PENDING_COMMANDS {
            fixture
                ._controller
                .schedule(daw_engine::ScheduledCommand {
                    // The fixture renders 512 frames per callback. The first
                    // callback has already run, so these commands fill the store
                    // during admission and execute at the start of the second.
                    at_engine_frame: 512,
                    command: daw_engine::EngineCommand::ResetClipMeters,
                })
                .unwrap();
        }
    }

    fn test_control(value: u8) -> MidiInputEvent {
        MidiInputEvent::ControlChange {
            channel: 1,
            controller: 11,
            value,
        }
    }

    // Check the next accepted attack before the UI has had a chance to poll
    // the callback's rejection queue. The retired port must not leak its
    // expression, and a node silence must restore the other member as well.
    fn check_next_member_after_rejection(lost_release: bool) {
        let mut fixture = local_fixture();
        let base = live_clock_ns();
        let note = |channel, note| MidiInputEvent::NoteOn {
            channel,
            note,
            velocity: 100,
        };
        let off = |channel, note| MidiInputEvent::NoteOff { channel, note };
        let take = fixture.studio.initial_midi_take(1, 0, None);
        fixture.studio.midi_take = Some(take);
        for event in [
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 13_000,
            },
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 80,
            },
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 111,
            },
            test_control(55),
            note(1, 60),
            if lost_release {
                note(2, 61)
            } else {
                off(1, 60)
            },
        ] {
            route_take_test_event(&mut fixture, event, base, 0);
        }
        process_local_at(&mut fixture, base + 20_000_000);
        saturate_next_take_callback(&mut fixture);
        let dropped = if lost_release {
            fixture.port_a.route(off(2, 61), base + 30_000_000)
        } else {
            fixture.port_b.route(note(1, 62), base + 30_000_000)
        };
        assert!(dropped.delivered);
        let rejected_id = dropped.delivery_id;
        fixture.studio.playhead_frame = 960;
        fixture.studio.apply_routed_midi(dropped);
        process_local_at(&mut fixture, base + 50_000_000);
        fixture.messages.lock().unwrap().clear();
        let (port, expected) = if lost_release {
            (&mut fixture.port_a, (13_000u16, 80, 111, 55))
        } else {
            (&mut fixture.port_b, (8_192u16, 0, 64, 127))
        };
        let accepted = port.route(note(1, 64), base + 60_000_000);
        let owner = Arc::clone(&accepted.port);
        assert!(accepted.delivered);
        let accepted_id = accepted.delivery_id;
        fixture.studio.playhead_frame = 1_440;
        fixture.studio.apply_routed_midi(accepted);
        process_local_at(&mut fixture, base + 80_000_000);
        let registry = fixture._controller.live_midi_sender().delivery_rejections();
        assert!(registry.is_rejected(rejected_id));
        assert!(!registry.is_rejected(accepted_id));
        let log = fixture.messages.lock().unwrap().clone();
        let attack = log
            .iter()
            .position(|event| *event == (1, 0x90, 64, 100))
            .unwrap_or_else(|| panic!("no accepted note: {log:?}"));
        let (pitch, pressure, timbre, cc) = expected;
        for event in [
            (1, 0xE0, (pitch & 127) as u8, (pitch >> 7) as u8),
            (1, 0xD0, pressure, 0),
            (1, 0xB0, 74, timbre),
            (1, 0xB0, 11, cc),
        ] {
            assert!(
                log[..attack].contains(&event),
                "missing {event:?} before attack: {log:?}"
            );
        }
        fixture.studio.rollback_rejected_deliveries();
        let _ = fixture.studio.midi_take.take().unwrap().finish(2400);
        let next = fixture.studio.initial_midi_take(1, 2400, None);
        assert_eq!(
            next.port_states
                .get(&(1, owner))
                .copied()
                .unwrap_or((8192, 0, 64)),
            (pitch, pressure, timbre)
        );
    }

    #[test]
    fn rejected_member_restore_is_replayed_before_next_accepted_note() {
        check_next_member_after_rejection(false);
    }

    #[test]
    fn rejected_release_restores_other_member_before_next_accepted_note() {
        check_next_member_after_rejection(true);
    }

    #[test]
    fn rejected_member_edits_cannot_return_on_rebind_or_handover() {
        for handover in [false, true] {
            let mut fixture = local_fixture();
            let base = live_clock_ns();
            let pitch = |value| MidiInputEvent::PitchBend { channel: 1, value };
            let pressure = |value| MidiInputEvent::ChannelPressure { channel: 1, value };
            let timbre = |value| MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value,
            };
            for event in [pitch(9000), pressure(35), timbre(68), test_control(47)] {
                route_take_test_event(&mut fixture, event, base, 0);
            }
            process_local_at(&mut fixture, base + 20_000_000);
            saturate_next_take_callback(&mut fixture);
            let mut drops = Vec::new();
            for event in [
                pitch(12000),
                pitch(11000),
                pressure(96),
                timbre(72),
                test_control(127),
            ] {
                drops.push(route_take_test_event(
                    &mut fixture,
                    event,
                    base + 30_000_000,
                    0,
                ));
            }
            process_local_at(&mut fixture, base + 50_000_000);
            let registry = fixture._controller.live_midi_sender().delivery_rejections();
            assert!(drops.iter().all(|id| registry.is_rejected(*id)));
            if handover {
                fixture.studio.midi_reset_routing_preserving_expression();
            } else {
                // A competing input temporarily owns the same member.
                let routed = fixture.port_b.route(pitch(8100), base + 60_000_000);
                assert!(routed.delivered);
                process_local_at(&mut fixture, base + 80_000_000);
            }
            fixture.messages.lock().unwrap().clear();
            let on = MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            };
            let id = route_take_test_event(&mut fixture, on, base + 90_000_000, 0);
            process_local_at(&mut fixture, base + 110_000_000);
            assert!(!registry.is_rejected(id));
            let log = fixture.messages.lock().unwrap().clone();
            let attack = log
                .iter()
                .position(|event| *event == (1, 0x90, 60, 100))
                .unwrap_or_else(|| panic!("missing attack {log:?}"));
            for event in [
                (1, 0xe0, 40, 70),
                (1, 0xd0, 35, 0),
                (1, 0xb0, 74, 68),
                (1, 0xb0, 11, 47),
            ] {
                assert!(
                    log[..attack].contains(&event),
                    "handover={handover}, missing {event:?}: {log:?}"
                );
            }
            let next = fixture.studio.initial_midi_take(1, 0, None);
            assert_eq!(
                next.port_states.get(&(1, Arc::from("Port A"))),
                Some(&(9000, 35, 68))
            );
        }
    }

    #[test]
    fn full_member_journal_refuses_untrackable_edits_and_resumes_after_settlement() {
        let mut fixture = local_fixture();
        let base = live_clock_ns();
        let pitch = |value| MidiInputEvent::PitchBend { channel: 1, value };
        let on = |note| MidiInputEvent::NoteOn {
            channel: 1,
            note,
            velocity: 100,
        };
        for event in [pitch(9000), test_control(47), on(60)] {
            route_take_test_event(&mut fixture, event, base, 0);
        }
        let node = Studio::track_midi_node(1).unwrap();
        let shared = fixture.studio.midi_live.clone();
        // Pin the oldest receipt and fill the remaining journal slots without
        // also filling the much smaller live ring. A future event can hold
        // the settled prefix back across many callbacks.
        {
            let mut book = shared.member_channels.lock().unwrap();
            let status = book.pending.front().unwrap().status.clone();
            assert!(status.in_flight());
            book.pending
                .resize_with(TAKE_EDIT_LIMIT, || MemberDelivery {
                    status: status.clone(),
                    restored_member: None,
                    releases: Vec::new(),
                    member_edit: None,
                });
        }
        for event in [pitch(12000), test_control(88)] {
            let routed = fixture.port_a.route(event, base);
            assert!(!routed.delivered, "untracked edit {event:?}");
            assert!(shared.take_failed_destinations().is_empty());
        }
        assert_eq!(fixture.port_a.member_state(node, 1).pitch, 9000);
        assert_eq!(
            shared.member_port_controllers.lock().unwrap()[&(node, Arc::from("Port A"), 1)][&11],
            47
        );
        assert!(!fixture.port_b.route(on(62), base).delivered);
        assert!(shared.take_failed_destinations().is_empty());
        let off = MidiInputEvent::NoteOff {
            channel: 1,
            note: 60,
        };
        assert!(!fixture.port_a.route(off, base).delivered);
        assert_eq!(shared.take_failed_destinations(), vec![node]);
        process_local_at(&mut fixture, base + 20_000_000);
        assert!(
            fixture
                .port_a
                .route(pitch(9500), base + 30_000_000)
                .delivered
        );
        assert_eq!(fixture.port_a.member_state(node, 1).pitch, 9500);
        assert_eq!(shared.member_channels.lock().unwrap().pending.len(), 1);
    }

    #[test]
    fn full_live_ring_preserves_unrelated_notes_on_lost_expression_but_recovers_releases() {
        for (event, needs_recovery) in [
            (test_control(96), false),
            (
                MidiInputEvent::PitchBend {
                    channel: 1,
                    value: 9000,
                },
                false,
            ),
            (
                MidiInputEvent::ChannelPressure {
                    channel: 1,
                    value: 33,
                },
                false,
            ),
            (
                MidiInputEvent::PolyPressure {
                    channel: 1,
                    note: 60,
                    value: 33,
                },
                false,
            ),
            (
                MidiInputEvent::NoteOff {
                    channel: 1,
                    note: 60,
                },
                true,
            ),
            (
                MidiInputEvent::Sustain {
                    channel: 1,
                    value: 0,
                },
                true,
            ),
            (
                MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 121,
                    value: 0,
                },
                true,
            ),
            (MidiInputEvent::AllNotesOff { channel: 1 }, true),
        ] {
            let mut fixture = controller_take_fixture();
            let base = live_clock_ns();
            let note = MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 90,
            };
            route_take_test_event(&mut fixture, note, base, 0);
            process_local_at(&mut fixture, base + 20_000_000);
            leave_free_ring_slots(&fixture._controller.live_midi_sender(), 0);
            let routed = fixture.port_a.route(event, base + 30_000_000);
            assert!(!routed.delivered);
            fixture.studio.apply_routed_midi(routed);
            fixture.studio.midi_collect_failed_destinations();
            let node = Studio::track_midi_node(1).unwrap();
            assert_eq!(
                fixture.studio.midi_pending_panics.contains(&node),
                needs_recovery,
                "{event:?}"
            );
            if !needs_recovery {
                fixture.studio.midi_retry_panics();
                assert!(
                    fixture
                        .studio
                        .midi_take
                        .as_ref()
                        .unwrap()
                        .holds_port_note("Port A", 1, 60)
                );
            }
        }
    }

    #[test]
    fn rejected_live_expression_cannot_seed_a_later_take() {
        for event in [
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 12_000,
            },
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 63,
            },
            MidiInputEvent::ControlChange {
                channel: 1,
                controller: 74,
                value: 100,
            },
        ] {
            let mut fixture = local_fixture();
            let base = live_clock_ns();
            let key = (1, Arc::<str>::from("Port A"));
            let take = fixture.studio.initial_midi_take(1, 0, None);
            fixture.studio.midi_take = Some(take);
            let accepted = MidiInputEvent::PitchBend {
                channel: 1,
                value: 9_000,
            };
            let first = route_take_test_event(&mut fixture, accepted, base, 0);
            process_local_at(&mut fixture, base + 20_000_000);
            saturate_next_take_callback(&mut fixture);
            let lost = route_take_test_event(&mut fixture, event, base + 30_000_000, 960);
            process_local_at(&mut fixture, base + 50_000_000);
            let registry = fixture._controller.live_midi_sender().delivery_rejections();
            assert!(!registry.is_rejected(first));
            assert!(registry.is_rejected(lost), "{event:?}");
            let later = MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 42,
            };
            let last = route_take_test_event(&mut fixture, later, base + 60_000_000, 1_440);
            process_local_at(&mut fixture, base + 80_000_000);
            assert!(!registry.is_rejected(last));
            // No UI poll between the rejection and the next take.
            let _ = fixture.studio.midi_take.take().unwrap().finish(2_400);
            let next = fixture.studio.initial_midi_take(1, 2_400, None);
            assert_eq!(
                next.port_states.get(&key),
                Some(&(9_000, 42, 64)),
                "{event:?}"
            );
            assert_eq!(fixture.studio.midi_mpe_pitch[1], 9_000);
            assert_eq!(fixture.studio.midi_mpe_pressure[1], 42);
            assert_eq!(fixture.studio.midi_mpe_timbre[1], 64);
        }
    }

    #[test]
    fn rejected_retrigger_closes_the_old_node_at_rejection_in_both_ui_orders() {
        for cross_track in [false, true] {
            for callback_first in [false, true] {
                let mut fixture = controller_take_fixture();
                let base = live_clock_ns();
                let note = |note| MidiInputEvent::NoteOn {
                    channel: 1,
                    note,
                    velocity: 100,
                };
                route_take_test_event(&mut fixture, note(60), base, 0);
                route_take_test_event(&mut fixture, note(64), base + 1_000_000, 0);
                process_local_at(&mut fixture, base + 20_000_000);
                assert_eq!(fixture.studio.midi_take.as_ref().unwrap().held.len(), 2);
                if cross_track {
                    fixture
                        .studio
                        .project
                        .tracks
                        .push(Track::new(2, "B", TrackKind::Midi));
                    fixture.port_a.targets.lock().unwrap()[1] =
                        (Studio::track_midi_node(2).unwrap(), 2);
                }
                saturate_next_take_callback(&mut fixture);
                fixture.studio.playhead_frame = 4_800;
                let routed = fixture.port_a.route(note(60), base + 30_000_000);
                assert!(routed.delivered);
                assert_eq!(
                    routed.node,
                    Studio::track_midi_node(if cross_track { 2 } else { 1 }).ok()
                );
                let id = routed.delivery_id;
                if callback_first {
                    process_local_at(&mut fixture, base + 50_000_000);
                    fixture.studio.apply_routed_midi(routed);
                } else {
                    fixture.studio.apply_routed_midi(routed);
                    process_local_at(&mut fixture, base + 50_000_000);
                }
                assert!(
                    fixture
                        ._controller
                        .live_midi_sender()
                        .delivery_rejections()
                        .is_rejected(id)
                );
                fixture.studio.rollback_rejected_deliveries();
                let take = fixture.studio.midi_take.take().unwrap();
                assert!(
                    take.held.is_empty(),
                    "old node still held, cross={cross_track}, callback first={callback_first}"
                );
                let end_tick = take.ticks_at(4_800);
                let (_, clip, _) = take.finish(480_000);
                assert_eq!(clip.notes.len(), 2);
                for note in clip.notes {
                    assert_eq!(note.duration.ticks(), end_tick);
                }
            }
        }
    }

    #[test]
    fn rejected_single_release_closes_the_take_before_or_after_ui_mirror() {
        for pedal in [false, true] {
            for callback_first in [false, true] {
                let mut fixture = controller_take_fixture();
                let base = live_clock_ns();
                let (start, end) = if pedal {
                    (
                        MidiInputEvent::Sustain {
                            channel: 1,
                            value: 127,
                        },
                        MidiInputEvent::Sustain {
                            channel: 1,
                            value: 0,
                        },
                    )
                } else {
                    (
                        MidiInputEvent::NoteOn {
                            channel: 1,
                            note: 60,
                            velocity: 100,
                        },
                        MidiInputEvent::NoteOff {
                            channel: 1,
                            note: 60,
                        },
                    )
                };
                route_take_test_event(&mut fixture, start, base, 0);
                process_local_at(&mut fixture, base + 20_000_000);
                saturate_next_take_callback(&mut fixture);
                fixture.studio.playhead_frame = 4_800;
                let routed = fixture.port_a.route(end, base + 30_000_000);
                assert!(routed.delivered);
                let id = routed.delivery_id;
                if callback_first {
                    process_local_at(&mut fixture, base + 50_000_000);
                    fixture.studio.apply_routed_midi(routed);
                } else {
                    fixture.studio.apply_routed_midi(routed);
                    process_local_at(&mut fixture, base + 50_000_000);
                }
                assert!(
                    fixture
                        ._controller
                        .live_midi_sender()
                        .delivery_rejections()
                        .is_rejected(id)
                );
                fixture.studio.rollback_rejected_deliveries();
                let take = fixture.studio.midi_take.take().unwrap();
                let end_tick = take.ticks_at(4_800);
                assert!(take.held.is_empty(), "callback first: {callback_first}");
                let (_, clip, _) = take.finish(480_000);
                if pedal {
                    let target = ControllerTarget::Cc(64);
                    let lane = &clip.controllers[0];
                    assert_eq!(target.to_raw(lane.points.last().unwrap().value), 0);
                    assert_eq!(lane.points.last().unwrap().time.ticks(), end_tick);
                } else {
                    assert_eq!(clip.notes.len(), 1);
                    assert_eq!(clip.notes[0].duration.ticks(), end_tick);
                }
            }
        }
    }

    #[test]
    fn rejected_expression_does_not_schedule_a_panic_for_other_notes() {
        for event in [
            test_control(96),
            MidiInputEvent::PitchBend {
                channel: 1,
                value: 10_000,
            },
            MidiInputEvent::ChannelPressure {
                channel: 1,
                value: 96,
            },
        ] {
            let mut fixture = controller_take_fixture();
            let base = live_clock_ns();
            let note = MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            };
            let on = route_take_test_event(&mut fixture, note, base, 0);
            process_local_at(&mut fixture, base + 20_000_000);
            let rejections = fixture._controller.live_midi_sender().delivery_rejections();
            assert!(!rejections.is_rejected(on));
            assert!(
                fixture
                    .studio
                    .midi_take
                    .as_ref()
                    .unwrap()
                    .holds_port_note("Port A", 1, 60)
            );
            let other = (Arc::from("Port B"), 2, 67);
            fixture.studio.midi_held.insert(other.clone(), 42);
            fixture
                .studio
                .midi_external_held
                .insert(other.clone(), ("Out B".into(), 5));
            saturate_next_take_callback(&mut fixture);
            // Defer the UI mirror until the callback has rejected the controller.
            let routed = fixture.port_a.route(event, base + 30_000_000);
            assert!(routed.delivered);
            process_local_at(&mut fixture, base + 50_000_000);
            assert!(rejections.is_rejected(routed.delivery_id), "{event:?}");
            fixture.studio.apply_routed_midi(routed);
            fixture.studio.poll_midi_events();
            fixture.studio.poll_midi_events();
            assert_eq!(fixture.studio.midi_held.get(&other), Some(&42));
            assert!(fixture.studio.midi_external_held.contains_key(&other));
            assert!(
                fixture.studio.midi_pending_panics.is_empty(),
                "{event:?} would cut held notes"
            );
            assert!(
                fixture
                    .studio
                    .midi_take
                    .as_ref()
                    .unwrap()
                    .holds_port_note("Port A", 1, 60)
            );
        }
    }

    #[test]
    fn take_rejection_preserves_later_accepted_controller_and_pitch_bend() {
        let mut outcomes = Vec::new();
        for bend in [false, true] {
            let (target, values) = if bend {
                (ControllerTarget::PitchBend, [7_000, 10_000, 13_000])
            } else {
                (ControllerTarget::Cc(11), [32, 64, 96])
            };
            let event = |value| {
                if bend {
                    MidiInputEvent::PitchBend { channel: 1, value }
                } else {
                    test_control(value as u8)
                }
            };
            for saturated in [false, true] {
                let mut fixture = controller_take_fixture();
                let base = live_clock_ns();
                let rejections = fixture._controller.live_midi_sender().delivery_rejections();
                let before = route_take_test_event(&mut fixture, event(values[0]), base, 480);
                process_local_at(&mut fixture, base + 20_000_000);
                if saturated {
                    saturate_next_take_callback(&mut fixture);
                }
                let middle =
                    route_take_test_event(&mut fixture, event(values[1]), base + 30_000_000, 960);
                process_local_at(&mut fixture, base + 50_000_000);
                let later =
                    route_take_test_event(&mut fixture, event(values[2]), base + 60_000_000, 1_440);
                process_local_at(&mut fixture, base + 80_000_000);
                assert!(!rejections.is_rejected(before));
                assert_eq!(rejections.is_rejected(middle), saturated);
                assert!(!rejections.is_rejected(later));
                fixture.studio.rollback_rejected_deliveries();
                let take = fixture.studio.midi_take.as_ref().unwrap();
                let recorded: Vec<_> = take.controllers[&target]
                    .points
                    .iter()
                    .map(|point| target.to_raw(point.value))
                    .collect();
                let expected = if saturated {
                    vec![values[0], values[2]]
                } else {
                    values.to_vec()
                };
                outcomes.push((target, saturated, recorded, expected));
            }
        }
        let failures: Vec<_> = outcomes
            .into_iter()
            .filter(|(_, _, recorded, expected)| recorded != expected)
            .collect();
        assert!(
            failures.is_empty(),
            "wrong lane values (target, saturated, actual, expected): {failures:?}"
        );
    }

    fn last_cc11(studio: &Studio) -> Option<u16> {
        let ClipKind::Midi(clip) = &studio.project.tracks[0].clips[0].kind else {
            panic!("expected recorded controller clip");
        };
        let target = ControllerTarget::Cc(11);
        let lane = clip.controllers.iter().find(|lane| lane.target == target)?;
        lane.points.last().map(|point| target.to_raw(point.value))
    }

    #[test]
    fn stop_waits_for_a_callback_that_decides_after_finalization_begins() {
        for saturated in [false, true] {
            let mut fixture = controller_take_fixture();
            fixture.studio.buffer_frames = 2_048;
            let base = live_clock_ns();
            route_take_test_event(&mut fixture, test_control(32), base, 480);
            process_local_at(&mut fixture, base + 20_000_000);
            if saturated {
                saturate_next_take_callback(&mut fixture);
            }
            let id = route_take_test_event(&mut fixture, test_control(64), base + 30_000_000, 960);
            let registry = fixture._controller.live_midi_sender().delivery_rejections();
            assert_eq!(registry.track_take(id).outcome(), None);
            fixture.studio.playhead_frame = 4_800;

            let engine = &mut fixture.engine;
            let studio = &mut fixture.studio;
            let (stopping, stop) = std::sync::mpsc::channel();
            std::thread::scope(|scope| {
                scope.spawn(move || {
                    stop.recv().unwrap();
                    std::thread::sleep(Duration::from_millis(5));
                    let mut out = [0.0_f32; 1024];
                    engine.process_interleaved_at(&mut out, 2, base + 50_000_000);
                });
                stopping.send(()).unwrap();
                studio.finish_midi_take();
            });

            assert_eq!(registry.is_rejected(id), saturated);
            assert_eq!(
                last_cc11(&fixture.studio),
                Some(if saturated { 32 } else { 64 })
            );
        }
    }

    #[test]
    fn stop_without_a_render_engine_keeps_input_and_does_not_wait() {
        let mut fixture = controller_take_fixture();
        route_take_test_event(&mut fixture, test_control(64), live_clock_ns(), 480);
        drop(fixture.engine);
        assert!(fixture.studio.settle_take_deliveries());
        fixture.studio.finish_midi_take();
        assert_eq!(last_cc11(&fixture.studio), Some(64));
    }

    #[test]
    fn stop_with_a_stalled_callback_is_bounded_and_reports_kept_input() {
        let mut fixture = controller_take_fixture();
        route_take_test_event(&mut fixture, test_control(64), live_clock_ns(), 480);
        fixture.studio.finish_midi_take();
        assert_eq!(last_cc11(&fixture.studio), Some(64));
        assert!(
            fixture
                .studio
                .error
                .as_deref()
                .is_some_and(|e| e.contains("did not confirm"))
        );
    }

    #[test]
    fn take_finalization_consumes_rejection_before_next_ui_poll() {
        for saturated in [false, true] {
            let mut fixture = controller_take_fixture();
            let base = live_clock_ns();
            route_take_test_event(&mut fixture, test_control(32), base, 480);
            process_local_at(&mut fixture, base + 20_000_000);
            if saturated {
                saturate_next_take_callback(&mut fixture);
            }
            let id = route_take_test_event(&mut fixture, test_control(64), base + 30_000_000, 960);
            process_local_at(&mut fixture, base + 50_000_000);
            assert_eq!(
                fixture
                    ._controller
                    .live_midi_sender()
                    .delivery_rejections()
                    .is_rejected(id),
                saturated
            );
            fixture.studio.playhead_frame = 4_800;
            fixture.studio.finish_midi_take();
            let ClipKind::Midi(clip) = &fixture.studio.project.tracks[0].clips[0].kind else {
                panic!("expected recorded controller clip");
            };
            let target = ControllerTarget::Cc(11);
            let lane = clip
                .controllers
                .iter()
                .find(|lane| lane.target == target)
                .unwrap();
            assert_eq!(
                lane.points.last().map(|point| target.to_raw(point.value)),
                Some(if saturated { 32 } else { 64 })
            );
        }
    }

    #[test]
    fn take_journal_churn_does_not_forget_a_queued_rejection() {
        let mut fixture = controller_take_fixture();
        let base = live_clock_ns();
        process_local_at(&mut fixture, base);
        saturate_next_take_callback(&mut fixture);
        let rejected =
            route_take_test_event(&mut fixture, test_control(127), base + 1_000_000, 480);
        process_local_at(&mut fixture, base + 20_000_000);
        let rejections = fixture._controller.live_midi_sender().delivery_rejections();
        assert!(rejections.is_rejected(rejected));
        for batch in 0..10_u64 {
            let time = base + (batch + 3) * 20_000_000;
            for index in 0..64 {
                let event = MidiInputEvent::ControlChange {
                    channel: 1,
                    controller: 7,
                    value: (32 + index) as u8,
                };
                let id = route_take_test_event(
                    &mut fixture,
                    event,
                    time - 1_000_000,
                    960 + (batch * 64 + index) * 48,
                );
                assert!(!rejections.is_rejected(id));
            }
            process_local_at(&mut fixture, time);
        }
        fixture.studio.rollback_rejected_deliveries();
        let take = fixture.studio.midi_take.as_ref().unwrap();
        assert!(take.controllers.contains_key(&ControllerTarget::Cc(7)));
        assert!(
            !take.controllers.contains_key(&ControllerTarget::Cc(11)),
            "an unread callback rejection must survive journal churn"
        );
    }

    #[test]
    fn take_journal_pressure_preserves_an_unresolved_delivery_until_callback() {
        for saturated in [false, true] {
            let mut fixture = controller_take_fixture();
            let base = live_clock_ns();
            process_local_at(&mut fixture, base);
            if saturated {
                saturate_next_take_callback(&mut fixture);
            }
            let id = route_take_test_event(&mut fixture, test_control(127), base + 1_000_000, 480);
            let registry = fixture._controller.live_midi_sender().delivery_rejections();
            let status = registry.track_take(id);
            assert_eq!(status.outcome(), None);
            // Delay the callback beyond the ordinary compaction interval.
            // Untagged edits are independent of the saturated live ring.
            let take = fixture.studio.midi_take.as_mut().unwrap();
            let other = ControllerTarget::Cc(7);
            for _ in 0..(TAKE_EDIT_LIMIT - TAKE_ROUTE_RESERVE) {
                assert!(take.begin_take_delivery(0, None));
                take.controller_tracked(0, other, 93, 960);
            }
            assert!(!take.begin_take_delivery(0, None));
            let journal = take.journal.as_ref().unwrap();
            assert_eq!(journal.edits.front().unwrap().id, id);
            assert!(journal.edits.len() <= TAKE_EDIT_LIMIT);

            process_local_at(&mut fixture, base + 20_000_000);
            assert_eq!(status.outcome(), Some(!saturated));
            let notifications = registry.take_newly_rejected();
            assert_eq!(notifications.contains(&id), saturated);
            let take = fixture.studio.midi_take.as_mut().unwrap();
            assert!(take.begin_take_delivery(0, None));
            assert!(take.journal.as_ref().unwrap().edits.is_empty());
            assert_eq!(
                take.controllers.contains_key(&ControllerTarget::Cc(11)),
                !saturated
            );
            assert_eq!(other.to_raw(take.controllers[&other].points[0].value), 93);
        }
    }

    fn check_hardware_release(kind: &str, saturated: bool, fail_first_send: bool) {
        use daw_engine::engine::MAX_PENDING_COMMANDS;
        let mut fixture = local_fixture();
        fixture.studio.project.tracks[0].midi_out = Some(MidiOutRoute {
            port: "Out A".into(),
            channel: 2,
            return_input: None,
            return_offset_ms: 0.0,
        });
        test_hardware_begin();
        let base = live_clock_ns();
        let setup = if kind == "sustain_up" {
            MidiInputEvent::Sustain {
                channel: 1,
                value: 127,
            }
        } else {
            MidiInputEvent::NoteOn {
                channel: 1,
                note: 60,
                velocity: 100,
            }
        };
        route_take_test_event(&mut fixture, setup, base, 0);
        assert!(!fixture.studio.midi_external_held.is_empty(), "{kind}");
        process_local_at(&mut fixture, base + 50_000_000);
        // Change the configured destination without discharging the original
        // destination's obligation first.
        fixture.studio.project.tracks[0]
            .midi_out
            .as_mut()
            .unwrap()
            .port = "Out B".into();
        let occupied = if saturated { MAX_PENDING_COMMANDS } else { 0 };
        for _ in 0..occupied {
            fixture
                ._controller
                .schedule(daw_engine::ScheduledCommand {
                    at_engine_frame: 1_000_000,
                    command: daw_engine::EngineCommand::ResetClipMeters,
                })
                .unwrap();
        }
        process_local_at(&mut fixture, base + 100_000_000);
        let release = match kind {
            "note_off" => MidiInputEvent::NoteOff {
                channel: 1,
                note: 60,
            },
            "sustain_up" => MidiInputEvent::Sustain {
                channel: 1,
                value: 0,
            },
            _ => MidiInputEvent::AllNotesOff { channel: 1 },
        };
        let rejections = fixture._controller.live_midi_sender().delivery_rejections();
        assert!(fixture.port_a.route_ordered(release, base + 200_000_000));
        let delivery_id = fixture.port_a.last_stamp.unwrap().sequence + 1;
        process_local_at(&mut fixture, base + 300_000_000);
        assert_eq!(
            rejections.is_rejected(delivery_id),
            saturated,
            "{kind}: unexpected callback delivery outcome"
        );
        test_hardware_fail_port("Out A", fail_first_send);
        fixture.studio.playhead_frame = 4_800;
        fixture.studio.poll_midi_events();
        if fail_first_send {
            assert!(
                fixture.studio.midi_pending_output_panics.contains("Out A"),
                "{kind}"
            );
            assert!(!fixture.studio.midi_external_held.is_empty(), "{kind}");
            test_hardware_fail_port("Out A", false);
            fixture.studio.midi_output_panic_retry_at = None;
            fixture.studio.poll_midi_events();
        }
        let sink = test_hardware_take();
        assert!(
            sink.iter().all(|(port, _, _)| port == "Out A"),
            "{kind}: {sink:?}"
        );
        assert!(
            sink.iter().any(|(_, channel, event)| *channel == 2
                && match kind {
                    "note_off" => matches!(event, MidiInputEvent::NoteOff { note: 60, .. }),
                    "sustain_up" => matches!(event, MidiInputEvent::Sustain { value: 0, .. }),
                    _ => matches!(event, MidiInputEvent::AllNotesOff { .. }),
                }),
            "{kind}: external release was not sent: {sink:?}"
        );
        assert!(fixture.studio.midi_external_held.is_empty(), "{kind}");
        assert!(
            fixture.studio.midi_pending_output_panics.is_empty(),
            "{kind}"
        );
    }

    #[test]
    fn explicit_seek_invalidates_a_retained_restart_origin() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.pending_restart_origin = Some(RestartOrigin::new(
            48_000,
            48_000,
            &studio.project.tempo_map,
        ));
        studio.playhead_frame = 12_345;
        let _ = studio.note_explicit_transport_change();
        assert!(
            studio.pending_restart_origin.is_none(),
            "an explicit seek/Return must take transport ownership from a retained origin"
        );
        studio.switch_sample_rate(96_000);
        assert_eq!(
            studio.playhead_frame, 12_345,
            "a later rate change must not convert the superseded origin over the seek"
        );
    }
}
