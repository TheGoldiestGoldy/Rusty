// SPDX-License-Identifier: GPL-3.0-or-later
//! MIDI controller mappings: one hardware control (port, channel, CC or note)
//! drives a normalized project parameter or a transport action. Values use the
//! same normalized 0..=1 space as automation, so a mapping needs no second
//! parameter path. Mappings live in the project (`Project::midi_mappings`);
//! the app keeps transport-only global mappings in its settings folder.
//!
//! Everything here is pure data and arithmetic: the UI thread decodes the
//! hardware message, calls [`MidiMapping::value`] or
//! [`MidiMapping::pressed`], and writes the result through the existing live
//! parameter banks. No audio thread work and no allocation in dispatch.

use serde::{Deserialize, Serialize};

use crate::model::AutomationTarget;

/// Split an ALSA port name returned by `midir` into the persistent identity
/// and, when present, its transient `client:port` address. `midir 0.11`'s
/// ALSA backend appends the current sequencer address to every port name
/// (`"UX18 virtual A:Keys 128:0"`). The address changes on reconnection, so
/// settings and mappings are saved without it; live connections keep it.
pub fn split_midi_port_address(name: &str) -> (&str, Option<&str>) {
    let trimmed = name.trim_end();
    if let Some((head, tail)) = trimmed.rsplit_once(' ')
        && let Some((client, port)) = tail.split_once(':')
        && !client.is_empty()
        && !port.is_empty()
        && client.bytes().all(|byte| byte.is_ascii_digit())
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && !head.trim_end().is_empty()
    {
        return (head.trim_end(), Some(tail));
    }
    (trimmed, None)
}

/// The persistent identity of a MIDI port: its name without the transient
/// ALSA `client:port` address suffix. Old projects and saved port files that
/// already contain an address keep matching after the device renumbers.
pub fn stable_midi_port_name(name: &str) -> &str {
    split_midi_port_address(name).0
}

/// Which physical control a mapping listens to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiControl {
    /// Continuous controller 0..=127.
    Cc(u8),
    /// MIDI note; a note-on is a button press, a note-off its release.
    Note(u8),
}

impl MidiControl {
    pub fn label(self) -> String {
        match self {
            Self::Cc(n) => format!("CC{n}"),
            Self::Note(n) => format!("NOTE{n}"),
        }
    }
}

/// How incoming hardware values become normalized parameter values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiLearnMode {
    /// The raw 0..=127 value is the parameter position.
    #[default]
    Absolute,
    /// Relative encoder, two's complement: 1..=63 is up, 65..=127 is down.
    RelativeTwosComplement,
    /// Relative encoder, binary offset: raw - 64 is the step.
    RelativeBinaryOffset,
    /// A button flips between `min` and `max` on each press.
    Toggle,
    /// A button holds `max` while pressed and `min` while released.
    Momentary,
}

impl MidiLearnMode {
    pub const ALL: [Self; 5] = [
        Self::Absolute,
        Self::RelativeTwosComplement,
        Self::RelativeBinaryOffset,
        Self::Toggle,
        Self::Momentary,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Absolute => "ABSOLUTE",
            Self::RelativeTwosComplement => "RELATIVE 2C",
            Self::RelativeBinaryOffset => "RELATIVE OFFSET",
            Self::Toggle => "TOGGLE",
            Self::Momentary => "MOMENTARY",
        }
    }

    /// Buttons act on presses; continuous modes act on the value.
    pub fn is_button(self) -> bool {
        matches!(self, Self::Toggle | Self::Momentary)
    }

    /// A sensible default mode for a newly learned control.
    pub fn for_control(control: MidiControl) -> Self {
        match control {
            MidiControl::Note(_) => Self::Toggle,
            MidiControl::Cc(_) => Self::Absolute,
        }
    }
}

/// What happens when a mapped control arrives while the parameter is at a
/// different value (the classic "takeover" problem).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MidiTakeover {
    /// Ignore movement until the hardware passes the current value, then track.
    #[default]
    Pickup,
    /// Apply the first message at once.
    Jump,
}

impl MidiTakeover {
    pub const ALL: [Self; 2] = [Self::Pickup, Self::Jump];

    pub fn label(self) -> &'static str {
        match self {
            Self::Pickup => "PICKUP",
            Self::Jump => "JUMP",
        }
    }
}

