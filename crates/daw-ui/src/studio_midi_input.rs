// SPDX-License-Identifier: GPL-3.0-or-later
// ALSA-backed live MIDI input. Every enabled port gets its own input thread
// connection; each message is stamped on the engine's live clock, routed to
// the track(s) that accept its port and channel, and pushed straight into the
// engine (`LiveMidiRouter`), so it plays one audio buffer after it arrived.
// Remote-enabled ports also reach MIDI learn and mappings. The UI mirrors held
// notes and records takes at the stamped frame.

use super::*;

use midir::{Ignore, MidiInput};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MidiInputEvent {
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
pub(super) enum MidiExpressionChange {
    Pitch(u16),
    Pressure(u8),
    Timbre(u8),
}

impl MidiExpressionChange {
    pub(super) fn apply(self, state: &mut MidiSnapshotState) {
        match self {
            Self::Pitch(value) => state.0 = value.min(16_383),
            Self::Pressure(value) => state.1 = value.min(127),
            Self::Timbre(value) => state.2 = value.min(127),
        }
    }
}

pub(super) struct PendingMidiExpression {
    pub(super) key: MidiSnapshotKey,
    pub(super) previous: Option<MidiSnapshotState>,
    pub(super) change: MidiExpressionChange,
    pub(super) status: Option<daw_engine::live_midi::TakeDeliveryStatus>,
}

/// No MIDI track selected.
const NO_MIDI_NODE: u32 = u32::MAX;
/// Sentinel note slot in midi_external_held for an external track's pedal.
pub(super) const EXTERNAL_SUSTAIN_KEY: u8 = 255;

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
pub(super) struct MidiPortEntry {
    pub(super) live: String,
    pub(super) stable: String,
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
pub(super) struct ComputerKeyboardPrefs {
    pub(super) enabled: bool,
    pub(super) octave: i8,
    pub(super) velocity: u8,
    pub(super) layout: [egui::Key; COMPUTER_KEY_NOTES],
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
    pub(super) fn load(dir: Option<&Path>) -> Self {
        read_pref(dir, COMPUTER_KEYBOARD_FILE).map_or_else(Self::default, |text| Self::parse(&text))
    }

    /// Tolerant line parser: unknown lines, keys and out-of-range values are
    /// ignored so a future version's file still loads.
    pub(super) fn parse(text: &str) -> Self {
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

    pub(super) fn text(&self) -> String {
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
pub(super) struct RoutedMidi {
    /// Stable name of the physical (or computer-keyboard) port.
    pub(super) port: Arc<str>,
    pub(super) event: MidiInputEvent,
    /// Arrival time on the engine's live clock (`live_clock_ns`).
    pub(super) time_ns: u64,
    /// The node it went to; for NoteOff, the node that held the note.
    pub(super) node: Option<u32>,
    /// False when no engine runs or its live MIDI queue was full.
    pub(super) delivered: bool,
    /// A retrigger releases its old node in the same delivery as its new
    /// attack. The callback silences the old node if that group is rejected.
    pub(super) retrigger_release: Option<u32>,
    /// Route transaction identity shared with the engine live event so
    /// callback-side admission rejection can invalidate capture/take state.
    pub(super) delivery_id: u64,
}

#[derive(Default)]
pub(super) struct MidiCaptureInput {
    pub(super) targets: Arc<[u32]>,
    pub(super) seek_revision: u64,
    pub(super) loop_range: Option<(u64, u64)>,
    pub(super) history: MidiCaptureHistory,
}

impl MidiInputEvent {
    /// Short line for the port activity display.
    pub(super) fn label(&self) -> String {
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

    pub(super) fn capture_message(self) -> Option<(u8, LiveMidiMessage)> {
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
    pub(super) fn position(
        &self,
        time_ns: u64,
        sender: Option<&LiveMidiSender>,
    ) -> CapturePosition {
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
    pub(super) fn feed(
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

pub(super) type MemberExpressionMap =
    std::collections::HashMap<(u32, Arc<str>, u8), MemberExpressionState>;
pub(super) type MemberPortControllers =
    std::collections::HashMap<(u32, Arc<str>, u8), std::collections::BTreeMap<u8, u8>>;
pub(super) type MemberChannelControllers =
    std::collections::HashMap<(u32, u8), std::collections::BTreeMap<u8, u8>>;
#[cfg(test)]
pub(super) type RouteHook = Box<dyn FnMut(&'static str) + Send>;

pub(super) type RouteDestination = (u32, Option<u8>);
pub(super) type RouteDestinationList = Arc<Mutex<Vec<RouteDestination>>>;

/// State the UI shares with every MIDI input thread.
#[derive(Clone)]
pub(super) struct LiveMidiShared {
    /// Running engine's sender; swapped when the stream changes.
    pub(super) sender: Arc<std::sync::Mutex<Option<LiveMidiSender>>>,
    /// Incremented after the UI released every note: each router remembers
    /// the generation it last cleared, so every port resets.
    pub(super) reset: Arc<std::sync::atomic::AtomicU64>,
    pub(super) capture: Arc<Mutex<MidiCaptureInput>>,
    /// MPE member-channel recording setting shared with input threads.
    mpe_recording: Arc<std::sync::atomic::AtomicBool>,
    /// Live member-channel reservations shared across input ports and frames.
    pub(super) member_channels: Arc<Mutex<MemberChannelBook>>,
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
    pub(super) member_expression: Arc<Mutex<MemberExpressionMap>>,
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
    pub(super) targets: PortTargets,
    /// Wakes the window when a message came in.
    wake: repaint::UiWake,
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
            wake: repaint::UiWake::default(),
            #[cfg(test)]
            route_hook: Arc::new(Mutex::new(None)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RoutedMemberOutcome {
    Channel(u8),
    Rejected,
}

#[derive(Clone)]
pub(super) struct NoteOnRouteNotice {
    pub(super) port: Arc<str>,
    pub(super) time_ns: u64,
    pub(super) sequence: u64,
    pub(super) channel: u8,
    pub(super) note: u8,
    pub(super) outcome: RoutedMemberOutcome,
}

#[derive(Clone)]
pub(super) struct ControlRouteNotice {
    pub(super) port: Arc<str>,
    pub(super) time_ns: u64,
    pub(super) sequence: u64,
    pub(super) channel: u8,
    /// 0 = Sustain, 1 = ControlChange, 2 = panic.
    pub(super) kind: u8,
    pub(super) controller: u8,
    pub(super) node: u32,
    pub(super) effective: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RouteStamp {
    delivery_ns: u64,
    pub(super) sequence: u64,
}

#[derive(Clone)]
pub(super) struct QueuedRoute {
    pub(super) stamp: RouteStamp,
    pub(super) routed: RoutedMidi,
}

#[derive(Clone)]
pub(super) struct SyntheticRestoreNotice {
    pub(super) stamp: RouteStamp,
    pub(super) port: Arc<str>,
    pub(super) source_channel: u8,
    pub(super) effective: u8,
    pub(super) node: u32,
    pub(super) message: daw_engine::live_plugin::LiveMidiMessage,
}

#[derive(Clone)]
pub(super) enum OrderedNotice {
    Routed(QueuedRoute),
    Restore(SyntheticRestoreNotice),
}

/// One routed event's engine messages. They share a delivery ID, so the engine
/// must receive all of them or none.
pub(super) struct RouteTransaction {
    /// `None` when the ring or member journal cannot admit the whole route.
    /// Every send then fails before any optimistic edit or restore.
    pub(super) group: Option<daw_engine::live_midi::LiveMidiGroup>,
    /// Routing generation the route started in, so a reset during the route
    /// fences all of its messages.
    pub(super) generation: u64,
    /// A message found no room despite the reservation; publish nothing.
    incomplete: bool,
    /// UI notices held back until their messages are really in the queue.
    pub(super) restores: Vec<SyntheticRestoreNotice>,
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
pub(super) struct MemberExpressionState {
    pub(super) pitch: u16,
    pub(super) pressure: u8,
    pub(super) timbre: u8,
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
pub(super) struct MemberChannelEntry {
    pub(super) token: u64,
    pub(super) node: u32,
    pub(super) source: u8,
    pub(super) effective: u8,
    pub(super) strong: bool,
    /// Destination ledger changed outside this owner (for example an armed
    /// capture mirror), so the next strong owner must run controller restore
    /// even though the channel binding itself is retained.
    restore_pending: bool,
}

/// Control-side receipt for a restore or a possible node-wide silence.
/// The status remains valid even when another reader drains the notices.
pub(super) struct MemberDelivery {
    pub(super) status: daw_engine::live_midi::TakeDeliveryStatus,
    restored_member: Option<(u32, u8)>,
    releases: Vec<u32>,
    member_edit: Option<MemberEdit>,
}

// Only the field changed by this transaction is reversible. An accepted
// pressure update, for example, must not resurrect an earlier rejected bend.
pub(super) struct MemberEdit {
    pub(super) key: (u32, Arc<str>, u8),
    pub(super) before: MemberField,
}

pub(super) enum MemberField {
    Pitch(u16),
    Pressure(u8),
    Timbre(u8),
    Controller(u8, Option<u8>),
}

impl MemberEdit {
    // Undo in reverse delivery order, then swap surviving edits back in
    // forward order. That also updates each survivor's rollback value.
    pub(super) fn swap(&mut self, shared: &LiveMidiShared) {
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
pub(super) struct MemberChannelBook {
    pub(super) generation: u64,
    pub(super) entries: Vec<MemberChannelEntry>,
    pub(super) pending: std::collections::VecDeque<MemberDelivery>,
    rejection_serial: u64,
    pub(super) registry: std::sync::Weak<daw_engine::live_midi::LiveDeliveryRejections>,
}

impl MemberChannelBook {
    pub(super) fn sync(&mut self, generation: u64) {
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
    pub(super) fn peek(
        &mut self,
        generation: u64,
        token: u64,
        node: u32,
        source: u8,
    ) -> Option<(u8, bool)> {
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

    pub(super) fn downgrade(&mut self, generation: u64, token: u64, node: u32, source: u8) {
        self.sync(generation);
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.token == token && entry.node == node && entry.source == source)
        {
            entry.strong = false;
        }
    }

    pub(super) fn release(&mut self, generation: u64, token: u64, node: u32, source: u8) {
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
pub(super) type PortTargets = Arc<Mutex<[(u32, u64); 16]>>;

#[derive(Clone, Copy, Default)]
pub(super) struct RouterMemberGroup {
    pub(super) held: u16,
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
pub(super) struct LiveMidiRouter {
    pub(super) shared: LiveMidiShared,
    pub(super) port: Arc<str>,
    pub(super) targets: PortTargets,
    /// This port sends notes into tracks (Track flag).
    pub(super) track_enabled: Arc<AtomicBool>,
    /// Unique reservation identity for this live router.
    pub(super) token: u64,
    /// Node holding each (channel, note), or `NO_MIDI_NODE`.
    pub(super) held: Vec<u32>,
    /// Effective playback channel assigned to each held (source channel, note).
    pub(super) held_effective: Vec<u8>,
    pub(super) sustain: [u32; 16],
    pub(super) sustain_effective: [u8; 16],
    /// Per-(destination node, source member channel) expression snapshot and
    /// live obligations. Kept after release so returning owners restore state.
    pub(super) groups: std::collections::HashMap<(u32, u8), RouterMemberGroup>,
    /// Last `shared.reset` generation this router applied.
    pub(super) reset_seen: u64,
    /// Effective member channel of the most recent delivered event, fed to
    /// capture history so retrospective playback preserves live ownership.
    pub(super) last_effective: Option<u8>,
    /// Ordered delivery stamp of the latest routed event.
    pub(super) last_stamp: Option<RouteStamp>,
}

impl LiveMidiRouter {
    /// A router over the shared default table (tests and the fallback path).
    #[cfg(test)]
    pub(super) fn new(shared: LiveMidiShared) -> Self {
        let targets = Arc::clone(&shared.targets);
        Self::with_port(
            shared,
            Arc::from(""),
            targets,
            Arc::new(AtomicBool::new(true)),
        )
    }

    pub(super) fn with_port(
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

    pub(super) fn target(&self, channel: u8) -> Option<(u32, u64)> {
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
    pub(super) fn route(&mut self, event: MidiInputEvent, time_ns: u64) -> RoutedMidi {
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

    pub(super) fn send(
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
    pub(super) static TEST_FORCE_MIDI_CONNECTION: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

impl Studio {
    pub(super) fn midi_monitor_connections_present(&self) -> bool {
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
    pub(super) fn sync_live_midi(&mut self) {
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
    pub(super) fn midi_expression_snapshots_for(&self, track_id: u64) -> Vec<MidiSnapshotSeed> {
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
    pub(super) fn reconcile_live_midi_expression(&mut self) {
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

    pub(super) fn midi_reset_routing(&mut self) {
        self.midi_reset_routing_impl(true);
    }

    /// Playback startup clears held notes and rebuilds routing generation
    /// while preserving pre-record controller snapshots for Arrangement and
    /// Session takes and restoring the same live state.
    pub(super) fn midi_reset_routing_preserving_expression(&mut self) {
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
        if let Some(notes) = self.plugin_starts.monitor_notes() {
            notes.auditions.clear();
        }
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

    pub(super) fn midi_send(&mut self, node: u32, channel: u8, message: LiveMidiMessage) -> bool {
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
        if let Some(notes) = self.plugin_starts.monitor_notes() {
            notes.auditions.clear();
        }
        let rack = std::mem::take(&mut self.keyboard_held);
        for (node, note) in rack.values() {
            let _ = self.midi_send(*node, 0, LiveMidiMessage::NoteOff(*note));
        }
        if let Some((node, note)) = self.keyboard_mouse_note.take() {
            let _ = self.midi_send(node, 0, LiveMidiMessage::NoteOff(note));
        }
        self.midi_retry_panics();
    }

    pub(super) fn midi_disconnect_port(&mut self, port: &str, missing: bool) {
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
            let wake = self.midi_live.wake.clone();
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
                            // Pulses carry their own time and never stop on
                            // many controllers. They wait for the next frame.
                            let pulse = message == daw_engine::midi_clock::ClockMessage::Pulse;
                            let lost = clock_tx.try_send((message, time_ns)).is_err();
                            if lost {
                                overflow.store(true, Ordering::Release);
                            }
                            if lost || !pulse {
                                wake.ring();
                            }
                            return;
                        }
                        if let Some(message) = decode_midi_message(bytes) {
                            if !router.route_ordered(message, time_ns) {
                                overflow.store(true, Ordering::Release);
                            }
                            wake.ring();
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
    pub(super) fn midi_sync_connections(&mut self) {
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
    pub(super) fn start_midi_monitor(&mut self) {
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
    pub(super) fn midi_selected_node(&self) -> Option<u32> {
        self.midi_selected_track_id()
            .and_then(|id| Self::track_midi_node(id).ok())
    }

    /// The MIDI track that live notes should reach: the take's track while
    /// recording, otherwise the selected track. When the selection is not a
    /// MIDI track, an explicitly armed MIDI track is the intended instrument.
    pub(super) fn midi_selected_track_id(&self) -> Option<u64> {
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

    pub(super) fn sync_clock_outputs(&mut self, start_frame: u64) {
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

    pub(super) fn reset_incoming_clock(&mut self) {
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
                        self.start_playback_for_clock();
                    }
                    self.clock_transport_running = self.playing;
                }
                ClockMessage::Stop => {
                    if self.playing || self.transport_waits_for_plugins() {
                        self.pause_playback();
                    }
                    self.clock_transport_running = false;
                }
            }
        }
    }

    pub(super) fn poll_midi_events(&mut self) {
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

    /// What MIDI needs from later frames. A message wakes the window itself;
    /// this covers the work that no message announces.
    pub(super) fn schedule_midi_polls(&self, ctx: &egui::Context) {
        // The audio thread has to confirm each panic, and a refused one is
        // sent again.
        let unsettled = !self.midi_pending_panics.is_empty()
            || !self.midi_panics_sent.is_empty()
            || self.midi_pending_barrier.is_some()
            || self.midi_overflow.load(Ordering::Acquire)
            || self
                .midi_live
                .ordered_notices
                .lock()
                .is_ok_and(|notices| !notices.is_empty());
        if unsettled {
            repaint::after(ctx, repaint::MOTION);
        }
        if let Some(at) = self.midi_output_panic_retry_at {
            repaint::after(ctx, at.saturating_duration_since(Instant::now()));
        }
        let held = !self.midi_held.is_empty()
            || !self.midi_sustain_node.is_empty()
            || !self.computer_keyboard_held.is_empty()
            || !self.keyboard_held.is_empty()
            || self.keyboard_mouse_note.is_some();
        if held && self.driver.is_some() {
            // A slow sound can start after the meters came to rest.
            repaint::poll(ctx, Duration::from_millis(100));
        }
        if !self.midi_connections.is_empty() && self.midi_live.wake.attach(ctx) {
            repaint::after(ctx, Duration::ZERO);
        }
        // An unplugged port sends nothing, and clock pulses do not wake.
        repaint::after(ctx, Duration::from_secs(1));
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
    pub(super) fn set_computer_keyboard(&mut self, enabled: bool) {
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
    pub(super) fn computer_keyboard_owns_key(&self, key: egui::Key) -> bool {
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
    pub(super) fn computer_keyboard_assign(
        &mut self,
        semitone: usize,
        key: egui::Key,
    ) -> Result<(), String> {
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
    pub(super) fn settings_midi(&mut self, ui: &mut egui::Ui) {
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
                self.midi_map.panel_open(),
                EgKeyStyle::Toggle,
            )
            .help("MAPPINGS", "show the mapping list and the learn targets.")
            .clicked()
            {
                self.midi_map.toggle_panel();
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
                self.midi_map.arm(MidiLearnArm {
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
                    self.midi_map.arm(MidiLearnArm {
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
                        self.midi_map.arm(MidiLearnArm {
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
        if let Some(conflict) = self.midi_map.conflict() {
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
        } else if let Some(confirmed) = self.midi_map.confirmed()
            && self.midi_map.armed().is_none()
        {
            ui.label(
                egui::RichText::new(format!("learned · {confirmed}"))
                    .font(eg_mono(9.5))
                    .color(EG_EMBER),
            );
        }
        if let Some(arm) = self.midi_map.armed().cloned() {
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
                    self.midi_map.disarm();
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
                    repaint::after(ui.ctx(), Duration::from_millis(120));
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

    pub(super) fn play_monitor_notes(&mut self, ctx: &egui::Context, notes: MonitorNotes) {
        let target = self.midi_selected_node();
        for (key, (note, velocity, node)) in notes.keys {
            if target == Some(node) && ctx.input(|input| input.focused && input.key_down(key)) {
                self.computer_keyboard_note(node, note, velocity, true);
                self.computer_keyboard_held
                    .insert(key, (note, velocity, node));
            }
        }
        for (node, note, velocity) in notes.auditions {
            if target == Some(node) {
                self.midi_send(node, 0, LiveMidiMessage::NoteOn(note, velocity));
            }
        }
    }

    /// The computer keyboard as a virtual MIDI port (K). The A-K row plays
    /// the selected MIDI track, Z/X shift the octave and C/V set velocity.
    /// Notes travel the same router, recording and hardware-throw path as a
    /// hardware port.
    pub(super) fn computer_keyboard_input(&mut self, ctx: &egui::Context) {
        let typing = ctx.wants_keyboard_input();
        let focused = ctx.input(|input| input.focused);
        if !self.computer_keyboard {
            if !typing
                && focused
                && !self.settings.open
                && self.computer_key_remap.is_none()
                && self.piano_tool_dialog.is_none()
                && !self.asks_about_unsaved_work()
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
            || self.asks_about_unsaved_work();
        if blocked {
            self.computer_keyboard_release_all();
            return;
        }
        // A track change moves the destination. Release the notes that went
        // to the previous node before any new note can use the new one.
        let target = self.midi_selected_node();
        if let Some(notes) = self.plugin_starts.monitor_notes() {
            notes.keys.retain(|key, held| {
                Some(held.2) == target && ctx.input(|input| input.key_down(*key))
            });
            notes.auditions.retain(|held| Some(held.0) == target);
        }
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
                    self.go_on_after_engine_loss();
                    self.start_monitor_driver();
                    if self.driver.is_none()
                        && let Some(notes) = self.plugin_starts.monitor_notes()
                    {
                        // Route and record once, only if still down when monitoring starts.
                        notes.keys.entry(key).or_insert((note, velocity, node));
                        continue;
                    }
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
    pub(super) fn computer_keyboard_release_all(&mut self) {
        if let Some(notes) = self.plugin_starts.monitor_notes() {
            notes.keys.clear();
        }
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

    pub(super) fn rollback_rejected_deliveries(&mut self) {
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
    pub(super) fn apply_routed_midi(&mut self, routed: RoutedMidi) {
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
                        | MidiInputEvent::ControlChange {
                            controller: 121,
                            ..
                        }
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
    pub(super) fn midi_device_editor(&mut self, ui: &mut egui::Ui, in_settings: bool) {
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
                repaint::after(ui.ctx(), Duration::from_millis(120));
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

/// Intent belongs to one monitor request, not the next driver or project.
#[derive(Default)]
pub(super) struct MonitorNotes {
    keys: HashMap<egui::Key, (u8, u8, u32)>,
    pub(super) auditions: Vec<(u32, u8, u8)>,
}
#[cfg(test)]
#[path = "studio_midi_input_tests.rs"]
mod midi_input_tests;

#[cfg(test)]
#[path = "studio_computer_keyboard_tests.rs"]
mod computer_keyboard_tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "studio_virtual_midi_input_tests.rs"]
mod virtual_midi_input_tests;

#[cfg(test)]
#[path = "studio_live_midi_router_tests.rs"]
mod live_midi_router_tests;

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
#[path = "studio_followup_review_regression_tests.rs"]
mod followup_review_regression_tests;