/// Transport and session actions a mapping can trigger.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransportAction {
    Play,
    Stop,
    Record,
    Loop,
    Tap,
    Metronome,
    NextMarker,
    PrevMarker,
    SceneLaunch(u32),
    ClipSlotLaunch(u32),
    TrackArm(u64),
    TrackMute(u64),
    TrackSolo(u64),
    TrackSelect(u64),
}

impl TransportAction {
    pub fn label(self) -> String {
        match self {
            Self::Play => "PLAY".into(),
            Self::Stop => "STOP".into(),
            Self::Record => "RECORD".into(),
            Self::Loop => "LOOP".into(),
            Self::Tap => "TAP".into(),
            Self::Metronome => "METRONOME".into(),
            Self::NextMarker => "NEXT MARKER".into(),
            Self::PrevMarker => "PREVIOUS MARKER".into(),
            Self::SceneLaunch(n) => format!("SCENE {}", n + 1),
            Self::ClipSlotLaunch(n) => format!("CLIP SLOT {}", n + 1),
            Self::TrackArm(id) => format!("TRACK {id} ARM"),
            Self::TrackMute(id) => format!("TRACK {id} MUTE"),
            Self::TrackSolo(id) => format!("TRACK {id} SOLO"),
            Self::TrackSelect(id) => format!("TRACK {id} SELECT"),
        }
    }

    /// The transport list used by the templates and the mapping panel.
    pub const TRANSPORT: [Self; 8] = [
        Self::Play,
        Self::Stop,
        Self::Record,
        Self::Loop,
        Self::Tap,
        Self::Metronome,
        Self::NextMarker,
        Self::PrevMarker,
    ];
}

/// Where a mapping sends its value.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum MidiTarget {
    /// The same normalized target space as automation.
    Param(AutomationTarget),
    /// A transport, session or track action (button modes only).
    Transport(TransportAction),
}

impl MidiTarget {
    pub fn wants_button(self) -> bool {
        matches!(self, Self::Transport(_))
    }
}

/// One approved mapping. All optional/extra fields are `#[serde(default)]` so
/// future additions keep older projects loading.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MidiMapping {
    /// Stable physical port identity. Empty means "any port" for an app-level
    /// transport mapping that should follow whatever controller is connected.
    #[serde(default)]
    pub port: String,
    /// MIDI channel 1..=16, or `None` for every channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    pub control: MidiControl,
    #[serde(default)]
    pub mode: MidiLearnMode,
    /// Normalized target value at the control's minimum.
    #[serde(default)]
    pub min: f32,
    /// Normalized target value at the control's maximum.
    #[serde(default = "default_max")]
    pub max: f32,
    #[serde(default)]
    pub takeover: MidiTakeover,
    pub target: MidiTarget,
}

fn default_max() -> f32 {
    1.0
}

/// Runtime pickup/button state for one mapping. Not persisted: a reopened
/// project starts unarmed so the first hardware move can take over cleanly.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MidiMappingState {
    /// Pickup has seen the hardware pass the current parameter value.
    pub armed: bool,
    /// Previous normalized position, for pickup crossing.
    pub last_value: f32,
    /// Pickup has received its first position, which only initialises it.
    pub seen: bool,
    /// Previous button gate.
    pub last_gate: bool,
}

impl MidiMapping {
    /// Does this mapping listen to `control` on `port`/`channel`?
    /// The live port may carry a transient ALSA address; the saved mapping
    /// is compared by its stable identity.
    pub fn matches(&self, port: &str, channel: u8, control: MidiControl) -> bool {
        (self.port.is_empty() || stable_midi_port_name(&self.port) == stable_midi_port_name(port))
            && self.channel.is_none_or(|mapped| mapped == channel)
            && self.control == control
    }

    /// Normalized value for one incoming message, or `None` when pickup is
    /// still waiting or a button had no edge. `current` is the parameter's
    /// present normalized value.
    pub fn value(&self, raw: u8, current: f32, state: &mut MidiMappingState) -> Option<f32> {
        let current = current.clamp(0.0, 1.0);
        let (low, high) = if self.min <= self.max {
            (self.min.clamp(0.0, 1.0), self.max.clamp(0.0, 1.0))
        } else {
            (self.max.clamp(0.0, 1.0), self.min.clamp(0.0, 1.0))
        };
        if self.target.wants_button() && !self.mode.is_button() {
            return None;
        }
        match self.mode {
            MidiLearnMode::Absolute => {
                let incoming = f32::from(raw.min(127)) / 127.0;
                let value = low + (high - low) * incoming;
                if !self.pickup_allows(value, current, state) {
                    return None;
                }
                Some(value)
            }
            MidiLearnMode::RelativeTwosComplement => {
                let delta = if raw < 64 {
                    i32::from(raw)
                } else {
                    i32::from(raw) - 128
                };
                Some(self.relative(current, delta, low, high))
            }
            MidiLearnMode::RelativeBinaryOffset => {
                let delta = i32::from(raw) - 64;
                Some(self.relative(current, delta, low, high))
            }
            MidiLearnMode::Toggle => {
                let pressed = raw >= 64;
                let edge = pressed && !state.last_gate;
                state.last_gate = pressed;
                if !edge {
                    return None;
                }
                Some(if (current - low).abs() <= (current - high).abs() {
                    high
                } else {
                    low
                })
            }
            MidiLearnMode::Momentary => {
                let pressed = raw >= 64;
                let changed = pressed != state.last_gate;
                state.last_gate = pressed;
                if !state.seen {
                    state.seen = true;
                    if !pressed {
                        return None;
                    }
                }
                if !changed {
                    return None;
                }
                Some(if pressed { high } else { low })
            }
        }
    }

    /// True on the rising edge of a button-mode mapping, for transport and
    /// session actions. Notes use note-on; CCs use 64 and above.
    pub fn pressed(&self, raw: u8, state: &mut MidiMappingState) -> bool {
        if !self.mode.is_button() {
            return false;
        }
        let gate = raw >= 64;
        let edge = gate && !state.last_gate;
        state.last_gate = gate;
        edge
    }

    fn pickup_allows(&self, incoming: f32, current: f32, state: &mut MidiMappingState) -> bool {
        if self.takeover == MidiTakeover::Jump || state.armed {
            state.armed = true;
            state.last_value = incoming;
            return true;
        }
        if !state.seen {
            state.seen = true;
            state.last_value = incoming;
            return (incoming - current).abs() < 1e-4;
        }
        let previous = state.last_value;
        let crossed = if previous < current {
            incoming >= current
        } else {
            incoming <= current
        };
        state.last_value = incoming;
        if crossed {
            state.armed = true;
        }
        crossed
    }

    fn relative(&self, current: f32, delta: i32, low: f32, high: f32) -> f32 {
        let span = high - low;
        if span <= 0.0 {
            return low;
        }
        let step = delta as f32 / 127.0 * span;
        (current + step).clamp(low, high)
    }

    /// Short human description used by the mappings panel.
    pub fn describe(&self) -> String {
        let channel = self.channel.map_or_else(
            || "ANY CH".to_owned(),
            |channel| format!("CH {}", channel + 1),
        );
        let port = if self.port.is_empty() {
            "ANY PORT"
        } else {
            stable_midi_port_name(&self.port)
        };
        format!(
            "{port} · {channel} · {} · {} · {}",
            self.control.label(),
            self.mode.label(),
            self.target_label()
        )
    }

    pub fn target_label(&self) -> String {
        match self.target {
            MidiTarget::Param(target) => target.label().to_owned(),
            MidiTarget::Transport(action) => action.label(),
        }
    }
}

/// Per-track MIDI input filter. `None` fields mean "any": the track follows
/// the selected port and every channel. Ports are matched by their stable
/// name, which is what ALSA exposes across reconnects on this input path.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackMidiInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
}

impl TrackMidiInput {
    pub fn accepts(&self, port: &str, channel: u8) -> bool {
        self.port
            .as_deref()
            .is_none_or(|mapped| stable_midi_port_name(mapped) == stable_midi_port_name(port))
            && self.channel.is_none_or(|mapped| mapped == channel)
    }
}

/// Hardware MIDI output for one track, plus the external instrument return:
/// the audio input that carries the synth back and the latency, in
/// milliseconds, between sending a note and hearing it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MidiOutRoute {
    pub port: String,
    #[serde(default)]
    pub channel: u8,
    /// Audio input port returning the external instrument's sound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_input: Option<String>,
    /// Round-trip latency of the external instrument, in milliseconds.
    #[serde(default)]
    pub return_offset_ms: f32,
}

/// Default note map used by the computer keyboard and the generic template:
/// the transport template's pad base.
pub const TRANSPORT_NOTE_BASE: u8 = 36;

/// The generic "8 knobs + 8 faders + transport" template. Knobs 21..=28 map
/// to the first eight parameters of the selected track's first device; faders
/// 1..=8 map to the selected track's mixer targets (volume, pan, sends,
/// master); notes 36..=43 trigger the transport list. No vendor-specific
/// surface scripts.
pub fn generic_controller_template(
    port: &str,
    device_params: &[(u64, u16)],
    mixer_targets: &[AutomationTarget],
) -> Vec<MidiMapping> {
    let mut mappings = Vec::new();
    for (slot, (device_uid, param)) in device_params.iter().take(8).enumerate() {
        mappings.push(MidiMapping {
            port: port.to_owned(),
            channel: None,
            control: MidiControl::Cc(21 + slot as u8),
            mode: MidiLearnMode::Absolute,
            min: 0.0,
            max: 1.0,
            takeover: MidiTakeover::Pickup,
            target: MidiTarget::Param(AutomationTarget::DeviceParam {
                device_uid: *device_uid,
                param: *param,
            }),
        });
    }
    for (slot, target) in mixer_targets.iter().take(8).enumerate() {
        mappings.push(MidiMapping {
            port: port.to_owned(),
            channel: None,
            control: MidiControl::Cc(1 + slot as u8),
            mode: MidiLearnMode::Absolute,
            min: 0.0,
            max: 1.0,
            takeover: MidiTakeover::Pickup,
            target: MidiTarget::Param(*target),
        });
    }
    for (slot, action) in TransportAction::TRANSPORT.iter().enumerate() {
        mappings.push(MidiMapping {
            port: port.to_owned(),
            channel: None,
            control: MidiControl::Note(TRANSPORT_NOTE_BASE + slot as u8),
            mode: MidiLearnMode::Toggle,
            min: 0.0,
            max: 1.0,
            takeover: MidiTakeover::Jump,
            target: MidiTarget::Transport(*action),
        });
    }
    mappings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapping(mode: MidiLearnMode, takeover: MidiTakeover) -> MidiMapping {
        MidiMapping {
            port: "Controller".into(),
            channel: Some(2),
            control: MidiControl::Cc(7),
            mode,
            min: 0.0,
            max: 1.0,
            takeover,
            target: MidiTarget::Param(AutomationTarget::Volume),
        }
    }

    #[test]
    fn absolute_maps_the_full_range_and_respects_min_max() {
        let mut mapping = mapping(MidiLearnMode::Absolute, MidiTakeover::Jump);
        mapping.min = 0.25;
        mapping.max = 0.75;
        let mut state = MidiMappingState::default();
        assert_eq!(mapping.value(0, 0.0, &mut state), Some(0.25));
        assert_eq!(mapping.value(127, 0.5, &mut state), Some(0.75));
        let mid = mapping.value(64, 0.5, &mut state).unwrap();
        assert!((mid - 0.5).abs() < 0.01, "{mid}");
    }

    #[test]
    fn relative_twos_complement_and_binary_offset_move_by_signed_steps() {
        let twos = mapping(MidiLearnMode::RelativeTwosComplement, MidiTakeover::Jump);
        let mut state = MidiMappingState::default();
        let up = twos.value(5, 0.5, &mut state).unwrap();
        assert!(up > 0.5);
        let down = twos.value(123, 0.5, &mut state).unwrap(); // -5
        assert!(down < 0.5);
        assert_eq!(twos.value(0, 0.5, &mut state), Some(0.5));

        let offset = mapping(MidiLearnMode::RelativeBinaryOffset, MidiTakeover::Jump);
        let mut state = MidiMappingState::default();
        assert!(offset.value(69, 0.5, &mut state).unwrap() > 0.5);
        assert!(offset.value(59, 0.5, &mut state).unwrap() < 0.5);
        assert_eq!(offset.value(64, 0.5, &mut state), Some(0.5));
    }

    #[test]
    fn toggle_flips_only_on_press_and_momentary_holds_max_then_min() {
        let toggle = mapping(MidiLearnMode::Toggle, MidiTakeover::Jump);
        let mut state = MidiMappingState::default();
        assert_eq!(toggle.value(0, 0.0, &mut state), None);
        assert_eq!(toggle.value(127, 0.0, &mut state), Some(1.0));
        assert_eq!(toggle.value(127, 1.0, &mut state), None, "held press");
        assert_eq!(toggle.value(0, 1.0, &mut state), None, "release");
        assert_eq!(toggle.value(127, 1.0, &mut state), Some(0.0));

        let momentary = mapping(MidiLearnMode::Momentary, MidiTakeover::Jump);
        let mut state = MidiMappingState::default();
        assert_eq!(momentary.value(127, 0.0, &mut state), Some(1.0));
        assert_eq!(momentary.value(127, 1.0, &mut state), None);
        assert_eq!(momentary.value(0, 1.0, &mut state), Some(0.0));

        // A release with no preceding press must not write the minimum.
        let release_first = mapping(MidiLearnMode::Momentary, MidiTakeover::Jump);
        let mut state = MidiMappingState::default();
        assert_eq!(release_first.value(0, 0.3, &mut state), None);
        assert_eq!(release_first.value(127, 0.3, &mut state), Some(1.0));
    }

    #[test]
    fn pickup_waits_for_the_hardware_to_cross_the_current_value() {
        let pickup = mapping(MidiLearnMode::Absolute, MidiTakeover::Pickup);
        let mut state = MidiMappingState::default();
        // Parameter sits at 0.5; the fader starts at the bottom.
        assert_eq!(pickup.value(10, 0.5, &mut state), None);
        assert_eq!(pickup.value(40, 0.5, &mut state), None);
        // Crossing 0.5 arms it; that message already tracks.
        let crossed = pickup.value(64, 0.5, &mut state).unwrap();
        assert!((crossed - 0.5).abs() < 0.01);
        let above = pickup.value(100, 0.5, &mut state).unwrap();
        assert!(above > 0.5);
        // A new gesture from above only takes over once it crosses down.
        let mut state = MidiMappingState::default();
        assert_eq!(pickup.value(120, 0.5, &mut state), None);
        let down = pickup.value(60, 0.5, &mut state).unwrap();
        assert!(down <= 0.5);
    }

    #[test]
    fn jump_applies_the_first_message() {
        let jump = mapping(MidiLearnMode::Absolute, MidiTakeover::Jump);
        let mut state = MidiMappingState::default();
        assert_eq!(jump.value(10, 0.9, &mut state), Some(10.0 / 127.0));
    }

    #[test]
    fn pickup_compares_the_mapped_range_not_the_raw_value() {
        let mut pickup = mapping(MidiLearnMode::Absolute, MidiTakeover::Pickup);
        pickup.min = 0.25;
        pickup.max = 0.75;
        let mut state = MidiMappingState::default();
        // Parameter sits at the top of the mapped range.
        assert_eq!(pickup.value(0, 0.75, &mut state), None);
        assert_eq!(pickup.value(100, 0.75, &mut state), None);
        // Only raw 127 maps to 0.75; the crossing message already tracks it.
        let top = pickup.value(127, 0.75, &mut state).unwrap();
        assert!((top - 0.75).abs() < 1e-4, "{top}");
    }

    #[test]
    fn relative_steps_scale_to_the_mapped_span() {
        let mut relative = mapping(MidiLearnMode::RelativeBinaryOffset, MidiTakeover::Jump);
        relative.min = 0.25;
        relative.max = 0.75;
        let mut state = MidiMappingState::default();
        let moved = relative.value(74, 0.5, &mut state).unwrap(); // +10
        let expected = 0.5 + 10.0 / 127.0 * 0.5;
        assert!((moved - expected).abs() < 1e-5, "{moved} vs {expected}");
        assert!(moved < 0.55, "{moved}");
    }

    #[test]
    fn port_and_channel_isolate_mappings() {
        let mapping = mapping(MidiLearnMode::Absolute, MidiTakeover::Jump);
        assert!(mapping.matches("Controller", 2, MidiControl::Cc(7)));
        assert!(!mapping.matches("Other", 2, MidiControl::Cc(7)), "port");
        assert!(
            !mapping.matches("Controller", 3, MidiControl::Cc(7)),
            "channel"
        );
        assert!(
            !mapping.matches("Controller", 2, MidiControl::Cc(8)),
            "control"
        );
        let mut any = mapping.clone();
        any.channel = None;
        assert!(any.matches("Controller", 9, MidiControl::Cc(7)));
        let mut global = mapping.clone();
        global.port.clear();
        assert!(global.matches("Anything", 2, MidiControl::Cc(7)));
    }

    #[test]
    fn button_edges_trigger_transport_and_note_presses() {
        let mut transport = mapping(MidiLearnMode::Toggle, MidiTakeover::Jump);
        transport.control = MidiControl::Note(36);
        transport.target = MidiTarget::Transport(TransportAction::Play);
        let mut state = MidiMappingState::default();
        assert!(transport.pressed(100, &mut state));
        assert!(!transport.pressed(100, &mut state));
        assert!(!transport.pressed(0, &mut state));
        assert!(transport.pressed(100, &mut state));
        // A transport mapping never writes a parameter value.
        assert_eq!(transport.value(100, 0.0, &mut state), None);
        // Continuous modes do not trigger buttons.
        let cc = mapping(MidiLearnMode::Absolute, MidiTakeover::Jump);
        assert!(!cc.pressed(127, &mut MidiMappingState::default()));
    }

    #[test]
    fn mappings_round_trip_and_default_missing_fields() {
        let mappings = generic_controller_template(
            "Controller",
            &[(11, 0), (11, 1)],
            &[AutomationTarget::Volume, AutomationTarget::Pan],
        );
        let json = serde_json::to_string(&mappings).unwrap();
        let back: Vec<MidiMapping> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, mappings);
        // An older mapping without min/max/takeover keeps working.
        let minimal: MidiMapping =
            serde_json::from_str(r#"{"control":{"cc":7},"target":{"Param":"Volume"}}"#).unwrap();
        assert_eq!(minimal.max, 1.0);
        assert_eq!(minimal.takeover, MidiTakeover::Pickup);
        assert_eq!(minimal.mode, MidiLearnMode::Absolute);
        assert!(minimal.port.is_empty());
        assert_eq!(minimal.channel, None);
    }

    #[test]
    fn realistic_alsa_names_split_stable_identity_from_live_address() {
        for (raw, stable, address) in [
            (
                "Midi Through:Midi Through Port-0 14:0",
                "Midi Through:Midi Through Port-0",
                Some("14:0"),
            ),
            (
                "UX18 virtual A:Keys 128:0",
                "UX18 virtual A:Keys",
                Some("128:0"),
            ),
            ("AIR 192 6:MIDI 1 24:0", "AIR 192 6:MIDI 1", Some("24:0")),
            ("Plain Port", "Plain Port", None),
            ("Spaced Name 12:34", "Spaced Name", Some("12:34")),
            ("not an address a:b", "not an address a:b", None),
            ("Trailing 1:", "Trailing 1:", None),
        ] {
            assert_eq!(split_midi_port_address(raw), (stable, address), "{raw}");
            assert_eq!(stable_midi_port_name(raw), stable);
        }
    }

    #[test]
    fn mappings_match_after_reconnection_renumbering_and_old_saved_addresses() {
        let mut saved = mapping(MidiLearnMode::Absolute, MidiTakeover::Jump);
        saved.port = "UX18 virtual A:Keys".into();
        // The live controller renumbered from 128:0 to 133:1.
        assert!(saved.matches("UX18 virtual A:Keys 133:1", 2, MidiControl::Cc(7)));
        assert!(!saved.matches("UX18 virtual B:Keys 133:1", 2, MidiControl::Cc(7)));
        // A project saved by older code carried the live address.
        saved.port = "UX18 virtual A:Keys 128:0".into();
        assert!(saved.matches("UX18 virtual A:Keys 133:1", 2, MidiControl::Cc(7)));
        assert!(
            saved.describe().starts_with("UX18 virtual A:Keys · CH 3"),
            "{}",
            saved.describe()
        );
    }

    #[test]
    fn track_port_filter_follows_the_renumbered_port_but_not_another() {
        let filter = TrackMidiInput {
            port: Some("UX18 virtual A:Keys 128:0".into()),
            channel: Some(1),
        };
        assert!(filter.accepts("UX18 virtual A:Keys 140:0", 1));
        assert!(!filter.accepts("UX18 virtual A:Keys 140:0", 2));
        assert!(!filter.accepts("UX18 virtual B:Keys 140:0", 1));
    }

    #[test]
    fn the_generic_template_maps_knobs_faders_and_transport() {
        let mappings = generic_controller_template(
            "Controller",
            &[(11, 0), (11, 1), (11, 2)],
            &[AutomationTarget::Volume, AutomationTarget::Pan],
        );
        assert_eq!(
            mappings
                .iter()
                .filter(|m| matches!(m.control, MidiControl::Cc(n) if (21..=28).contains(&n)))
                .count(),
            3
        );
        assert_eq!(
            mappings
                .iter()
                .filter(|m| matches!(m.target, MidiTarget::Param(_)))
                .count(),
            5
        );
        assert_eq!(
            mappings
                .iter()
                .filter(|m| matches!(m.control, MidiControl::Note(_)))
                .count(),
            8
        );
        assert!(mappings.iter().all(|m| m.port == "Controller"));
        assert!(
            mappings
                .iter()
                .any(|m| m.target == MidiTarget::Param(AutomationTarget::Volume))
        );
        assert!(
            mappings
                .iter()
                .any(|m| m.target == MidiTarget::Transport(TransportAction::Play))
        );
    }
}
