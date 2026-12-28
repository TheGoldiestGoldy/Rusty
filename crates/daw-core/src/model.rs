// SPDX-License-Identifier: GPL-3.0-or-later
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::instruments::BuiltinInstrument;
use crate::plugin_state::PluginStateBlob;
use crate::scales::ScaleDefinition;
use crate::time::{MusicalTime, Tempo, TempoMap, TimeSignature};

/// Data-only model. These types are not the audio-thread's processing graph.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    /// File format version (see `migrate.rs`). Files from before versioning
    /// have none and read as 0; saving always writes the current version.
    #[serde(default)]
    pub schema_version: u32,
    pub name: String,
    pub tempo_map: TempoMap,
    pub time_signature: TimeSignature,
    /// Bar-indexed changes following the initial signature. The first bar is zero.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "crate::meter::deserialize_changes"
    )]
    pub meter_changes: Vec<(u32, TimeSignature)>,
    pub global_scale: Option<ScaleDefinition>,
    #[serde(default)]
    pub metronome_enabled: bool,
    /// Persisted metronome level, independent of the master mixer.
    /// Missing values in older projects default to the original full level.
    #[serde(default = "default_metronome_volume")]
    pub metronome_volume: f32,
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub count_in_bars: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub punch_range: Option<ArrangementLoop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<crate::session::Session>,
    /// Recorded mixer changes associated with Arrangement performance clips.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub session_mixes: Vec<crate::session_capture::CapturedSessionMix>,
    /// Arrangement loop bracket. Older projects have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrangement_loop: Option<ArrangementLoop>,
    /// Project swing. Older projects load straight (50%).
    #[serde(
        default,
        skip_serializing_if = "crate::groove::GrooveSettings::is_default"
    )]
    pub groove: crate::groove::GrooveSettings,
    /// The one project-wide output channel. Older projects deserialize a
    /// transparent unity-gain master with no inserts.
    #[serde(default)]
    pub master: MasterChannel,
    /// Arrangement locators. Old projects have none. Kept in musical ticks so
    /// they follow tempo changes; the UI sorts them when drawing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<Marker>,
    /// MIDI-learn mappings saved with the project (controller to normalized
    /// parameter or transport action). Older projects have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub midi_mappings: Vec<crate::midi_map::MidiMapping>,
    /// Which A/B side is active per device (schema 11). The comparison
    /// slots themselves are session state; only the active side is saved,
    /// so a reopened project shows the same side it was left on. Older
    /// projects have none and read as side A.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ab_sides: Vec<DeviceAbSide>,
    /// Always empty while a project is open. Older projects have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_plugin_values: Vec<crate::plugin_state::PendingPluginValues>,
    pub tracks: Vec<Track>,
}

/// One side of a device's live A/B comparison.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbSide {
    #[default]
    A,
    B,
}

impl AbSide {
    pub const fn label(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
        }
    }

    pub const fn toggled(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

/// Persisted active A/B side for one device on one track.
///
/// `device` is the effect, MIDI-effect or plug-in stable uid; a track's
/// instrument uses [`crate::INSTRUMENT_DEVICE`] (0). A missing entry means
/// side A, so old projects need no data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceAbSide {
    pub track: u64,
    pub device: u64,
    #[serde(default)]
    pub side: AbSide,
}

/// A named Arrangement locator. The stable `id` survives renames and moves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub id: u64,
    /// Musical position, so a marker stays with the bar it was placed on.
    pub at: MusicalTime,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: TimelineColor,
}

/// The Midnight Ember timeline palette shared by markers and clip overrides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimelineColor {
    #[default]
    Ember,
    Amber,
    Sky,
    Mint,
    Rose,
}

impl TimelineColor {
    pub const ALL: [Self; 5] = [Self::Ember, Self::Amber, Self::Sky, Self::Mint, Self::Rose];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Ember => "Ember",
            Self::Amber => "Amber",
            Self::Sky => "Sky",
            Self::Mint => "Mint",
            Self::Rose => "Rose",
        }
    }

    /// Next colour in the palette (used when adding markers without a picker).
    pub const fn next(self) -> Self {
        match self {
            Self::Ember => Self::Amber,
            Self::Amber => Self::Sky,
            Self::Sky => Self::Mint,
            Self::Mint => Self::Rose,
            Self::Rose => Self::Ember,
        }
    }
}

/// Crossfade gain law between two overlapping audio clips.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CrossfadeCurve {
    /// Sine/cosine pair. Sums to unity for uncorrelated material; correlated
    /// material sums to a documented boost of up to +3 dB at the midpoint.
    #[default]
    EqualPower,
    /// Straight complementary ramps.
    Linear,
}

fn is_zero_u8(value: &u8) -> bool {
    *value == 0
}

/// At most this many return channels ("A Return" … "H Return").
pub const MAX_RETURNS: usize = 8;

/// Project-wide output channel, separate from ordinary clip-owning tracks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MasterChannel {
    #[serde(default = "default_master_volume")]
    pub volume: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<BuiltinEffect>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automation: Vec<AutomationLane>,
}

impl Default for MasterChannel {
    fn default() -> Self {
        Self {
            volume: default_master_volume(),
            effects: Vec::new(),
            automation: Vec::new(),
        }
    }
}

fn default_master_volume() -> f32 {
    1.0
}

/// Loop bracket on the Arrangement timeline, in musical time so it follows
/// tempo changes. Playback wraps from `end` back to `start` while enabled.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArrangementLoop {
    pub start: MusicalTime,
    pub end: MusicalTime,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

impl ArrangementLoop {
    /// A loop is only playable when it spans a positive length.
    pub fn is_valid(&self) -> bool {
        self.start.ticks() >= 0 && self.end.ticks() > self.start.ticks()
    }

    pub fn active(&self) -> bool {
        self.enabled && self.is_valid()
    }
}

fn default_metronome_volume() -> f32 {
    1.0
}

impl Project {
    pub fn new(name: impl Into<String>, initial_tempo: Tempo) -> Self {
        let name = name.into();
        Self {
            schema_version: crate::migrate::CURRENT_SCHEMA_VERSION,
            name,
            tempo_map: TempoMap::new(initial_tempo),
            time_signature: TimeSignature::default(),
            meter_changes: Vec::new(),
            global_scale: None,
            metronome_enabled: false,
            metronome_volume: default_metronome_volume(),
            count_in_bars: 0,
            punch_range: None,
            session: Some(crate::session::Session::default()),
            session_mixes: Vec::new(),
            arrangement_loop: None,
            groove: crate::groove::GrooveSettings::default(),
            master: MasterChannel::default(),
            markers: Vec::new(),
            midi_mappings: Vec::new(),
            ab_sides: Vec::new(),
            pending_plugin_values: Vec::new(),
            tracks: Vec::new(),
        }
    }

    /// The saved A/B side of one device (A when it has never been switched).
    pub fn ab_side(&self, track: u64, device: u64) -> AbSide {
        self.ab_sides
            .iter()
            .find(|entry| entry.track == track && entry.device == device)
            .map_or(AbSide::A, |entry| entry.side)
    }

    /// Persist the active A/B side of one device. Unchanged sides do not
    /// create an edit, so pressing the already-active side is a no-op. Side A
    /// is the default and keeps no entry, so untouched projects stay small.
    pub fn set_ab_side(&mut self, track: u64, device: u64, side: AbSide) -> bool {
        if let Some(position) = self
            .ab_sides
            .iter()
            .position(|entry| entry.track == track && entry.device == device)
        {
            if self.ab_sides[position].side == side {
                return false;
            }
            if side == AbSide::A {
                self.ab_sides.remove(position);
            } else {
                self.ab_sides[position].side = side;
            }
            return true;
        }
        if side == AbSide::A {
            return false;
        }
        self.ab_sides.push(DeviceAbSide {
            track,
            device,
            side,
        });
        true
    }

    /// Drop A/B sides whose track or device no longer exists. Called after a
    /// load so deleted devices do not leave stale state.
    pub fn prune_ab_sides(&mut self) {
        self.ab_sides.retain(|entry| {
            self.tracks.iter().any(|track| {
                track.id == entry.track
                    && (track
                        .effects
                        .iter()
                        .any(|effect| effect.uid == entry.device)
                        || track
                            .midi_effects
                            .iter()
                            .any(|effect| effect.uid == entry.device)
                        || track
                            .live_inserts
                            .iter()
                            .any(|insert| insert.uid == entry.device)
                        || track
                            .racks
                            .iter()
                            .any(|rack| rack.contains_device(entry.device))
                        || (entry.device == crate::params::INSTRUMENT_DEVICE
                            && track.instrument.is_some()))
            }) || self
                .master
                .effects
                .iter()
                .any(|effect| effect.uid == entry.device)
        });
    }

    /// Stable seed shared by MIDI randomizers in playback and export.
    /// It is derived from the project identity rather than persisted, keeping
    /// old project JSON byte-compatible when no MIDI FX are present.
    pub fn midi_fx_seed(&self) -> u64 {
        midi_fx_seed_for_name(&self.name)
    }

    pub fn track_mut(&mut self, id: u64) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|track| track.id == id)
    }

    /// Give every plug-in insert a uid unique within its track. Returns
    /// whether anything changed.
    pub fn ensure_insert_uids(&mut self) -> bool {
        let mut changed = false;
        for track in &mut self.tracks {
            let mut seen = std::collections::HashSet::new();
            let mut ambiguous = std::collections::HashSet::new();
            let mut reserved = std::collections::HashSet::new();
            if let Some(order) = &track.device_chain {
                for insert in &track.live_inserts {
                    if !reserved.insert(insert.uid) {
                        ambiguous.insert(insert.uid);
                    }
                }
                reserved.extend(order.instrument);
                reserved.extend(order.effects.iter().filter_map(|effect| match effect {
                    TrackEffectRef::Plugin(uid) => Some(*uid),
                    TrackEffectRef::Builtin(_) | TrackEffectRef::Rack(_) => None,
                }));
            }
            for rack in &track.racks {
                rack.visit_ids(&mut |uid| {
                    reserved.insert(uid);
                });
            }
            for insert in &mut track.live_inserts {
                if insert.uid == 0 || ambiguous.contains(&insert.uid) || !seen.insert(insert.uid) {
                    insert.uid = std::iter::repeat_with(fresh_effect_uid)
                        .find(|uid| !reserved.contains(uid) && seen.insert(*uid))
                        .unwrap();
                    changed = true;
                }
            }
        }
        changed
    }

    /// Repair missing or ambiguous native device IDs. Unique IDs are kept.
    pub fn ensure_effect_uids(&mut self) -> bool {
        let mut counts = std::collections::HashMap::new();
        for uid in self
            .tracks
            .iter()
            .flat_map(Track::native_device_uids)
            .chain(self.master.effects.iter().map(|effect| effect.uid))
        {
            *counts.entry(uid).or_insert(0_u32) += 1;
        }
        let mut reserved = self.reserved_device_uids();
        let mut next = 1..;
        let mut changed = false;
        for uid in self
            .tracks
            .iter_mut()
            .flat_map(|track| {
                track
                    .effects
                    .iter_mut()
                    .map(|effect| &mut effect.uid)
                    .chain(track.midi_effects.iter_mut().map(|effect| &mut effect.uid))
                    .chain(
                        track
                            .instrument
                            .iter_mut()
                            .filter(|instrument| instrument.native_device().is_some())
                            .map(|instrument| &mut instrument.uid),
                    )
            })
            .chain(self.master.effects.iter_mut().map(|effect| &mut effect.uid))
        {
            if *uid == 0 || counts[uid] > 1 {
                // Retire every occurrence of an ambiguous UID. Reserving lane
                // references prevents repaired devices from adopting orphan lanes.
                *uid = next.find(|candidate| reserved.insert(*candidate)).unwrap();
                changed = true;
            }
        }
        changed
    }

    fn reserved_device_uids(&self) -> std::collections::HashSet<u64> {
        let mut reserved: std::collections::HashSet<_> = self
            .tracks
            .iter()
            .flat_map(Track::native_device_uids)
            .chain(self.master.effects.iter().map(|effect| effect.uid))
            .chain(
                self.tracks
                    .iter()
                    .flat_map(|track| {
                        track.automation.iter().chain(
                            track
                                .clips
                                .iter()
                                .chain(track.session_slots.values())
                                .flat_map(|clip| {
                                    clip.envelopes.iter().map(|envelope| &envelope.lane)
                                }),
                        )
                    })
                    .chain(&self.master.automation)
                    .filter_map(|lane| lane.target.device_uid()),
            )
            .chain(
                self.tracks
                    .iter()
                    .filter_map(|track| track.device_chain.as_ref())
                    .flat_map(|chain| &chain.effects)
                    .filter_map(|entry| match entry {
                        TrackEffectRef::Builtin(uid) => Some(*uid),
                        TrackEffectRef::Plugin(_) => None,
                        TrackEffectRef::Rack(uid) => Some(*uid),
                    }),
            )
            .collect();
        for rack in self.tracks.iter().flat_map(|track| &track.racks) {
            rack.visit_ids(&mut |uid| {
                reserved.insert(uid);
            });
        }
        reserved
    }

    pub(crate) fn has_unique_native_device_uid(&self, uid: u64) -> bool {
        self.tracks
            .iter()
            .flat_map(Track::native_device_uids)
            .chain(self.master.effects.iter().map(|effect| effect.uid))
            .filter(|candidate| *candidate == uid)
            .take(2)
            .count()
            == 1
    }

    /// Give a copied track independent devices and remap its unambiguous lanes.
    pub fn rekey_copied_devices(&self, copy: &mut Track) {
        let mut reserved = self.reserved_device_uids();
        reserved.extend(copy.native_device_uids());
        reserved.extend(
            copy.automation
                .iter()
                .filter_map(|lane| lane.target.device_uid()),
        );
        let mut remap = std::collections::HashMap::new();
        for uid in copy
            .effects
            .iter_mut()
            .map(|effect| &mut effect.uid)
            .chain(copy.midi_effects.iter_mut().map(|effect| &mut effect.uid))
            .chain(
                copy.instrument
                    .iter_mut()
                    .filter(|instrument| instrument.native_device().is_some())
                    .map(|instrument| &mut instrument.uid),
            )
        {
            let fresh = std::iter::repeat_with(fresh_effect_uid)
                .find(|candidate| reserved.insert(*candidate))
                .unwrap();
            remap
                .entry(*uid)
                .and_modify(|mapped| *mapped = None)
                .or_insert(Some(fresh));
            *uid = fresh;
        }
        let mut rack_remap = std::collections::HashMap::new();
        reserved.extend(copy.live_inserts.iter().map(|insert| insert.uid));
        for rack in &copy.racks {
            rack.visit_ids(&mut |uid| {
                let fresh = std::iter::repeat_with(fresh_effect_uid)
                    .find(|candidate| reserved.insert(*candidate))
                    .expect("an unused device ID");
                rack_remap.insert(uid, fresh);
            });
        }
        for rack in &mut copy.racks {
            rack.rekey(&rack_remap);
        }
        if let Some(order) = &mut copy.device_chain {
            if let Some(uid) = &mut order.instrument_rack
                && let Some(fresh) = rack_remap.get(uid)
            {
                *uid = *fresh;
            }
            order.effects.retain_mut(|entry| match entry {
                TrackEffectRef::Builtin(uid) => {
                    if let Some(Some(fresh)) = remap.get(uid) {
                        *uid = *fresh;
                        true
                    } else {
                        false
                    }
                }
                TrackEffectRef::Plugin(_) => true,
                TrackEffectRef::Rack(uid) => {
                    if let Some(fresh) = rack_remap.get(uid) {
                        *uid = *fresh;
                        true
                    } else {
                        false
                    }
                }
            });
        }
        let clip_lanes = copy
            .clips
            .iter_mut()
            .chain(copy.session_slots.values_mut())
            .flat_map(|clip| clip.envelopes.iter_mut().map(|envelope| &mut envelope.lane));
        for lane in copy.automation.iter_mut().chain(clip_lanes) {
            match &mut lane.target {
                AutomationTarget::DeviceParam { device_uid, .. } if *device_uid != 0 => {
                    if let Some(fresh) = rack_remap
                        .get(device_uid)
                        .or_else(|| remap.get(device_uid).and_then(Option::as_ref))
                    {
                        *device_uid = *fresh;
                    }
                }
                AutomationTarget::PluginParam { insert_uid, .. } => {
                    if let Some(fresh) = rack_remap.get(insert_uid) {
                        *insert_uid = *fresh;
                    }
                }
                _ => {}
            }
        }
    }

    /// Reject malformed group and return routing before a project is played.
    /// Group buses form an acyclic hierarchy, and returns cannot feed back.
    pub fn validate_groups(&self) -> Result<(), &'static str> {
        if self
            .tracks
            .iter()
            .filter(|track| track.kind == TrackKind::Return)
            .count()
            > MAX_RETURNS
        {
            return Err("a project can have at most eight return channels");
        }
        for track in &self.tracks {
            if track.kind == TrackKind::Group
                && (!track.clips.is_empty() || !track.session_slots.is_empty())
            {
                return Err("group buses cannot contain clips");
            }
            if track.group_id.is_some() && self.group_of(track).is_none() {
                return Err("track references a missing or invalid group bus");
            }
            if track.kind == TrackKind::Group
                && self
                    .group_ancestors(track)
                    .any(|parent| parent.id == track.id)
            {
                return Err("group routing contains a cycle");
            }
            if (track.kind == TrackKind::Return
                && (!track.clips.is_empty() || !track.session_slots.is_empty()))
                || (matches!(track.kind, TrackKind::Return | TrackKind::Master)
                    && track.group_id.is_some())
            {
                return Err(
                    "return channels cannot contain clips, and returns and master cannot belong to groups",
                );
            }
            if matches!(track.kind, TrackKind::Return | TrackKind::Master)
                && !track.sends.is_empty()
            {
                return Err("return and master channels cannot feed return channels");
            }
            let mut destinations = std::collections::HashSet::new();
            for send in &track.sends {
                if !destinations.insert(send.return_id) {
                    return Err("a track cannot have duplicate sends to one return");
                }
                if !self.tracks.iter().any(|candidate| {
                    candidate.id == send.return_id && candidate.kind == TrackKind::Return
                }) {
                    return Err("send references a missing or invalid return channel");
                }
            }
        }
        self.validate_input_taps()
    }

    /// Includes every return edge, even if its send gain is zero. Master
    /// capture never feeds a track monitor, so it adds no dependency.
    pub fn routing_reaches(&self, from: u64, to: u64, extra: &[(u64, u64)]) -> bool {
        let mut pending = vec![from];
        let mut visited = std::collections::HashSet::new();
        while let Some(id) = pending.pop() {
            if id == to {
                return true;
            }
            if !visited.insert(id) {
                continue;
            }
            if let Some(track) = self.tracks.iter().find(|track| track.id == id) {
                pending.extend(track.group_id);
                if matches!(
                    track.kind,
                    TrackKind::Audio | TrackKind::Midi | TrackKind::Group
                ) {
                    pending.extend(self.returns().map(|track| track.id));
                }
            }
            pending.extend(
                self.tracks
                    .iter()
                    .filter_map(|track| match track.input_tap {
                        Some(AudioInputTap::Track { track_id, .. }) if track_id == id => {
                            Some(track.id)
                        }
                        _ => None,
                    }),
            );
            pending.extend(
                extra
                    .iter()
                    .filter_map(|&(source, target)| (source == id).then_some(target)),
            );
        }
        false
    }

    pub fn validate_input_taps(&self) -> Result<(), &'static str> {
        for track in &self.tracks {
            if track.input_tap.is_some() && track.kind != TrackKind::Audio {
                return Err("only audio tracks can select a track input");
            }
            if let Some(AudioInputTap::Track { track_id, .. }) = track.input_tap
                && self.routing_reaches(track.id, track_id, &[])
            {
                return Err("track input routing contains a cycle");
            }
        }
        Ok(())
    }

    /// The immediate parent bus of an audio, MIDI, or group track.
    pub fn group_of(&self, track: &Track) -> Option<&Track> {
        let id = track.group_id?;
        self.tracks
            .iter()
            .find(|candidate| candidate.id == id && candidate.kind == TrackKind::Group)
    }

    /// Walk from the immediate parent to the outermost bus. Bound the walk
    /// so invalid, not-yet-validated project data cannot loop indefinitely.
    pub fn group_ancestors(&self, track: &Track) -> impl Iterator<Item = &Track> {
        std::iter::successors(self.group_of(track), |group| self.group_of(group))
            .take(self.tracks.len())
    }

    /// Ctrl-click toggles one channel in the solo set. A plain click isolates
    /// that channel, or clears solo when it is already the only soloed channel.
    pub fn toggle_track_solo(&mut self, id: u64, additive: bool) {
        let Some(track) = self.tracks.iter().find(|track| track.id == id) else {
            return;
        };
        let enable = !track.solo || (!additive && self.tracks.iter().any(|t| t.id != id && t.solo));
        for track in &mut self.tracks {
            if track.id == id {
                track.solo = enable;
            } else if !additive {
                track.solo = false;
            }
        }
    }

    /// Whether a rack or any nested rack on this track sends a pad to a bus
    /// accepted by the predicate.
    pub fn has_drum_pad_output(
        &self,
        source: &Track,
        mut matches: impl FnMut(u64) -> bool,
    ) -> bool {
        let mut found = false;
        let mut visit = |instrument: &BuiltinInstrument| {
            if let Some(rack) = &instrument.drum_rack {
                found |= rack.pad_outputs.values().copied().any(&mut matches);
            }
        };
        if let Some(instrument) = &source.instrument {
            visit(instrument);
        }
        for rack in &source.racks {
            rack.visit_native_instruments(&mut visit);
        }
        found
    }

    fn track_or_group_soloed(&self, track: &Track) -> bool {
        track.solo || self.group_ancestors(track).any(|group| group.solo)
    }

    /// A discrete pad output follows its source mute and the solo of either
    /// endpoint, but its volume and pan are owned by the destination strip.
    pub fn drum_pad_output_audible(&self, source: &Track, destination: &Track) -> bool {
        !(source.muted || self.group_ancestors(source).any(|group| group.muted))
            && (!self
                .tracks
                .iter()
                .any(|track| track.solo && track.kind != TrackKind::Return)
                || self.track_or_group_soloed(source)
                || self.track_or_group_soloed(destination))
    }

    /// Children of a soloed group are audible; soloing one child suppresses
    /// unrelated tracks, including siblings. Parent mute always overrides solo.
    ///
    /// Returns are solo-safe: soloing a track keeps every return audible, so
    /// the soloed track is heard with its reverb. Soloing a return silences
    /// the other returns and, with no track soloed, cuts the tracks' direct
    /// outputs (see [`Self::direct_outputs_cut`]) while their sends still
    /// feed the soloed return.
    pub fn track_audible(&self, track: &Track) -> bool {
        if track.kind == TrackKind::Return {
            let any_return_solo = self
                .tracks
                .iter()
                .any(|t| t.kind == TrackKind::Return && t.solo);
            return !track.muted && (!any_return_solo || track.solo);
        }
        if track.muted || self.group_ancestors(track).any(|group| group.muted) {
            return false;
        }
        let any_solo = self
            .tracks
            .iter()
            .any(|t| t.solo && t.kind != TrackKind::Return);
        !any_solo
            || track.solo
            || self.group_ancestors(track).any(|group| group.solo)
            || (track.kind == TrackKind::Group
                && self.tracks.iter().any(|source| {
                    (source.solo
                        && self
                            .group_ancestors(source)
                            .any(|group| group.id == track.id))
                        || (self.track_or_group_soloed(source)
                            && self.has_drum_pad_output(source, |destination| {
                                destination == track.id
                                    || self
                                        .tracks
                                        .iter()
                                        .find(|candidate| {
                                            candidate.id == destination
                                                && candidate.kind == TrackKind::Group
                                        })
                                        .is_some_and(|bus| {
                                            self.group_ancestors(bus)
                                                .any(|group| group.id == track.id)
                                        })
                            }))
                }))
    }

    /// A return is soloed and no other track is: tracks and groups stop
    /// feeding the master directly, so only the soloed return is heard.
    pub fn direct_outputs_cut(&self) -> bool {
        let mut return_solo = false;
        for track in &self.tracks {
            if track.solo {
                if track.kind != TrackKind::Return {
                    return false;
                }
                return_solo = true;
            }
        }
        return_solo
    }

    /// Return channels in project order.
    pub fn returns(&self) -> impl Iterator<Item = &Track> {
        self.tracks.iter().filter(|t| t.kind == TrackKind::Return)
    }

    /// Name for a new return: "A Return" … "H Return", first free letter.
    /// `None` when the project already has [`MAX_RETURNS`].
    pub fn next_return_name(&self) -> Option<String> {
        if self.returns().count() >= MAX_RETURNS {
            return None;
        }
        ('A'..='H')
            .map(|letter| format!("{letter} Return"))
            .find(|name| !self.tracks.iter().any(|t| &t.name == name))
            .or_else(|| Some(format!("Return {}", self.returns().count() + 1)))
    }

    /// Linear gain of one send as it reaches its return. A post-fader send
    /// already carries the track's fader (and its mute and solo) in the
    /// graph; a pre-fader send skips the fader, so mute and solo apply here.
    pub fn send_gain(&self, track: &Track, send: &TrackSend) -> f32 {
        if send.pre_fader && !self.pre_fader_send_audible(track) {
            0.0
        } else {
            send.clamped_level()
        }
    }

    pub fn pre_fader_send_audible(&self, track: &Track) -> bool {
        self.track_audible(track)
    }

    /// Keep return channels below every other track (the Arrangement shows
    /// them at the bottom). Stable; returns whether anything moved.
    pub fn keep_returns_last(&mut self) -> bool {
        let first_return = self.tracks.iter().position(|t| t.kind == TrackKind::Return);
        let misplaced = first_return.is_some_and(|first| {
            self.tracks[first..]
                .iter()
                .any(|t| t.kind != TrackKind::Return)
        });
        if misplaced {
            self.tracks
                .sort_by_key(|track| track.kind == TrackKind::Return);
        }
        misplaced
    }

    /// The group's gain and pan are applied at the actual group graph node;
    /// this is only the direct source-level gain, not the full bus gain.
    pub fn source_gain(&self, track: &Track) -> f32 {
        if self.track_audible(track) {
            track.volume
        } else {
            0.0
        }
    }

    /// Previous marker strictly before `tick`, for the `,` navigation key.
    pub fn previous_marker_tick(&self, tick: i64) -> Option<i64> {
        self.markers
            .iter()
            .map(|marker| marker.at.ticks())
            .filter(|at| *at < tick)
            .max()
    }

    /// Next marker strictly after `tick`, for the `.` navigation key.
    pub fn next_marker_tick(&self, tick: i64) -> Option<i64> {
        self.markers
            .iter()
            .map(|marker| marker.at.ticks())
            .filter(|at| *at > tick)
            .min()
    }

    /// The marker pair surrounding `tick`, used by "Loop between markers".
    /// A rejected pair leaves the transport's loop untouched.
    pub fn marker_loop_around(&self, tick: i64) -> Option<(i64, i64)> {
        let mut before: Option<i64> = None;
        let mut after: Option<i64> = None;
        for marker in &self.markers {
            let at = marker.at.ticks();
            if at <= tick {
                before = Some(before.map_or(at, |current: i64| current.max(at)));
            } else {
                after = Some(after.map_or(at, |current: i64| current.min(at)));
            }
        }
        match (before, after) {
            (Some(start), Some(end)) if end > start => Some((start, end)),
            _ => None,
        }
    }

    /// Delete markers in `[start, end)` and shift later markers left by the
    /// deleted span, matching the insert/delete-time transaction.
    pub fn shift_markers_for_insert(&mut self, at: i64, length: i64) {
        for marker in &mut self.markers {
            if marker.at.ticks() >= at {
                marker.at = MusicalTime::from_ticks(marker.at.ticks().saturating_add(length));
            }
        }
    }

    pub fn shift_markers_for_delete(&mut self, start: i64, end: i64) {
        let length = end.saturating_sub(start);
        self.markers.retain(|marker| {
            let at = marker.at.ticks();
            at < start || at >= end
        });
        for marker in &mut self.markers {
            if marker.at.ticks() >= end {
                marker.at = MusicalTime::from_ticks(marker.at.ticks().saturating_sub(length));
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackKind {
    Audio,
    Midi,
    /// A real mix bus. Other tracks may route into it using `group_id`.
    Group,
    Return,
    Master,
}

/// Channel selection within a physical recording source. Legacy projects use
/// both inputs on a stereo source and the single input on a mono source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordInputChannels {
    #[default]
    Stereo,
    Mono1,
    Mono2,
}

impl RecordInputChannels {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stereo => "Stereo 1–2",
            Self::Mono1 => "Input 1 (Mono)",
            Self::Mono2 => "Input 2 (Mono)",
        }
    }

    pub const fn options(channel_count: usize) -> &'static [Self] {
        match channel_count {
            0 => &[],
            1 => &[Self::Mono1],
            _ => &[Self::Mono1, Self::Mono2, Self::Stereo],
        }
    }

    /// Resolve the legacy stereo default to the source's sole input when
    /// opening a mono device.
    pub const fn for_source(self, channel_count: usize) -> Self {
        match (self, channel_count) {
            (Self::Stereo, 1) => Self::Mono1,
            _ => self,
        }
    }

    pub const fn supported_by(self, channel_count: usize) -> bool {
        match self {
            Self::Mono1 => channel_count >= 1,
            Self::Mono2 | Self::Stereo => channel_count >= 2,
        }
    }

    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    /// Must be unique within a project; ID assignment is owned by the editor.
    pub id: u64,
    pub name: String,
    pub kind: TrackKind,
    pub clips: Vec<Clip>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub session_slots: std::collections::BTreeMap<u64, Clip>,
    pub volume: f32,
    pub pan: f32,
    /// Strip, clip and Session colour override. `None` follows the
    /// kind-and-position palette so old projects look unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<TimelineColor>,
    /// Optional routing to a group bus; old projects omit this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<u64>,
    /// Session mixer state. Defaults preserve pre-mute/solo JSON projects.
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub solo: bool,
    /// Built-in insert effects, in signal-flow order. Old sessions deserialize
    /// as a transparent empty rack.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<BuiltinEffect>,
    /// MIDI processors, in signal order before the instrument. Old projects
    /// deserialize as an empty chain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub midi_effects: Vec<MidiEffect>,
    /// Persisted capture source for this Audio track. `None` asks the app to
    /// choose the preferred physical input when a take starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_input: Option<String>,
    /// Stable PulseAudio source name. Legacy projects may only store a label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_input_id: Option<String>,
    #[serde(default, skip_serializing_if = "RecordInputChannels::is_default")]
    pub record_input_channels: RecordInputChannels,
    /// Stereo graph source. When set, physical input settings are dormant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tap: Option<AudioInputTap>,
    /// Isolated CLAP/VST3 inserts, in signal order. Bundle/class and optional
    /// opaque native state survive save/reopen, subject to plugin format
    /// support. When `device_chain` is absent, the first insert on a MIDI
    /// track is its instrument and the remaining inserts are effects.
    /// Projects written before maturity 3 stored
    /// one optional insert under `live_clap`; it loads as a one-item list.
    #[serde(
        default,
        rename = "live_inserts",
        alias = "live_clap",
        deserialize_with = "one_or_many_inserts",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub live_inserts: Vec<ClapLiveInsert>,
    /// Explicit instrument identity and mixed effect order. Absent for
    /// pre-v7 chains and for edits that can preserve their implicit order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_chain: Option<TrackDeviceChain>,
    /// Rack payloads. The device chain defines each top-level rack's signal position.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub racks: Vec<crate::device_rack::DeviceRack>,
    /// Built-in instrument rack assignment for MIDI tracks (SoundFont preset).
    /// `None` keeps the legacy built-in sine synth. Old projects deserialize as
    /// `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<BuiltinInstrument>,
    /// Arrangement automation lanes. Old projects have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automation: Vec<AutomationLane>,
    /// Per-track MIDI input filter: a port and/or channel. `None` follows the
    /// selected port on every channel. Old projects deserialize as `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_input: Option<crate::midi_map::TrackMidiInput>,
    /// Hardware MIDI output for this track, with an optional external
    /// instrument return and its latency offset. Old projects have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_out: Option<crate::midi_map::MidiOutRoute>,
    /// Record arm. REC captures into the armed Audio or MIDI track. Old
    /// projects have no armed track.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub armed: bool,
    /// Pitch-bend range in semitones, sent as RPN 0 to SoundFonts and read
    /// by the native devices. Old projects use the MIDI default of 2.
    #[serde(
        default = "default_bend_range",
        skip_serializing_if = "is_default_bend_range"
    )]
    pub pitch_bend_range: u8,
    /// Feeds into shared return channels. Phase A compiles post-fader sends;
    /// `pre_fader` is persisted for the dedicated tap slice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sends: Vec<TrackSend>,
    /// Frozen device-chain render, played instead of this track's devices.
    /// `None` is a normal live track; old projects load as `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen: Option<FrozenRender>,
    /// Loop-recorded passes on an Audio track, oldest first (schema 10).
    /// The main lane plays the comp: ordinary clips whose `take_id` names
    /// the pass they were cut from. Old projects have no take lanes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub take_lanes: Vec<TakeLane>,
    /// Arrangement hides the take lanes under the track when set.
    #[serde(default, skip_serializing_if = "is_false")]
    pub take_lanes_collapsed: bool,
}

/// One recorded loop pass. Its source file is never overwritten or reused
/// by another pass; comping and flattening only read it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TakeLane {
    /// Stable take identity, never reused within the project.
    pub id: u64,
    /// The pass as an ordinary audio clip over its project range.
    pub take: Clip,
    /// The pass was cut short by Stop or an input failure.
    #[serde(default, skip_serializing_if = "is_false")]
    pub partial: bool,
}

/// A frozen track's rendered device chain. The file holds the track's
/// pre-fader signal (instrument, effects and plug-ins, unity gain, centre
/// pan, no sends); playback runs it through the track's mixer as usual and
/// the devices stay unloaded. Old projects have none.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrozenRender {
    /// Hidden media file, relative to the project file when possible.
    pub path: PathBuf,
    /// Rendered stereo frames; the clip's length when the track was frozen.
    #[serde(default)]
    pub frames: u64,
}

/// The position of a track's recording source in its signal chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackTapStage {
    PreFx,
    PostFx,
    PostMixer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioInputTap {
    Track { track_id: u64, stage: TrackTapStage },
    Master,
}

/// One track's feed into a shared return channel.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrackSend {
    pub return_id: u64,
    /// Linear gain: 0 is silent and 1 is unity (the UI displays -inf..0 dB).
    pub level: f32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pre_fader: bool,
}

impl Track {
    pub(crate) fn native_device_uids(&self) -> impl Iterator<Item = u64> + '_ {
        self.effects
            .iter()
            .map(|effect| effect.uid)
            .chain(self.midi_effects.iter().map(|effect| effect.uid))
            .chain(
                self.instrument
                    .iter()
                    .filter(|instrument| instrument.native_device().is_some())
                    .map(|instrument| instrument.uid),
            )
    }
}

impl TrackSend {
    pub fn post_fader(return_id: u64, level: f32) -> Self {
        Self {
            return_id,
            level: if level.is_finite() {
                level.clamp(0.0, 1.0)
            } else {
                0.0
            },
            pre_fader: false,
        }
    }

    pub fn clamped_level(self) -> f32 {
        if self.level.is_finite() {
            self.level.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

fn default_bend_range() -> u8 {
    crate::controllers::DEFAULT_PITCH_BEND_RANGE
}

fn is_default_bend_range(value: &u8) -> bool {
    *value == crate::controllers::DEFAULT_PITCH_BEND_RANGE
}

/// Parameters a track automation lane can drive during Arrangement playback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AutomationTarget {
    /// Track fader gain, the same linear scale as `Track::volume` (0..=2).
    Volume,
    /// Track pan, -1 (left) ..= 1 (right).
    Pan,
    /// A parameter of one of the track's plug-in inserts (schema 4), as a
    /// normalized 0..=1 value. `insert_uid` is `ClapLiveInsert::uid`.
    PluginParam { insert_uid: u64, param_id: u32 },
    /// Normalized parameter of a native effect or instrument on this track.
    DeviceParam { device_uid: u64, param: u16 },
    /// Linear send level to a specific return (0..=1).
    Send { return_id: u64 },
    /// Master fader gain (0..=4), stored on the master channel.
    MasterVolume,
    /// Normalized parameter of a native effect on the master channel.
    MasterDevice { device_uid: u64, param: u16 },
}

impl AutomationTarget {
    fn device_uid(self) -> Option<u64> {
        match self {
            Self::DeviceParam { device_uid, .. } | Self::MasterDevice { device_uid, .. } => {
                Some(device_uid)
            }
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Volume => "VOLUME",
            Self::Pan => "PAN",
            Self::PluginParam { .. } => "PLUG-IN",
            Self::DeviceParam { .. } | Self::MasterDevice { .. } => "DEVICE",
            Self::Send { .. } => "SEND",
            Self::MasterVolume => "MASTER VOLUME",
        }
    }

    pub fn range(self) -> (f32, f32) {
        match self {
            Self::Volume => (0.0, 2.0),
            Self::MasterVolume => (0.0, 4.0),
            Self::Pan => (-1.0, 1.0),
            Self::PluginParam { .. }
            | Self::DeviceParam { .. }
            | Self::MasterDevice { .. }
            | Self::Send { .. } => (0.0, 1.0),
        }
    }

    pub fn clamp(self, value: f32) -> f32 {
        let (lo, hi) = self.range();
        if value.is_finite() {
            value.clamp(lo, hi)
        } else {
            lo.max(0.0).min(hi)
        }
    }
}

/// Signed curvature in [-1, 1]. Zero gives a straight line.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "f32", into = "f32")]
pub struct AutomationBend(f32);

impl TryFrom<f32> for AutomationBend {
    type Error = &'static str;

    fn try_from(bend: f32) -> Result<Self, Self::Error> {
        if (-1.0..=1.0).contains(&bend) {
            Ok(Self(bend))
        } else {
            Err("automation bend must be finite and between -1 and 1")
        }
    }
}

impl From<AutomationBend> for f32 {
    fn from(bend: AutomationBend) -> Self {
        bend.0
    }
}

/// Shape from this point to the following point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationSegment {
    #[default]
    Linear,
    Hold,
    Curve {
        bend: AutomationBend,
    },
}

impl AutomationSegment {
    fn is_linear(&self) -> bool {
        *self == Self::Linear
    }

    /// Interpolate between two points at progress in [0, 1]. Positive bends
    /// move earlier in the segment and negative bends move later.
    pub fn interpolate(self, left: f32, right: f32, progress: f32) -> f32 {
        match self {
            Self::Linear => left + (right - left) * progress,
            Self::Curve { bend } if bend.0 == 0.0 => left + (right - left) * progress,
            Self::Hold if progress < 1.0 => left,
            Self::Curve { bend } if progress < 1.0 => {
                let shaped = progress + bend.0 * progress * (1.0 - progress);
                left + (right - left) * shaped
            }
            _ => right,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutomationPoint {
    pub time: MusicalTime,
    pub value: f32,
    #[serde(default, skip_serializing_if = "AutomationSegment::is_linear")]
    pub segment: AutomationSegment,
}

/// Breakpoint envelope. Before the first point the first value holds, and
/// after the last point the last value holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AutomationLane {
    pub target: AutomationTarget,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub points: Vec<AutomationPoint>,
}

impl AutomationLane {
    pub fn new(target: AutomationTarget) -> Self {
        Self {
            target,
            enabled: true,
            points: Vec::new(),
        }
    }

    /// Insert or replace a point, keeping points sorted by time. Returns its index.
    pub fn set_point(&mut self, time: MusicalTime, value: f32) -> usize {
        let value = self.target.clamp(value);
        let time = MusicalTime::from_ticks(time.ticks().max(0));
        match self
            .points
            .binary_search_by_key(&time.ticks(), |p| p.time.ticks())
        {
            Ok(index) => {
                self.points[index].value = value;
                index
            }
            Err(index) => {
                self.points.insert(
                    index,
                    AutomationPoint {
                        time,
                        value,
                        segment: AutomationSegment::Linear,
                    },
                );
                index
            }
        }
    }

    /// Restore sort order after a point was dragged in time.
    pub fn sort(&mut self) {
        self.points.sort_by_key(|p| p.time.ticks());
        self.points.dedup_by_key(|p| p.time.ticks());
    }

    pub fn value_at(&self, time: MusicalTime) -> Option<f32> {
        let t = time.ticks();
        let first = self.points.first()?;
        if t <= first.time.ticks() {
            return Some(first.value);
        }
        for pair in self.points.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if t <= b.time.ticks() {
                let span = (b.time.ticks() - a.time.ticks()).max(1) as f32;
                let f = (t - a.time.ticks()) as f32 / span;
                // A Hold jumps on the right point, even when f32 rounding
                // would round an earlier tick's progress up to one.
                if a.segment == AutomationSegment::Hold && t < b.time.ticks() {
                    return Some(a.value);
                }
                return Some(a.segment.interpolate(a.value, b.value, f));
            }
        }
        self.points.last().map(|p| p.value)
    }

    /// Replace the recorded region `[start_tick, end_tick]` with `thinned`
    /// points, leaving every baseline point outside that region untouched
    /// (a touch write reconnects to the pre-existing curve on release).
    /// The segment shapes around the join survive: the approach into the
    /// region keeps the baseline shape, and the last recorded point takes
    /// the baseline shape of the approach out of it.
    pub fn merge_recorded_region(
        &mut self,
        baseline: &[AutomationPoint],
        start_tick: i64,
        end_tick: i64,
        thinned: &[(i64, f32)],
    ) {
        let mut points: Vec<AutomationPoint> = Vec::with_capacity(baseline.len() + thinned.len());
        let pre = baseline
            .iter()
            .filter(|point| point.time.ticks() < start_tick)
            .cloned()
            .collect::<Vec<_>>();
        let post = baseline
            .iter()
            .filter(|point| point.time.ticks() > end_tick)
            .cloned()
            .collect::<Vec<_>>();
        points.extend_from_slice(&pre);
        // The baseline point just before the region defines the shape that
        // approaches it; keep that shape on the last recorded point so a
        // Hold plateau reconnects as a hold instead of a surprise ramp.
        let approach = baseline
            .iter()
            .rev()
            .find(|point| point.time.ticks() <= end_tick)
            .map_or(AutomationSegment::Linear, |point| point.segment);
        let mut recorded: Vec<AutomationPoint> = thinned
            .iter()
            .map(|&(tick, value)| AutomationPoint {
                time: MusicalTime::from_ticks(tick.max(0)),
                value: self.target.clamp(value),
                segment: AutomationSegment::Linear,
            })
            .collect();
        if let Some(last) = recorded.last_mut() {
            last.segment = approach;
        }
        points.extend(recorded);
        points.extend_from_slice(&post);
        self.points = points;
        self.sort();
    }
}

/// Thin a recorded envelope of `(tick, value)` samples into the fewest points
/// that still stay within `tolerance` (in the value's own units) of every
/// input sample, at most one point per `min_tick_gap` ticks where the error
/// bound allows it. The first and last sample are always kept.
///
/// When a fast discontinuity cannot satisfy both constraints, the error bound
/// wins and a kept pair may sit closer than the gap: callers must preserve
/// that semantics instead of hiding the jump. Samples must be in
/// non-decreasing tick order.
///
/// This is the shared recording/thinning primitive behind Arrangement
/// automation gestures and the reuse hook for clip-owned envelope capture
/// (session clip envelopes are owned by a later assignment).
pub fn thinned_envelope_points(
    samples: &[(i64, f32)],
    min_tick_gap: i64,
    tolerance: f32,
) -> Vec<(i64, f32)> {
    if samples.is_empty() {
        return Vec::new();
    }
    // Collapse repeated ticks, keeping the newest value.
    let mut points: Vec<(i64, f32)> = Vec::with_capacity(samples.len());
    for &(tick, value) in samples {
        match points.last_mut() {
            Some(last) if last.0 == tick => last.1 = value,
            Some(last) => {
                debug_assert!(tick >= last.0, "recorded samples must be time ordered");
                points.push((tick, value));
            }
            None => points.push((tick, value)),
        }
    }
    if points.len() <= 2 {
        return points;
    }
    // Douglas-Peucker: keep the fewest points within `tolerance`.
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0_usize, points.len() - 1)];
    while let Some((lo, hi)) = stack.pop() {
        if hi - lo < 2 {
            continue;
        }
        let (t0, v0) = points[lo];
        let (t1, v1) = points[hi];
        let span = (t1 - t0).max(1) as f32;
        let mut worst = lo + 1;
        let mut worst_err = 0.0_f32;
        for (offset, &(tick, value)) in points.iter().enumerate().take(hi).skip(lo + 1) {
            let fraction = (tick - t0) as f32 / span;
            let error = (value - (v0 + (v1 - v0) * fraction)).abs();
            if error > worst_err {
                worst_err = error;
                worst = offset;
            }
        }
        if worst_err > tolerance {
            keep[worst] = true;
            stack.push((lo, worst));
            stack.push((worst, hi));
        }
    }
    let mut kept: Vec<(i64, f32)> = points
        .iter()
        .enumerate()
        .filter(|(index, _)| keep[*index])
        .map(|(_, point)| *point)
        .collect();
    // Minimum spacing pass: drop a kept point only when the tolerance still
    // covers every input sample it described.
    let deviation_ok = |from: (i64, f32), to: (i64, f32)| {
        let span = (to.0 - from.0).max(1) as f32;
        points.iter().all(|&(tick, value)| {
            tick < from.0 || tick > to.0 || {
                let fraction = (tick - from.0) as f32 / span;
                (value - (from.1 + (to.1 - from.1) * fraction)).abs() <= tolerance
            }
        })
    };
    let mut index = 1;
    while index + 1 < kept.len() {
        if kept[index].0 - kept[index - 1].0 < min_tick_gap
            && deviation_ok(kept[index - 1], kept[index + 1])
        {
            kept.remove(index);
            // The removal changed the pair on the left: re-check it.
            index = (index - 1).max(1);
        } else {
            index += 1;
        }
    }
    kept
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClapLiveInsert {
    /// Stable identity of this insert inside its track, for automation lanes
    /// (schema 4). Projects from before it get one in the v3 → v4 migration;
    /// new inserts get one from `Project::ensure_insert_uids`.
    #[serde(default, skip_serializing_if = "is_zero_uid")]
    pub uid: u64,
    pub bundle: PathBuf,
    #[serde(default)]
    pub class_id: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Opaque native plugin state captured from the isolated worker. Optional so
    /// projects written before state recall still load, and a missing or
    /// malformed blob never prevents the device (or project) from opening.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<PluginStateBlob>,
    /// The plug-in parameter last moved from Rusty (touch-to-arm for
    /// automation). The parameter values themselves live in `state`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_touched: Option<u32>,
    /// Optional key source for the plug-in's second audio input (CLAP) or
    /// aux input bus (VST3). Only `source_track` is used by the host: the key
    /// is sent unchanged on a separate input, never mixed into primary audio.
    /// Absent in projects written before external sidechains; no migration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidechain: Option<SidechainConfig>,
}

fn default_enabled() -> bool {
    true
}

fn is_zero_uid(uid: &u64) -> bool {
    *uid == 0
}

/// The uid the v3 → v4 migration gives an insert: fixed for its track and
/// place, so migrating the same file twice gives the same ids.
pub fn legacy_insert_uid(track_id: u64, index: usize) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in track_id
        .to_le_bytes()
        .into_iter()
        .chain((index as u64).to_le_bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash.max(1)
}

impl ClapLiveInsert {
    /// A stable identity for the plug-in instance this insert describes: the
    /// same value as long as the track, the insert's place in its chain, the
    /// bundle and the class stay the same, whatever else in the project
    /// changes. The saved state is deliberately not part of it, so tweaking
    /// the plug-in does not make it look like a different instance. A graph
    /// rebuild can use it to keep a running worker instead of respawning it.
    pub fn runtime_key(&self, track_id: u64, index: usize) -> u64 {
        // FNV-1a: fixed, so the value is the same in every run and build.
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mut feed = |bytes: &[u8]| {
            for byte in bytes.iter().copied().chain([0xff]) {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        };
        feed(&track_id.to_le_bytes());
        feed(&(index as u64).to_le_bytes());
        feed(self.bundle.as_os_str().as_encoded_bytes());
        feed(self.class_id.as_bytes());
        hash
    }
}

/// Accepts the new list, the old single insert, or null.
fn one_or_many_inserts<'de, D>(deserializer: D) -> Result<Vec<ClapLiveInsert>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Shape {
        Many(Vec<ClapLiveInsert>),
        One(Box<ClapLiveInsert>),
        None(()),
    }
    Ok(match Shape::deserialize(deserializer)? {
        Shape::Many(list) => list,
        Shape::One(one) => vec![*one],
        Shape::None(()) => Vec::new(),
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackDeviceChain {
    /// A native or SoundFont instrument lives in `Track::instrument`, not here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument_rack: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<TrackEffectRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackEffectRef {
    Builtin(u64),
    Plugin(u64),
    Rack(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrackEffectSlot {
    Builtin(usize),
    Plugin(usize),
    Rack(usize),
}

impl TrackDeviceChain {
    pub fn insert_effect(&mut self, effect: TrackEffectRef, before: Option<TrackEffectRef>) {
        let at = before
            .and_then(|before| self.effects.iter().position(|entry| *entry == before))
            .unwrap_or(self.effects.len());
        self.effects.insert(at, effect);
    }
}

impl Track {
    /// Optional external instrument, selected by explicit identity for v7
    /// chains and by slot zero only for legacy MIDI chains.
    pub fn live_instrument_index(&self) -> Option<usize> {
        if self.kind != TrackKind::Midi {
            return None;
        }
        let Some(chain) = &self.device_chain else {
            return (!self.live_inserts.is_empty()).then_some(0);
        };
        if chain.instrument_rack.is_some() {
            return None;
        }
        let uid = chain.instrument.filter(|uid| *uid != 0)?;
        if chain.effects.contains(&TrackEffectRef::Plugin(uid)) {
            return None;
        }
        let mut matches = self
            .live_inserts
            .iter()
            .enumerate()
            .filter(|(_, insert)| insert.uid == uid);
        let (index, _) = matches.next()?;
        matches.next().is_none().then_some(index)
    }

    /// Legacy helper: the external instrument on MIDI, first insert otherwise.
    pub fn live_clap(&self) -> Option<&ClapLiveInsert> {
        let slot = if self.kind == TrackKind::Midi {
            self.live_instrument_index()?
        } else {
            0
        };
        self.live_inserts.get(slot)
    }

    pub fn live_clap_mut(&mut self) -> Option<&mut ClapLiveInsert> {
        let slot = if self.kind == TrackKind::Midi {
            self.live_instrument_index()?
        } else {
            0
        };
        self.live_inserts.get_mut(slot)
    }

    pub fn effect_ref(&self, slot: TrackEffectSlot) -> TrackEffectRef {
        match slot {
            TrackEffectSlot::Builtin(index) => TrackEffectRef::Builtin(self.effects[index].uid),
            TrackEffectSlot::Plugin(index) => TrackEffectRef::Plugin(self.live_inserts[index].uid),
            TrackEffectSlot::Rack(index) => TrackEffectRef::Rack(self.racks[index].uid),
        }
    }

    /// Resolve saved references against current devices. Stale and duplicate
    /// references are ignored. Unlisted devices append in legacy order, and
    /// unlisted plug-ins never become instruments on an explicit chain.
    pub fn effect_slots(&self) -> Vec<TrackEffectSlot> {
        let instrument = self.live_instrument_index();
        let existing = (0..self.effects.len())
            .map(TrackEffectSlot::Builtin)
            .chain(
                (0..self.live_inserts.len())
                    .filter(|index| Some(*index) != instrument)
                    .map(TrackEffectSlot::Plugin),
            )
            .chain(
                self.racks
                    .iter()
                    .enumerate()
                    .filter(|(_, rack)| rack.kind == crate::device_rack::RackKind::Audio)
                    .map(|(index, _)| TrackEffectSlot::Rack(index)),
            );
        let Some(chain) = &self.device_chain else {
            return existing.collect();
        };
        let mut used = std::collections::HashSet::new();
        let by_ref = existing
            .clone()
            .map(|slot| (self.effect_ref(slot), slot))
            .collect::<std::collections::HashMap<_, _>>();
        let mut slots: Vec<_> = chain
            .effects
            .iter()
            .filter_map(|entry| by_ref.get(entry).copied())
            .filter(|slot| used.insert(*slot))
            .collect();
        slots.extend(existing.filter(|slot| used.insert(*slot)));
        slots
    }

    pub fn resolved_device_chain(&self) -> TrackDeviceChain {
        TrackDeviceChain {
            instrument: self
                .live_instrument_index()
                .map(|index| self.live_inserts[index].uid),
            instrument_rack: self
                .device_chain
                .as_ref()
                .and_then(|chain| chain.instrument_rack),
            effects: self
                .effect_slots()
                .into_iter()
                .map(|slot| self.effect_ref(slot))
                .collect(),
        }
    }

    pub fn has_interleaved_effects(&self) -> bool {
        if self.device_chain.is_none() {
            return false;
        }
        let mut saw_plugin = false;
        for slot in self.effect_slots() {
            match slot {
                TrackEffectSlot::Plugin(_) => saw_plugin = true,
                TrackEffectSlot::Builtin(_) if saw_plugin => return true,
                TrackEffectSlot::Builtin(_) | TrackEffectSlot::Rack(_) => {}
            }
        }
        false
    }

    pub fn remove_live_insert(&mut self, index: usize) {
        if index >= self.live_inserts.len() {
            return;
        }
        if Some(index) == self.live_instrument_index() && self.live_inserts.len() > 1 {
            self.device_chain = Some(self.resolved_device_chain());
        }
        let uid = self.live_inserts.remove(index).uid;
        if let Some(chain) = &mut self.device_chain {
            if chain.instrument == Some(uid) {
                chain.instrument = None;
            }
            chain
                .effects
                .retain(|entry| *entry != TrackEffectRef::Plugin(uid));
        }
    }

    pub fn validate_warp_maps(&self) -> Result<(), &'static str> {
        for clip in self
            .all_clips()
            .chain(self.take_lanes.iter().map(|lane| &lane.take))
        {
            if let ClipKind::Audio(audio) = &clip.kind
                && let Some(map) = audio.warp.as_ref().and_then(|warp| warp.map.as_ref())
            {
                let last = map.anchors.last().ok_or("warp map has no endpoints")?;
                map.validate(
                    audio.source_offset_frames,
                    last.source_frame,
                    clip.duration.ticks(),
                )?;
            }
        }
        Ok(())
    }

    /// Reject malformed saved note curves before playback or publication.
    /// Arrangement, Session and take-lane clips are all checked.
    pub fn validate_note_expression(&self) -> Result<(), &'static str> {
        for clip in self
            .all_clips()
            .chain(self.take_lanes.iter().map(|lane| &lane.take))
        {
            if let ClipKind::Midi(midi) = &clip.kind {
                if midi.midi_channel.is_some_and(|channel| channel >= 16) {
                    return Err("MIDI clip channel exceeds MIDI range");
                }
                for lane in &midi.controllers {
                    if lane.midi_channel.is_some_and(|channel| channel >= 16) {
                        return Err("MIDI controller lane channel exceeds MIDI range");
                    }
                }
                for note in &midi.notes {
                    let Some(expression) = &note.expression else {
                        continue;
                    };
                    if expression
                        .channel
                        .is_some_and(|channel| !(1..16).contains(&channel))
                    {
                        return Err("note expression channel must be a member channel 1-15");
                    }
                    let duration = note.duration.ticks();
                    for (points, limit) in [
                        (&expression.pitch, 16_383),
                        (&expression.pressure, 127),
                        (&expression.timbre, 127),
                    ] {
                        if points.len() > MAX_NOTE_EXPRESSION_POINTS {
                            return Err("note expression curve exceeds point limit");
                        }
                        if points
                            .iter()
                            .any(|point| point.tick < 0 || point.value > limit)
                            || points.windows(2).any(|pair| pair[0].tick >= pair[1].tick)
                        {
                            return Err("invalid note expression curve");
                        }
                        if points.iter().any(|point| point.tick > duration) {
                            return Err("note expression point outside note duration");
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn all_clips(&self) -> impl Iterator<Item = &Clip> {
        self.clips.iter().chain(self.session_slots.values())
    }
    pub fn all_clips_mut(&mut self) -> impl Iterator<Item = &mut Clip> {
        self.clips.iter_mut().chain(self.session_slots.values_mut())
    }
    /// Take identities and their clip IDs, which share the project ID space.
    pub fn take_ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.take_lanes
            .iter()
            .flat_map(|lane| [lane.id, lane.take.id])
    }
    pub fn playback_clips(&self, session: bool) -> impl Iterator<Item = &Clip> {
        self.clips
            .iter()
            .filter(move |_| !session)
            .chain(self.session_slots.values().filter(move |_| session))
    }

    pub fn new(id: u64, name: impl Into<String>, kind: TrackKind) -> Self {
        Self {
            id,
            name: name.into(),
            kind,
            clips: Vec::new(),
            session_slots: Default::default(),
            volume: 1.0,
            pan: 0.0,
            color: None,
            group_id: None,
            muted: false,
            solo: false,
            effects: Vec::new(),
            midi_effects: Vec::new(),
            record_input: None,
            record_input_id: None,
            record_input_channels: RecordInputChannels::default(),
            input_tap: None,
            live_inserts: Vec::new(),
            device_chain: None,
            instrument: None,
            automation: Vec::new(),
            midi_input: None,
            midi_out: None,
            armed: false,
            pitch_bend_range: default_bend_range(),
            sends: Vec::new(),
            frozen: None,
            take_lanes: Vec::new(),
            take_lanes_collapsed: false,
            racks: Vec::new(),
        }
    }
}

/// Original Slate Studio insert devices. These are real DSP effects, not
/// external plugin instances and not copies of another product's assets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BuiltinEffectKind {
    Eq3,
    Eq8,
    VocalReverb,
    GuitarReverb,
    /// Feed-forward peak compressor with a gain-reduction meter.
    Compressor,
    /// Tempo-synced stereo delay with filtered feedback and ping-pong.
    Delay,
    /// Resonant state-variable filter with drive and a synced LFO.
    Filter,
    /// Oversampled waveshaper with tone tilt.
    Saturator,
    /// Lookahead brickwall limiter.
    Limiter,
    /// Bit depth and sample-rate reducer.
    Bitcrusher,
    Chorus,
    /// Channel utility: gain, balance, width, mono, bass mono, phase,
    /// L/R swap and a DC filter.
    Utility,
    Convolution,
    PlateHall,
    Spectrum,
    Tuner,
    Gate,
    Transient,
    Glue,
    Multiband,
    DeEss,
    /// Swept short delay with feedback and an optional through-zero sweep.
    Flanger,
    /// Swept all-pass stages with feedback and stereo offset.
    Phaser,
    /// Level or balance modulation (AUTO PAN / TREMOLO).
    AutoPan,
}

/// MIDI processors that run before a MIDI track's instrument.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MidiEffectKind {
    Arp,
    Chord,
    Scale,
    NoteLength,
    Random,
    Velocity,
    Pitch,
}

impl MidiEffectKind {
    pub const ALL: [Self; 7] = [
        Self::Arp,
        Self::Chord,
        Self::Scale,
        Self::NoteLength,
        Self::Random,
        Self::Velocity,
        Self::Pitch,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Arp => "ARP",
            Self::Chord => "CHORD",
            Self::Scale => "SCALE",
            Self::NoteLength => "NOTE LEN",
            Self::Random => "RANDOM",
            Self::Velocity => "VELOCITY",
            Self::Pitch => "PITCH",
        }
    }
}

/// A persisted MIDI-FX device. Values are physical values described by
/// [`crate::params::midi_effect_params`]; the engine copies them to a fixed
/// real-time representation when the graph is compiled.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MidiEffect {
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub uid: u64,
    pub kind: MidiEffectKind,
    #[serde(default = "default_effect_enabled")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<f32>,
}

impl MidiEffect {
    pub fn new(kind: MidiEffectKind) -> Self {
        Self {
            uid: fresh_effect_uid(),
            kind,
            enabled: true,
            params: Self::default_params(kind).to_vec(),
        }
    }

    pub fn param_values(&self) -> Vec<f32> {
        let defaults = Self::default_params(self.kind);
        let mut values = defaults.to_vec();
        for (value, input) in values.iter_mut().zip(&self.params) {
            if input.is_finite() {
                *value = *input;
            }
        }
        values
    }

    pub fn value(&self, index: usize) -> f32 {
        self.param_values().get(index).copied().unwrap_or(0.0)
    }

    pub(crate) fn default_params(kind: MidiEffectKind) -> &'static [f32] {
        match kind {
            // rate division index (4 = 1/16), mode, gate, octaves, steps,
            // transpose, swing, hold, latch, velocity mode
            MidiEffectKind::Arp => &[
                4.0, 0.0, 0.8, 1.0, 1.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 125.0, 0.0, 100.0, 0.2, 0.0,
            ],
            // Six semitone intervals followed by in-key and strum ms.
            MidiEffectKind::Chord => &[
                4.0, 7.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0,
            ],
            // root, scale index (0 = chromatic), fold nearest, project scale.
            MidiEffectKind::Scale => &[0.0, 0.0, 1.0, 0.0],
            // free length ms, sync division index, note-off trigger, gate.
            MidiEffectKind::NoteLength => &[100.0, 4.0, 0.0, 1.0, 0.0],
            // chance, choices, interval, random/alternate mode, scale-aware.
            MidiEffectKind::Random => &[1.0, 1.0, 0.0, 0.0, 0.0],
            // drive, compand, output low, output high, random, curve.
            MidiEffectKind::Velocity => &[0.0, 0.0, 1.0, 127.0, 0.0, 0.0],
            // transpose, range low, range high.
            MidiEffectKind::Pitch => &[0.0, 0.0, 127.0],
        }
    }
}

const DEFAULT_MIDI_FX_SEED: u64 = 0x5255_5354_594d_4944;

pub(crate) fn midi_fx_seed_for_name(name: &str) -> u64 {
    let mut seed = DEFAULT_MIDI_FX_SEED;
    for byte in name.bytes() {
        seed ^= u64::from(byte);
        seed = seed.wrapping_mul(0x100_0000_01b3);
    }
    seed
}

impl BuiltinEffectKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Eq3 => "EQ3",
            Self::Eq8 => "EQ8",
            Self::VocalReverb => "Vocal Reverb",
            Self::GuitarReverb => "Guitar Reverb",
            Self::Compressor => "COMP",
            Self::Delay => "DELAY",
            Self::Filter => "FILTER",
            Self::Saturator => "SATURATOR",
            Self::Limiter => "LIMITER",
            Self::Bitcrusher => "BITCRUSH",
            Self::Chorus => "CHORUS",
            Self::Utility => "UTILITY",
            Self::Convolution => "convolution",
            Self::PlateHall => "plate / hall",
            Self::Spectrum => "spectrum",
            Self::Tuner => "tuner",
            Self::Gate => "gate",
            Self::Transient => "transient",
            Self::Glue => "glue",
            Self::Multiband => "multiband",
            Self::DeEss => "de-ess",
            Self::Flanger => "FLANGER",
            Self::Phaser => "PHASER",
            Self::AutoPan => "AUTO PAN",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BuiltinEffect {
    /// Stable identity of this insert within its track, so the UI and the
    /// engine can address it across reorders and graph rebuilds (live
    /// parameters, state-preserving swaps). Old projects have none (0); the
    /// loader assigns fresh ids ([`Project::ensure_effect_uids`]).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub uid: u64,
    pub kind: BuiltinEffectKind,
    /// Source label only. Module order and parameters are independently editable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mastering_recipe: Option<crate::mastering::MasteringRecipe>,
    #[serde(default = "default_effect_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub gains_db: [f32; 8],
    #[serde(default = "default_effect_wet")]
    pub wet: f32,
    #[serde(default = "default_effect_decay")]
    pub decay_s: f32,
    #[serde(default = "default_effect_tone")]
    pub tone: f32,
    /// Compressor threshold in dBFS.
    #[serde(default = "default_comp_threshold")]
    pub threshold_db: f32,
    /// Compressor ratio, N:1.
    #[serde(default = "default_comp_ratio")]
    pub ratio: f32,
    #[serde(default = "default_comp_attack")]
    pub attack_ms: f32,
    #[serde(default = "default_comp_release")]
    pub release_ms: f32,
    #[serde(default)]
    pub makeup_db: f32,
    /// COMP and GATE: detect from another track's signal instead of this one.
    /// Old projects omit it and keep the self-keyed compressor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidechain: Option<SidechainConfig>,
    /// DELAY, FILTER, SATURATOR, LIMITER and BITCRUSH knobs. Written only
    /// when changed; older files load the defaults.
    #[serde(default, skip_serializing_if = "crate::BeatFxParams::is_default")]
    pub beat: crate::BeatFxParams,
    /// UTILITY device knobs. Written only when changed.
    #[serde(default, skip_serializing_if = "crate::UtilityParams::is_default")]
    pub utility: crate::UtilityParams,
    /// Prepared spatial controls and an optional project-owned IR.
    #[serde(
        default,
        skip_serializing_if = "crate::spatial_fx::SpatialFxParams::is_default"
    )]
    pub spatial: crate::spatial_fx::SpatialFxParams,
    #[serde(default, skip_serializing_if = "DynamicsParams::is_default")]
    pub dynamics: DynamicsParams,
}

/// Optional native dynamics controls. Existing project payloads omit defaults.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DynamicsParams {
    pub gate_range: f32,
    pub gate_hold: f32,
    pub gate_hysteresis: f32,
    pub gate_lookahead: f32,
    pub transient_attack: f32,
    pub transient_sustain: f32,
    pub glue_range: f32,
    pub glue_clip: f32,
    pub mb_cross1: f32,
    pub mb_cross2: f32,
    pub mb_low_above: f32,
    pub mb_low_above_ratio: f32,
    pub mb_low_below: f32,
    pub mb_low_below_ratio: f32,
    pub mb_low_gain: f32,
    pub mb_low_solo: f32,
    pub mb_mid_above: f32,
    pub mb_mid_above_ratio: f32,
    pub mb_mid_below: f32,
    pub mb_mid_below_ratio: f32,
    pub mb_mid_gain: f32,
    pub mb_mid_solo: f32,
    pub mb_high_above: f32,
    pub mb_high_above_ratio: f32,
    pub mb_high_below: f32,
    pub mb_high_below_ratio: f32,
    pub mb_high_gain: f32,
    pub mb_high_solo: f32,
    pub mb_output: f32,
    pub de_ess_freq: f32,
    pub de_ess_range: f32,

    pub de_ess_listen: bool,
}
impl Default for DynamicsParams {
    fn default() -> Self {
        Self {
            gate_range: -80.0,
            gate_hold: 20.0,
            gate_hysteresis: 4.0,
            gate_lookahead: 0.0,
            transient_attack: 0.0,
            transient_sustain: 0.0,
            glue_range: 24.0,
            glue_clip: 0.0,
            mb_cross1: 200.0,
            mb_cross2: 2500.0,
            mb_low_above: 0.0,
            mb_low_above_ratio: 1.0,
            mb_low_below: -80.0,
            mb_low_below_ratio: 1.0,
            mb_low_gain: 0.0,
            mb_low_solo: 0.0,
            mb_mid_above: 0.0,
            mb_mid_above_ratio: 1.0,
            mb_mid_below: -80.0,
            mb_mid_below_ratio: 1.0,
            mb_mid_gain: 0.0,
            mb_mid_solo: 0.0,
            mb_high_above: 0.0,
            mb_high_above_ratio: 1.0,
            mb_high_below: -80.0,
            mb_high_below_ratio: 1.0,
            mb_high_gain: 0.0,
            mb_high_solo: 0.0,
            mb_output: 0.0,
            de_ess_freq: 6000.0,
            de_ess_range: 12.0,
            de_ess_listen: false,
        }
    }
}
impl DynamicsParams {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }
}

/// External key for a compressor or gate. The key is the source track's signal
/// after its own effects and before its fader, so a muted "ghost" kick
/// still ducks. A missing source track falls back to the self key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SidechainConfig {
    /// Track whose audio drives the detector (audio, MIDI or group track).
    pub source_track: u64,
    /// Key high-pass cutoff in Hz; 0 = off, otherwise 30..=500.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub hpf_hz: f32,
    /// Monitor the filtered key in place of the compressor output.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub listen: bool,
    /// Gain applied to the key before detection, in dB (-24..=24).
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub key_gain_db: f32,
}

impl SidechainConfig {
    pub fn new(source_track: u64) -> Self {
        Self {
            source_track,
            hpf_hz: 0.0,
            listen: false,
            key_gain_db: 0.0,
        }
    }
}

fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

pub(crate) fn uid_is_zero(uid: &u64) -> bool {
    *uid == 0
}

/// Process-wide source of device IDs, seeded from the clock so IDs from
/// different sessions are unlikely to meet in one project.
pub fn fresh_effect_uid() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut current = NEXT.load(Ordering::Relaxed);
    loop {
        let next = if current == 0 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |elapsed| elapsed.as_nanos() as u64);
            // Leave room above for the counter; never 0.
            (nanos >> 8).max(1) << 8
        } else {
            current
        };
        match NEXT.compare_exchange_weak(current, next + 1, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(actual) => current = actual,
        }
    }
}

fn is_zero_f32(value: &f32) -> bool {
    *value == 0.0
}

fn default_comp_threshold() -> f32 {
    -18.0
}
fn default_comp_ratio() -> f32 {
    4.0
}
fn default_comp_attack() -> f32 {
    10.0
}
fn default_comp_release() -> f32 {
    120.0
}

fn default_effect_enabled() -> bool {
    true
}
fn default_effect_wet() -> f32 {
    0.22
}
fn default_effect_decay() -> f32 {
    1.8
}
fn default_effect_tone() -> f32 {
    0.5
}

impl BuiltinEffect {
    pub fn new(kind: BuiltinEffectKind) -> Self {
        Self::with_uid(kind, fresh_effect_uid())
    }

    /// Obtain the same defaults without allocating a persistent device ID.
    /// This value must not be inserted into a project.
    pub(crate) fn defaults_for_metadata(kind: BuiltinEffectKind) -> Self {
        Self::with_uid(kind, 0)
    }

    fn with_uid(kind: BuiltinEffectKind, uid: u64) -> Self {
        Self {
            uid,
            kind,
            mastering_recipe: None,
            enabled: true,
            gains_db: [0.0; 8],
            wet: match kind {
                BuiltinEffectKind::GuitarReverb
                | BuiltinEffectKind::Convolution
                | BuiltinEffectKind::PlateHall => 0.30,
                BuiltinEffectKind::Delay => 0.25,
                BuiltinEffectKind::Chorus => 0.40,
                BuiltinEffectKind::Flanger | BuiltinEffectKind::Phaser => 0.5,
                BuiltinEffectKind::AutoPan => 1.0,
                BuiltinEffectKind::Gate
                | BuiltinEffectKind::Glue
                | BuiltinEffectKind::Saturator
                | BuiltinEffectKind::Bitcrusher => 1.0,
                _ => 0.22,
            },
            decay_s: match kind {
                BuiltinEffectKind::GuitarReverb => 2.1,
                BuiltinEffectKind::PlateHall => 1.3,
                _ => 1.8,
            },
            tone: if kind == BuiltinEffectKind::Convolution {
                0.25
            } else {
                0.5
            },
            threshold_db: match kind {
                BuiltinEffectKind::Gate => -40.,
                BuiltinEffectKind::Glue => -10.,
                BuiltinEffectKind::DeEss => -30.,
                _ => default_comp_threshold(),
            },
            ratio: if kind == BuiltinEffectKind::Glue {
                4.
            } else {
                default_comp_ratio()
            },
            attack_ms: match kind {
                BuiltinEffectKind::Gate => 0.5,
                BuiltinEffectKind::Multiband | BuiltinEffectKind::Glue => 10.,
                _ => default_comp_attack(),
            },
            release_ms: match kind {
                BuiltinEffectKind::Limiter => 100.0,
                BuiltinEffectKind::Gate => 150.,
                BuiltinEffectKind::Glue => 300.,
                BuiltinEffectKind::Multiband => 120.,
                _ => default_comp_release(),
            },
            makeup_db: 0.0,
            sidechain: None,
            beat: crate::BeatFxParams::default(),
            utility: crate::UtilityParams::default(),
            spatial: crate::spatial_fx::SpatialFxParams::default(),
            dynamics: DynamicsParams::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipEnvelope {
    pub lane: AutomationLane,
    /// Omitted for a curve linked to the length of its clip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_ticks: Option<std::num::NonZeroU64>,
}

impl ClipEnvelope {
    pub fn length(&self, clip_ticks: i64) -> i64 {
        self.loop_ticks.map_or(clip_ticks.max(1), |ticks| {
            i64::try_from(ticks.get()).unwrap_or(i64::MAX)
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: u64,
    pub start: MusicalTime,
    pub duration: MusicalTime,
    pub kind: ClipKind,
    pub scale_override: Option<ScaleDefinition>,
    /// Per-clip groove; when present it wins over the project swing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groove: Option<crate::groove::ClipGroove>,
    /// Per-clip colour override. `None` follows the track colour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<TimelineColor>,
    /// Clip-local automation, copied along with this clip.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub envelopes: Vec<ClipEnvelope>,
    /// Session lane playback retained by an Arrangement performance clip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_capture: Option<crate::session_capture::CapturedSessionClip>,
    /// The take lane this comp segment was cut from (schema 10). `None` for
    /// every other clip, including a flattened comp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take_id: Option<u64>,
}

impl Clip {
    /// The clip editor and playback share the original Session loop length
    /// even when the recorded region spans several loops or cuts one short.
    pub fn session_loop_ticks(&self) -> i64 {
        self.session_capture.as_ref().map_or_else(
            || self.duration.ticks().max(1),
            crate::session_capture::CapturedSessionClip::loop_duration,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ClipKind {
    Audio(AudioClip),
    Midi(MidiClip),
}

/// Time-stretch mode for an Audio clip. `Off` and `Repitch` keep the
/// varispeed path, bit-identical to before warp existed. `Tonal` and
/// `Texture` (a preset of the same stretcher) change length only through
/// the stretch ratio. `Beats` (schema 18) slices the source at its
/// transients and plays every slice at its original speed and pitch from
/// its warped position; it does not use the stretcher. The legacy
/// `AudioClip::warped` flag is not migrated to `Beats`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum WarpMode {
    #[default]
    Off,
    Repitch,
    Tonal,
    Texture,
    Beats,
}

/// Optional per-clip warp block, omitted when absent. Older builds ignore
/// it and play the clip unstretched, so a project with warp settings must
/// not be opened and saved by them without losing the block.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WarpSettings {
    pub mode: WarpMode,
    #[serde(default, skip_serializing_if = "is_false")]
    pub follow_tempo: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_bpm: Option<f64>,
    /// Source frames consumed per timeline frame, used when not following
    /// tempo. The clip's saved timeline length does not change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stretch_ratio: Option<f64>,
    /// Warp-owned pitch shift. Kept separate from the varispeed
    /// `AudioClip::pitch_semitones`, which keeps its meaning.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub pitch_semitones: f32,
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub fine_cents: f32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub formant_preserve: bool,
    /// Optional piecewise source-to-clip timeline map (schema 17). When absent,
    /// legacy ratio/follow-tempo behavior is preserved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<WarpMap>,
    /// Ties a saved warp to the frozen algorithm, preset, quantum and seed.
    /// A newer engine revision must never silently change saved output.
    #[serde(default = "default_warp_engine_rev")]
    pub engine_rev: u32,
}

/// Absolute source-frame / clip-local musical-time anchors for a warped clip.
/// The first and last anchors define the half-open source and timeline ranges.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WarpMap {
    pub sample_rate: u32,
    pub anchors: Vec<WarpAnchor>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarpAnchor {
    pub source_frame: u64,
    pub tick: i64,
}

impl WarpMap {
    /// Validate endpoints and strict monotonicity before storing or publishing.
    pub fn validate(
        &self,
        source_start: u64,
        source_end: u64,
        duration_ticks: i64,
    ) -> Result<(), &'static str> {
        if self.sample_rate == 0 {
            return Err("warp map sample rate must be positive");
        }
        if self.anchors.len() < 2 {
            return Err("warp map needs both endpoints");
        }
        if self.anchors[0]
            != (WarpAnchor {
                source_frame: source_start,
                tick: 0,
            })
            || self.anchors.last().copied()
                != Some(WarpAnchor {
                    source_frame: source_end,
                    tick: duration_ticks,
                })
        {
            return Err("warp map endpoints must match the clip trim and duration");
        }
        if source_end <= source_start || duration_ticks <= 0 {
            return Err("warp map range must be positive");
        }
        if self
            .anchors
            .windows(2)
            .any(|w| w[0].source_frame >= w[1].source_frame || w[0].tick >= w[1].tick)
        {
            return Err("warp map anchors must increase strictly on both axes");
        }
        Ok(())
    }

    /// Convert an absolute source frame at `rate` to clip-local ticks.
    pub fn source_to_tick(&self, source_frame: u64, rate: u32) -> Option<i64> {
        if rate == 0 || self.sample_rate == 0 {
            return None;
        }
        let rate = i128::from(rate);
        let x = i128::from(source_frame) * i128::from(self.sample_rate);
        let upper = self
            .anchors
            .partition_point(|a| i128::from(a.source_frame) * rate < x);
        let (a, b) = self.segment(upper)?;
        let x0 = i128::from(a.source_frame) * rate;
        let x1 = i128::from(b.source_frame) * rate;
        if !(x0..=x1).contains(&x) {
            return None;
        }
        let delta = (x - x0).checked_mul(i128::from(b.tick) - i128::from(a.tick))?;
        i64::try_from(i128::from(a.tick) + round_ratio(delta, x1 - x0)?).ok()
    }

    fn segment(&self, upper: usize) -> Option<(&WarpAnchor, &WarpAnchor)> {
        let end = upper.max(1);
        Some((self.anchors.get(end - 1)?, self.anchors.get(end)?))
    }

    /// Convert clip-local ticks to absolute source frames at `rate`.
    pub fn tick_to_source(&self, tick: i64, rate: u32) -> Option<u64> {
        if rate == 0 || self.sample_rate == 0 {
            return None;
        }
        let upper = self.anchors.partition_point(|a| a.tick < tick);
        let (a, b) = self.segment(upper)?;
        if !(a.tick..=b.tick).contains(&tick) {
            return None;
        }
        let span = i128::from(b.tick) - i128::from(a.tick);
        let delta = (i128::from(tick) - i128::from(a.tick))
            .checked_mul(i128::from(b.source_frame) - i128::from(a.source_frame))?;
        let source = i128::from(a.source_frame)
            .checked_mul(span)?
            .checked_add(delta)?;
        let scaled = source.checked_mul(i128::from(rate))?;
        u64::try_from(round_ratio(scaled, span * i128::from(self.sample_rate))?).ok()
    }

    /// Rebase a trimmed interval to tick zero, continuing the nearest edge slope
    /// when a trim reveals more source audio. The caller checks the media length.
    pub fn trimmed(&self, begin: i64, end: i64) -> Option<Self> {
        let duration = end.checked_sub(begin)?;
        let first = self.anchors.first()?;
        let last = self.anchors.last()?;
        self.validate(first.source_frame, last.source_frame, last.tick)
            .ok()?;
        let frame = |tick| {
            if (0..=last.tick).contains(&tick) {
                return self.tick_to_source(tick, self.sample_rate);
            }
            let (a, b) = if tick < 0 {
                self.segment(1)?
            } else {
                self.segment(self.anchors.len() - 1)?
            };
            let n = (i128::from(tick) - i128::from(a.tick))
                .checked_mul(i128::from(b.source_frame) - i128::from(a.source_frame))?;
            let shift = n.signum()
                * round_ratio(n.checked_abs()?, i128::from(b.tick) - i128::from(a.tick))?;
            u64::try_from(i128::from(a.source_frame) + shift).ok()
        };
        let source_start = frame(begin)?;
        let source_end = frame(end)?;
        let mut anchors = vec![WarpAnchor {
            source_frame: source_start,
            tick: 0,
        }];
        anchors.extend(
            self.anchors
                .iter()
                .filter(|a| a.tick > begin && a.tick < end)
                .map(|a| WarpAnchor {
                    source_frame: a.source_frame,
                    tick: a.tick - begin,
                }),
        );
        anchors.push(WarpAnchor {
            source_frame: source_end,
            tick: duration,
        });
        let result = Self {
            sample_rate: self.sample_rate,
            anchors,
        };
        result.validate(source_start, source_end, duration).ok()?;
        Some(result)
    }

    /// Fractional counterpart used when compiling a tempo-ramp render schedule.
    pub fn source_at_tick(&self, tick: f64, rate: u32) -> Option<f64> {
        if self.sample_rate == 0 || rate == 0 || !tick.is_finite() {
            return None;
        }
        let pair = self
            .anchors
            .windows(2)
            .find(|pair| tick >= pair[0].tick as f64 && tick <= pair[1].tick as f64)?;
        let t = (tick - pair[0].tick as f64) / (pair[1].tick - pair[0].tick) as f64;
        let source =
            pair[0].source_frame as f64 + t * (pair[1].source_frame - pair[0].source_frame) as f64;
        let scaled = source * f64::from(rate) / f64::from(self.sample_rate);
        (scaled.is_finite() && scaled >= 0.0).then_some(scaled)
    }
}

fn round_ratio(n: i128, d: i128) -> Option<i128> {
    if n < 0 || d <= 0 {
        return None;
    }
    Some(n.checked_add(d / 2)? / d)
}

/// Engine revision that saved warp settings were written against.
pub const WARP_ENGINE_REV: u32 = 2;

fn default_warp_engine_rev() -> u32 {
    // Files that omit the revision predate the pitch accuracy preset.
    1
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioClip {
    pub source: PathBuf,
    pub warped: bool,
    /// Frame offset into decoded source for non-destructive clip splitting.
    /// Defaults to zero for projects saved before the beta editor.
    #[serde(default)]
    pub source_offset_frames: u64,
    /// Sub-tick placement relative to the Arrangement clip start. A time
    /// offset keeps the placement when the project's output rate changes.
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub placement_offset_ns: i64,
    /// Linear non-destructive clip gain. 1.0 = source unchanged.
    #[serde(default = "audio_unity_gain")]
    pub gain: f32,
    /// Clip fades are stored in milliseconds so rate negotiation cannot alter
    /// their durations when an interface switches 44.1 <-> 48 kHz.
    #[serde(default)]
    pub fade_in_ms: u32,
    #[serde(default)]
    pub fade_out_ms: u32,
    /// Plays the clip's source range backwards (non-destructive). Fades still
    /// apply in timeline direction.
    #[serde(default, skip_serializing_if = "is_false")]
    pub reversed: bool,
    /// Varispeed repitch in semitones, -24..=24. Changes speed and length.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub pitch_semitones: f32,
    /// Varispeed fine tune in cents, -50..=50.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub fine_cents: f32,
    /// Crossfade against the previous overlapping clip on the same track.
    /// `None` (old projects) keeps the plain overlap sum, `Some(0)` fades the
    /// whole overlap and `Some(ms)` uses a shorter fade ending at the
    /// overlap's end. The editor enables it when a user creates an overlap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crossfade_in_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "is_equal_power")]
    pub crossfade_curve: CrossfadeCurve,
    /// Time-stretch settings. Omitted for ordinary clips.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warp: Option<WarpSettings>,
}

fn is_equal_power(curve: &CrossfadeCurve) -> bool {
    *curve == CrossfadeCurve::EqualPower
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

impl AudioClip {
    pub const PITCH_RANGE_ST: f32 = 24.0;
    pub const FINE_RANGE_CENTS: f32 = 50.0;

    /// A plain clip of `source`: unity gain, no fades, not reversed, no pitch.
    pub fn new(source: PathBuf) -> Self {
        Self {
            source,
            warped: false,
            warp: None,
            source_offset_frames: 0,
            placement_offset_ns: 0,
            gain: 1.0,
            fade_in_ms: 0,
            fade_out_ms: 0,
            reversed: false,
            pitch_semitones: 0.0,
            fine_cents: 0.0,
            crossfade_in_ms: None,
            crossfade_curve: CrossfadeCurve::EqualPower,
        }
    }

    /// True when the clip plays forward at the source speed.
    pub fn is_plain_playback(&self) -> bool {
        !self.reversed && self.playback_rate() == 1.0
    }

    /// Warp settings the engine can render for this clip. Only `Tonal`
    /// stretches, and only for a forward clip with no varispeed. Tempo
    /// following requires a valid source BPM; the caller applies project BPM.
    /// `None` keeps the clip on its existing path. The caller still needs a resident source.
    pub fn stretch_settings(&self) -> Option<&WarpSettings> {
        let warp = self.warp.as_ref()?;
        (matches!(warp.mode, WarpMode::Tonal | WarpMode::Texture)
            && (!warp.follow_tempo
                || warp
                    .source_bpm
                    .is_some_and(|bpm| bpm.is_finite() && bpm > 0.0))
            && !self.reversed
            && self.playback_rate() == 1.0)
            .then_some(warp)
    }

    /// Beats settings the engine can render for this clip: a forward clip
    /// with no varispeed and, when following tempo, a valid source BPM.
    /// `None` keeps the clip on its existing path. Beats never uses the
    /// stretcher, so it is not part of [`Self::stretch_settings`].
    pub fn beats_settings(&self) -> Option<&WarpSettings> {
        let warp = self.warp.as_ref()?;
        (warp.mode == WarpMode::Beats
            && (!warp.follow_tempo
                || warp
                    .source_bpm
                    .is_some_and(|bpm| bpm.is_finite() && bpm > 0.0))
            && !self.reversed
            && self.playback_rate() == 1.0)
            .then_some(warp)
    }

    /// Warp settings that move the clip's audio against the timeline (ratio,
    /// follow tempo or a saved map): a renderable stretch or Beats clip.
    pub fn timing_warp_settings(&self) -> Option<&WarpSettings> {
        self.stretch_settings().or_else(|| self.beats_settings())
    }

    /// True when the clip asks for a warp mode that changes its timing. If
    /// the clip's path cannot render it, the user is told and the clip plays
    /// unwarped.
    pub fn warp_requested(&self) -> bool {
        matches!(
            self.warp.as_ref().map(|warp| warp.mode),
            Some(WarpMode::Tonal | WarpMode::Texture | WarpMode::Beats)
        )
    }

    /// Source frames consumed per timeline frame: 2^((st + cents/100)/12).
    /// Always finite and within the clamped repitch range.
    pub fn playback_rate(&self) -> f64 {
        let st = if self.pitch_semitones.is_finite() {
            f64::from(self.pitch_semitones).clamp(-24.0, 24.0)
        } else {
            0.0
        };
        let cents = if self.fine_cents.is_finite() {
            f64::from(self.fine_cents).clamp(-50.0, 50.0)
        } else {
            0.0
        };
        2.0_f64.powf((st + cents / 100.0) / 12.0)
    }
}

fn audio_unity_gain() -> f32 {
    1.0
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MidiClip {
    pub notes: Vec<MidiNote>,
    /// CC, pitch-bend and aftertouch lanes. Old projects have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controllers: Vec<crate::controllers::ControllerLane>,
    /// Original MIDI channel of an imported clip; authored clips omit it and
    /// use the enclosing track/channel-zero routing. Expressed notes retain
    /// their own recorded member channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi_channel: Option<u8>,
    /// Editor view this clip reopens in on a DRUM RACK track: `Some(true)`
    /// step sequencer, `Some(false)` piano roll, `None` the default (steps).
    /// A UI preference only; playback ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_view: Option<bool>,
}

impl MidiClip {
    pub fn new(notes: Vec<MidiNote>) -> Self {
        Self {
            notes,
            controllers: Vec::new(),
            midi_channel: None,
            step_view: None,
        }
    }

    pub fn controller(
        &self,
        target: crate::controllers::ControllerTarget,
    ) -> Option<&crate::controllers::ControllerLane> {
        self.controllers.iter().find(|lane| lane.target == target)
    }

    /// The lane for `target`, created empty when missing.
    pub fn controller_mut(
        &mut self,
        target: crate::controllers::ControllerTarget,
    ) -> &mut crate::controllers::ControllerLane {
        let index = match self
            .controllers
            .iter()
            .position(|lane| lane.target == target)
        {
            Some(index) => index,
            None => {
                self.controllers
                    .push(crate::controllers::ControllerLane::new(target));
                self.controllers.len() - 1
            }
        };
        &mut self.controllers[index]
    }

    /// Exact channel-owned controller lane (recorded member gestures).
    pub fn controller_for_channel(
        &self,
        target: crate::controllers::ControllerTarget,
        midi_channel: Option<u8>,
    ) -> Option<&crate::controllers::ControllerLane> {
        self.controllers
            .iter()
            .find(|lane| lane.target == target && lane.midi_channel == midi_channel)
    }

    pub fn controller_mut_for_channel(
        &mut self,
        target: crate::controllers::ControllerTarget,
        midi_channel: Option<u8>,
    ) -> &mut crate::controllers::ControllerLane {
        let index = match self
            .controllers
            .iter()
            .position(|lane| lane.target == target && lane.midi_channel == midi_channel)
        {
            Some(index) => index,
            None => {
                let mut lane = crate::controllers::ControllerLane::new(target);
                lane.midi_channel = midi_channel;
                self.controllers.push(lane);
                self.controllers.len() - 1
            }
        };
        &mut self.controllers[index]
    }

    /// Drop lanes that no longer hold any point.
    pub fn prune_controllers(&mut self) {
        self.controllers.retain(|lane| !lane.points.is_empty());
    }
}

/// Optional STEP playback settings. The unshifted note stays on the grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StepPerformance {
    #[serde(skip_serializing_if = "StepPerformance::is_full_probability")]
    pub probability: u8,
    /// Signed offset in ticks, authored against the selected STEP division.
    #[serde(skip_serializing_if = "StepPerformance::is_zero_offset")]
    pub offset_ticks: i16,
    /// Original tick used for deterministic chance after committing groove.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probability_seed_tick: Option<i64>,
}

impl Default for StepPerformance {
    fn default() -> Self {
        Self {
            probability: 100,
            offset_ticks: 0,
            probability_seed_tick: None,
        }
    }
}

impl StepPerformance {
    fn is_full_probability(value: &u8) -> bool {
        *value == 100
    }

    fn is_zero_offset(value: &i16) -> bool {
        *value == 0
    }

    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Maximum authored points in one note-expression curve. Prevents a saved
/// project or History snapshot from carrying an unbounded expression vector.
pub const MAX_NOTE_EXPRESSION_POINTS: usize = 16_384;

/// A point in a note's expression curve, measured in ticks from note-on.
/// A point may sit at the note's end tick as a ramp endpoint; events at the
/// exclusive note end are not emitted by [`NoteExpression::events`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteExpressionPoint {
    pub tick: i64,
    pub value: u16,
}

/// The MIDI member channel and expression recorded for an individual note.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteExpression {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch: Vec<NoteExpressionPoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pressure: Vec<NoteExpressionPoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub timbre: Vec<NoteExpressionPoint>,
}

/// Append or update one expression point while keeping strictly increasing
/// non-negative ticks and the schema point bound. Equal values at different
/// ticks are retained because they anchor holds and discrete resets on
/// linearly interpolated curves. Once a curve reaches the bound, the final
/// point is advanced so later gestures still update the endpoint without
/// producing an unsaveable project.
pub fn push_note_expression_point(
    points: &mut Vec<NoteExpressionPoint>,
    tick: i64,
    value: u16,
) -> bool {
    if tick < 0 {
        return false;
    }
    if let Some(last) = points.last_mut() {
        if tick < last.tick {
            return false;
        }
        if tick == last.tick {
            last.value = value;
            return true;
        }
    }
    if points.len() < MAX_NOTE_EXPRESSION_POINTS {
        points.push(NoteExpressionPoint { tick, value });
    } else if let Some(last) = points.last_mut() {
        last.tick = tick;
        last.value = value;
    }
    true
}

/// A sample of a note-owned expression curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteExpressionKind {
    Pitch(u16),
    Pressure(u8),
    Timbre(u8),
}

impl NoteExpression {
    /// Densify linear curves on the control thread, preserving breakpoints.
    /// The end of the note is exclusive, matching MIDI note-off.
    pub fn events(&self, length: i64) -> Vec<(i64, NoteExpressionKind)> {
        fn append(
            out: &mut Vec<(i64, NoteExpressionKind)>,
            points: &[NoteExpressionPoint],
            length: i64,
            make: impl Fn(u16) -> NoteExpressionKind,
        ) {
            // Bound generated samples for very long notes while retaining
            // every authored breakpoint.
            let step = ((i128::from(length.max(0)) + 131_071) / 131_072)
                .max(i128::from(crate::controllers::CONTROLLER_RESOLUTION_TICKS))
                .min(i128::from(i64::MAX)) as i64;
            let mut last = None;
            for (index, point) in points.iter().enumerate() {
                if point.tick < 0 {
                    continue;
                }
                if point.tick >= length {
                    break;
                }
                let mut emit = |tick, value| {
                    if last != Some(value) {
                        out.push((tick, make(value)));
                        last = Some(value);
                    }
                };
                emit(point.tick, point.value);
                let Some(next) = points.get(index + 1) else {
                    continue;
                };
                if next.tick <= point.tick || next.value == point.value {
                    continue;
                }
                let span = i128::from(next.tick) - i128::from(point.tick);
                let mut tick = point.tick.saturating_add(step);
                while tick < next.tick && tick < length {
                    let offset = i128::from(tick) - i128::from(point.tick);
                    let delta = i128::from(next.value) - i128::from(point.value);
                    let value = (i128::from(point.value) + delta * offset / span)
                        .clamp(0, i128::from(u16::MAX)) as u16;
                    emit(tick, value);
                    let Some(next_tick) = tick.checked_add(step) else {
                        break;
                    };
                    tick = next_tick;
                }
            }
        }
        let mut out = Vec::new();
        // A member-channel note expression owns its full note state: an
        // omitted curve or a curve that starts after note-on means neutral,
        // not stale pitch/timbre/pressure from the previous note on that
        // channel. Master channel 0 keeps legacy channel-wide controller
        // behaviour.
        if length > 0 && matches!(self.channel, Some(channel) if (1..16).contains(&channel)) {
            let starts_at_onset = |points: &[NoteExpressionPoint]| {
                points
                    .iter()
                    .find(|point| point.tick >= 0)
                    .is_some_and(|point| point.tick == 0)
            };
            if !starts_at_onset(&self.pitch) {
                out.push((0, NoteExpressionKind::Pitch(8192)));
            }
            if !starts_at_onset(&self.timbre) {
                out.push((0, NoteExpressionKind::Timbre(64)));
            }
            if !starts_at_onset(&self.pressure) {
                out.push((0, NoteExpressionKind::Pressure(0)));
            }
        }
        append(&mut out, &self.pitch, length, |value| {
            NoteExpressionKind::Pitch(value.min(16_383))
        });
        append(&mut out, &self.timbre, length, |value| {
            NoteExpressionKind::Timbre(value.min(127) as u8)
        });
        append(&mut out, &self.pressure, length, |value| {
            NoteExpressionKind::Pressure(value.min(127) as u8)
        });
        out.sort_by_key(|event| event.0);
        out
    }

    /// Return the portion from start (inclusive) to end (exclusive), with
    /// point times rebased to the new note-on. A cut through a ramp carries
    /// its interpolated value to each boundary. Curves must be ordered.
    pub fn cropped(&self, start: i64, end: i64) -> Self {
        fn crop(points: &[NoteExpressionPoint], start: i64, end: i64) -> Vec<NoteExpressionPoint> {
            if end <= start {
                return Vec::new();
            }
            let mut out = Vec::new();
            if let Some(left) = points.iter().rfind(|point| point.tick < start) {
                let value = match points.iter().find(|point| point.tick >= start) {
                    Some(right) if right.tick > left.tick && right.tick > start => {
                        let span = i128::from(right.tick) - i128::from(left.tick);
                        let offset = i128::from(start) - i128::from(left.tick);
                        let delta = i128::from(right.value) - i128::from(left.value);
                        (i128::from(left.value) + delta * offset / span)
                            .clamp(0, i128::from(u16::MAX)) as u16
                    }
                    Some(right) if right.tick == start => right.value,
                    _ => left.value,
                };
                out.push(NoteExpressionPoint { tick: 0, value });
            }
            for point in points
                .iter()
                .filter(|point| point.tick >= start && point.tick < end)
            {
                let tick = point.tick.saturating_sub(start);
                if tick == 0 && !out.is_empty() {
                    out[0].value = point.value;
                } else {
                    out.push(NoteExpressionPoint {
                        tick,
                        value: point.value,
                    });
                }
            }
            // Keep a terminal point so a ramp cut before its next recorded
            // point retains the same slope up to the boundary.
            if let (Some(left), Some(right)) = (
                points.iter().rfind(|point| point.tick < end),
                points.iter().find(|point| point.tick >= end),
            ) {
                let span = i128::from(right.tick) - i128::from(left.tick);
                if span > 0 {
                    let offset = i128::from(end) - i128::from(left.tick);
                    let delta = i128::from(right.value) - i128::from(left.value);
                    let value = (i128::from(left.value) + delta * offset / span)
                        .clamp(0, i128::from(u16::MAX)) as u16;
                    out.push(NoteExpressionPoint {
                        tick: end.saturating_sub(start),
                        value,
                    });
                }
            }
            out
        }
        Self {
            channel: self.channel,
            pitch: crop(&self.pitch, start, end),
            pressure: crop(&self.pressure, start, end),
            timbre: crop(&self.timbre, start, end),
        }
    }

    /// Rescale curve ticks from one note length to another. Used by explicit
    /// MIDI time-stretch and length scaling so expression follows the note.
    pub fn scaled_to(&self, old_length: i64, new_length: i64) -> Self {
        fn scale(points: &[NoteExpressionPoint], old: i64, new: i64) -> Vec<NoteExpressionPoint> {
            if old <= 0 || new <= 0 {
                return Vec::new();
            }
            let mut out: Vec<NoteExpressionPoint> = Vec::with_capacity(points.len());
            for point in points {
                let tick = if point.tick == old {
                    new
                } else {
                    ((i128::from(point.tick) * i128::from(new) + i128::from(old) / 2)
                        / i128::from(old)) as i64
                }
                .max(0);
                if let Some(last) = out.last_mut() {
                    if tick < last.tick {
                        continue;
                    }
                    if tick == last.tick {
                        last.value = point.value;
                        continue;
                    }
                }
                out.push(NoteExpressionPoint {
                    tick,
                    value: point.value,
                });
            }
            out
        }
        Self {
            channel: self.channel,
            pitch: scale(&self.pitch, old_length, new_length),
            pressure: scale(&self.pressure, old_length, new_length),
            timbre: scale(&self.timbre, old_length, new_length),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiNote {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<NoteExpression>,
    #[serde(default, skip_serializing_if = "StepPerformance::is_default")]
    pub step: StepPerformance,
    pub pitch: u8,
    pub start: MusicalTime,
    pub duration: MusicalTime,
    pub velocity: u8,
    pub muted: bool,
}

#[cfg(test)]
mod tests {
    #[test]
    fn note_expression_curves_interpolate_and_keep_long_notes_bounded() {
        use super::{NoteExpression, NoteExpressionKind, NoteExpressionPoint};
        let expression = NoteExpression {
            channel: Some(1),
            pressure: vec![
                NoteExpressionPoint { tick: 0, value: 0 },
                NoteExpressionPoint {
                    tick: 960,
                    value: 96,
                },
            ],
            ..Default::default()
        };
        let events = expression.events(1920);
        assert!(events.contains(&(480, NoteExpressionKind::Pressure(48))));
        assert!(events.contains(&(960, NoteExpressionKind::Pressure(96))));
        let long = NoteExpression {
            pitch: vec![
                NoteExpressionPoint { tick: 0, value: 0 },
                NoteExpressionPoint {
                    tick: i64::MAX - 1,
                    value: 16_383,
                },
            ],
            ..Default::default()
        };
        assert!(long.events(i64::MAX).len() <= 131_074);
    }

    #[test]
    fn note_expression_channels_must_be_member_channels() {
        use super::{
            Clip, ClipKind, MidiClip, MidiNote, MusicalTime, NoteExpression, Track, TrackKind,
        };

        fn track_with_expression_channel(channel: u8) -> Track {
            let mut track = Track::new(1, "Keys", TrackKind::Midi);
            track.clips.push(Clip {
                id: 1,
                start: MusicalTime::from_ticks(0),
                duration: MusicalTime::from_ticks(960),
                kind: ClipKind::Midi(MidiClip {
                    notes: vec![MidiNote {
                        expression: Some(NoteExpression {
                            channel: Some(channel),
                            ..Default::default()
                        }),
                        step: Default::default(),
                        pitch: 60,
                        start: MusicalTime::from_ticks(0),
                        duration: MusicalTime::from_ticks(960),
                        velocity: 100,
                        muted: false,
                    }],
                    ..Default::default()
                }),
                scale_override: None,
                groove: None,
                color: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
            });
            track
        }

        assert_eq!(
            track_with_expression_channel(0).validate_note_expression(),
            Err("note expression channel must be a member channel 1-15")
        );
        assert_eq!(
            track_with_expression_channel(16).validate_note_expression(),
            Err("note expression channel must be a member channel 1-15")
        );
        for channel in 1..16u8 {
            assert!(
                track_with_expression_channel(channel)
                    .validate_note_expression()
                    .is_ok()
            );
        }
    }

    #[test]
    fn controller_lane_channel_validation_accepts_midi_range_only() {
        use super::{Clip, ClipKind, MidiClip, MusicalTime, TakeLane, Track, TrackKind};
        use crate::controllers::{ControllerLane, ControllerTarget};
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        let mut lane = ControllerLane::new(ControllerTarget::Cc(64));
        lane.start_at_first = true;
        let clip = Clip {
            id: 1,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(960),
            kind: ClipKind::Midi(MidiClip {
                controllers: vec![lane],
                ..Default::default()
            }),
            scale_override: None,
            groove: None,
            color: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
        };
        track.clips.push(clip.clone());
        for channel in 0..16u8 {
            if let ClipKind::Midi(midi) = &mut track.clips[0].kind {
                midi.controllers[0].midi_channel = Some(channel);
            }
            assert!(
                track.validate_note_expression().is_ok(),
                "channel {channel}"
            );
        }
        for channel in [16u8, 255] {
            if let ClipKind::Midi(midi) = &mut track.clips[0].kind {
                midi.controllers[0].midi_channel = Some(channel);
            }
            assert_eq!(
                track.validate_note_expression(),
                Err("MIDI controller lane channel exceeds MIDI range")
            );
        }
        if let ClipKind::Midi(midi) = &mut track.clips[0].kind {
            midi.controllers[0].midi_channel = Some(42);
        }
        let invalid = track.clips[0].clone();
        track.session_slots.insert(1, invalid.clone());
        assert!(track.validate_note_expression().is_err());
        track.session_slots.clear();
        track.take_lanes.push(TakeLane {
            id: 3,
            take: invalid,
            partial: false,
        });
        assert!(track.validate_note_expression().is_err());
    }

    #[test]
    fn note_expression_scaled_to_keeps_order_and_endpoint() {
        use super::{NoteExpression, NoteExpressionPoint};
        let expression = NoteExpression {
            channel: Some(4),
            pitch: vec![
                NoteExpressionPoint { tick: 0, value: 0 },
                NoteExpressionPoint {
                    tick: 480,
                    value: 4096,
                },
                NoteExpressionPoint {
                    tick: 960,
                    value: 16_383,
                },
            ],
            ..Default::default()
        };
        let scaled = expression.scaled_to(960, 1920);
        assert_eq!(
            scaled.pitch,
            vec![
                NoteExpressionPoint { tick: 0, value: 0 },
                NoteExpressionPoint {
                    tick: 960,
                    value: 4096,
                },
                NoteExpressionPoint {
                    tick: 1920,
                    value: 16_383,
                },
            ]
        );
        let tiny = expression.scaled_to(960, 1);
        assert!(
            tiny.pitch
                .windows(2)
                .all(|pair| pair[0].tick < pair[1].tick)
        );
        assert_eq!(tiny.pitch.last().unwrap().tick, 1);
    }

    #[test]
    fn member_expression_emits_neutral_missing_curves_and_push_bounds_points() {
        use super::{
            MAX_NOTE_EXPRESSION_POINTS, NoteExpression, NoteExpressionKind, NoteExpressionPoint,
            push_note_expression_point,
        };
        let partial = NoteExpression {
            channel: Some(3),
            pressure: vec![NoteExpressionPoint { tick: 0, value: 70 }],
            ..Default::default()
        };
        let events = partial.events(960);
        assert!(events.contains(&(0, NoteExpressionKind::Pitch(8192))));
        assert!(events.contains(&(0, NoteExpressionKind::Timbre(64))));
        assert!(events.contains(&(0, NoteExpressionKind::Pressure(70))));
        let master = NoteExpression {
            channel: None,
            pressure: vec![NoteExpressionPoint { tick: 0, value: 70 }],
            ..Default::default()
        };
        assert!(!master.events(960).iter().any(|event| matches!(
            event.1,
            NoteExpressionKind::Pitch(_) | NoteExpressionKind::Timbre(_)
        )));
        let delayed = NoteExpression {
            channel: Some(4),
            pitch: vec![NoteExpressionPoint {
                tick: 120,
                value: 10_000,
            }],
            ..Default::default()
        };
        let events = delayed.events(960);
        assert!(events.contains(&(0, NoteExpressionKind::Pitch(8192))));
        assert!(events.contains(&(120, NoteExpressionKind::Pitch(10_000))));
        assert!(events.contains(&(0, NoteExpressionKind::Timbre(64))));
        assert!(events.contains(&(0, NoteExpressionKind::Pressure(0))));
        let mut points = Vec::new();
        for tick in 0..=(MAX_NOTE_EXPRESSION_POINTS as i64 + 3) {
            assert!(push_note_expression_point(
                &mut points,
                tick,
                (tick % 2) as u16 * 16_383
            ));
        }
        assert_eq!(points.len(), MAX_NOTE_EXPRESSION_POINTS);
        assert!(points.windows(2).all(|pair| pair[0].tick < pair[1].tick));
        assert_eq!(
            points.last().unwrap().tick,
            MAX_NOTE_EXPRESSION_POINTS as i64 + 3
        );
    }

    #[test]
    fn warp_map_interpolates_both_directions_and_scales_sample_rate() {
        use super::{WarpAnchor, WarpMap};
        let map = WarpMap {
            sample_rate: 48_000,
            anchors: vec![
                WarpAnchor {
                    source_frame: 0,
                    tick: 0,
                },
                WarpAnchor {
                    source_frame: 64_000,
                    tick: 2_880,
                },
                WarpAnchor {
                    source_frame: 128_000,
                    tick: 3_840,
                },
                WarpAnchor {
                    source_frame: 256_000,
                    tick: 7_680,
                },
            ],
        };
        map.validate(0, 256_000, 7_680).unwrap();
        assert_eq!(map.source_to_tick(64_000, 48_000), Some(2_880));
        assert_eq!(map.tick_to_source(2_880, 48_000), Some(64_000));
        assert_eq!(map.source_to_tick(58_800, 44_100), Some(2_880));
        assert_eq!(map.tick_to_source(2_880, 44_100), Some(58_800));
        assert_eq!(map.tick_to_source(2, 44_100), Some(41));
        let right = map.trimmed(2_880, 7_680).unwrap();
        right.validate(64_000, 256_000, 4_800).unwrap();
        assert_eq!(right.tick_to_source(960, 48_000), Some(128_000));
        assert_eq!(map.tick_to_source(1_920, 48_000), Some(42_667));
    }

    #[test]
    fn warp_map_rejects_non_monotone_or_wrong_endpoints() {
        use super::{WarpAnchor, WarpMap};
        let mut map = WarpMap {
            sample_rate: 48_000,
            anchors: vec![
                WarpAnchor {
                    source_frame: 0,
                    tick: 0,
                },
                WarpAnchor {
                    source_frame: 100,
                    tick: 50,
                },
                WarpAnchor {
                    source_frame: 200,
                    tick: 100,
                },
            ],
        };
        assert!(map.validate(0, 200, 100).is_ok());
        map.anchors[1].tick = 0;
        assert!(map.validate(0, 200, 100).is_err());
        map.anchors[1].tick = 50;
        assert!(map.validate(1, 200, 100).is_err());
    }

    #[test]
    fn warp_map_survives_serialization_and_rejects_zero_rate_conversion() {
        use super::{WarpAnchor, WarpMap};
        let map = WarpMap {
            sample_rate: 48_000,
            anchors: vec![
                WarpAnchor {
                    source_frame: 0,
                    tick: 0,
                },
                WarpAnchor {
                    source_frame: 96_000,
                    tick: 3_840,
                },
            ],
        };
        let bytes = serde_json::to_vec(&map).unwrap();
        let reopened: WarpMap = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reopened, map);
        assert_eq!(map.source_to_tick(1, 0), None);
        assert_eq!(map.tick_to_source(1, 0), None);
    }

    #[test]
    fn audio_clip_warp_map_round_trips_as_an_optional_saved_field() {
        use super::{WarpAnchor, WarpMap};
        let mut clip = warp_clip(WarpMode::Tonal);
        let map = WarpMap {
            sample_rate: 48_000,
            anchors: vec![
                WarpAnchor {
                    source_frame: 0,
                    tick: 0,
                },
                WarpAnchor {
                    source_frame: 96_000,
                    tick: 3_840,
                },
            ],
        };
        clip.warp.as_mut().unwrap().map = Some(map.clone());
        let saved = serde_json::to_vec(&clip).unwrap();
        let reopened: AudioClip = serde_json::from_slice(&saved).unwrap();
        assert_eq!(reopened.warp.unwrap().map, Some(map));

        let mut legacy = warp_clip(WarpMode::Tonal);
        legacy.warp.as_mut().unwrap().map = None;
        let saved = serde_json::to_vec(&legacy).unwrap();
        assert!(
            !String::from_utf8(saved.clone())
                .unwrap()
                .contains("\"map\"")
        );
        let reopened: AudioClip = serde_json::from_slice(&saved).unwrap();
        assert_eq!(reopened.warp.unwrap().map, None);
    }

    fn warp_clip(mode: WarpMode) -> AudioClip {
        AudioClip {
            source: PathBuf::from("a.wav"),
            warped: false,
            warp: Some(WarpSettings {
                mode,
                follow_tempo: false,
                source_bpm: None,
                stretch_ratio: Some(1.5),
                pitch_semitones: 3.0,
                fine_cents: 0.0,
                formant_preserve: false,
                map: None,
                engine_rev: WARP_ENGINE_REV,
            }),
            source_offset_frames: 0,
            placement_offset_ns: 0,
            gain: 1.0,
            fade_in_ms: 0,
            fade_out_ms: 0,
            reversed: false,
            pitch_semitones: 0.0,
            fine_cents: 0.0,
            crossfade_in_ms: None,
            crossfade_curve: CrossfadeCurve::EqualPower,
        }
    }

    #[test]
    fn only_forward_tonal_clips_without_varispeed_stretch() {
        let tonal = warp_clip(WarpMode::Tonal);
        assert!(tonal.stretch_settings().is_some());
        assert!(tonal.warp_requested());

        let mut reversed = warp_clip(WarpMode::Tonal);
        reversed.reversed = true;
        assert!(reversed.stretch_settings().is_none());

        let mut varispeed = warp_clip(WarpMode::Tonal);
        varispeed.pitch_semitones = 2.0;
        assert!(varispeed.stretch_settings().is_none());

        let mut following = warp_clip(WarpMode::Tonal);
        following.warp.as_mut().unwrap().follow_tempo = true;
        following.warp.as_mut().unwrap().source_bpm = Some(90.0);
        assert!(following.stretch_settings().is_some());
        assert!(following.warp_requested());

        let mut missing_bpm = warp_clip(WarpMode::Tonal);
        missing_bpm.warp.as_mut().unwrap().follow_tempo = true;
        assert!(missing_bpm.stretch_settings().is_none());

        // Texture renders through the same voice with a tonality limit.
        let texture = warp_clip(WarpMode::Texture);
        assert!(texture.stretch_settings().is_some());
        assert!(texture.warp_requested());
        let mut texture_reversed = warp_clip(WarpMode::Texture);
        texture_reversed.reversed = true;
        assert!(texture_reversed.stretch_settings().is_none());

        for mode in [WarpMode::Off, WarpMode::Repitch] {
            let plain = warp_clip(mode);
            assert!(plain.stretch_settings().is_none());
            assert!(plain.timing_warp_settings().is_none());
            assert!(!plain.warp_requested());
        }
    }

    #[test]
    fn beats_clips_slice_instead_of_stretching_and_round_trip() {
        let beats = warp_clip(WarpMode::Beats);
        assert!(
            beats.stretch_settings().is_none(),
            "Beats never uses the stretcher"
        );
        assert!(beats.beats_settings().is_some());
        assert!(beats.timing_warp_settings().is_some());
        assert!(beats.warp_requested());
        assert!(warp_clip(WarpMode::Tonal).beats_settings().is_none());

        let mut reversed = warp_clip(WarpMode::Beats);
        reversed.reversed = true;
        assert!(reversed.beats_settings().is_none());
        let mut varispeed = warp_clip(WarpMode::Beats);
        varispeed.fine_cents = 10.0;
        assert!(varispeed.beats_settings().is_none());
        let mut missing_bpm = warp_clip(WarpMode::Beats);
        missing_bpm.warp.as_mut().unwrap().follow_tempo = true;
        assert!(missing_bpm.beats_settings().is_none());
        missing_bpm.warp.as_mut().unwrap().source_bpm = Some(90.0);
        assert!(missing_bpm.beats_settings().is_some());

        let json = serde_json::to_string(&beats).unwrap();
        assert!(json.contains("\"mode\":\"Beats\""), "{json}");
        assert_eq!(serde_json::from_str::<AudioClip>(&json).unwrap(), beats);
        // The legacy flag keeps its meaning: it does not select Beats.
        let legacy: AudioClip =
            serde_json::from_str(r#"{"source":"a.wav","warped":true}"#).unwrap();
        assert!(legacy.warp.is_none() && !legacy.warp_requested());
    }

    #[test]
    fn warp_block_is_omitted_when_absent_and_keeps_varispeed_fields() {
        let mut plain = warp_clip(WarpMode::Off);
        plain.warp = None;
        plain.pitch_semitones = -2.0;
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("\"warp\""));
        assert!(json.contains("pitch_semitones"));
    }

    use super::*;

    #[test]
    fn old_audio_projects_keep_unity_gain_without_fades() {
        let old = r#"{"source":"old-recording.wav","warped":false,"source_offset_frames":0}"#;
        let audio: AudioClip = serde_json::from_str(old).unwrap();
        assert_eq!(audio.gain, 1.0);
        assert_eq!(audio.fade_in_ms, 0);
        assert_eq!(audio.fade_out_ms, 0);
        assert_eq!(
            audio.crossfade_in_ms, None,
            "legacy overlaps keep the plain sum"
        );
        let serialized = serde_json::to_string(&audio).unwrap();
        assert!(!serialized.contains("crossfade"));
        let restored: AudioClip = serde_json::from_str(&serialized).unwrap();
        assert_eq!(restored, audio);
    }

    #[test]
    fn group_bus_routes_solo_and_mute_without_changing_old_json() {
        let mut p = Project::new("Groups", Tempo::default());
        let mut group = Track::new(1, "Rhythm", TrackKind::Group);
        group.volume = 0.6;
        let mut bass = Track::new(2, "Bass", TrackKind::Midi);
        bass.group_id = Some(1);
        let guitar = Track::new(3, "Guitar", TrackKind::Audio);
        p.tracks = vec![group, bass, guitar];
        assert!(p.track_audible(&p.tracks[1]));
        p.tracks[0].solo = true;
        assert!(p.track_audible(&p.tracks[1]));
        assert!(!p.track_audible(&p.tracks[2]));
        p.tracks[0].muted = true;
        assert!(!p.track_audible(&p.tracks[1]));
        assert!(p.validate_groups().is_ok());
        let encoded = serde_json::to_string(&p).unwrap();
        let round_trip: Project = serde_json::from_str(&encoded).unwrap();
        assert_eq!(round_trip.tracks[1].group_id, Some(1));
        assert_eq!(round_trip.tracks[0].kind, TrackKind::Group);
        // Existing projects did not store group_id and must keep working.
        let old = encoded.replace(",\"group_id\":1", "");
        let restored: Project = serde_json::from_str(&old).unwrap();
        assert_eq!(restored.tracks[1].group_id, None);
        p.tracks[1].group_id = Some(123_456);
        assert!(p.validate_groups().is_err());
        p.tracks[1].group_id = Some(1);
        p.tracks[0].group_id = Some(2);
        assert!(p.validate_groups().is_err());
    }

    #[test]
    fn nested_groups_validate_and_keep_only_the_selected_solo_path() {
        let mut project = Project::new("Nested groups", Tempo::default());
        let outer = Track::new(1, "Beat", TrackKind::Group);
        let mut inner = Track::new(2, "Drums", TrackKind::Group);
        inner.group_id = Some(1);
        let mut kick = Track::new(3, "Kick", TrackKind::Midi);
        kick.group_id = Some(2);
        let mut snare = Track::new(4, "Snare", TrackKind::Audio);
        snare.group_id = Some(2);
        let bass = Track::new(5, "Bass", TrackKind::Midi);
        let reverb = Track::new(6, "A Return", TrackKind::Return);
        inner.sends.push(TrackSend {
            return_id: 6,
            level: 0.5,
            pre_fader: true,
        });
        project.tracks = vec![outer, inner, kick, snare, bass, reverb];

        assert!(project.validate_groups().is_ok());
        let saved = serde_json::to_string(&project).unwrap();
        assert_eq!(serde_json::from_str::<Project>(&saved).unwrap(), project);
        let audible = |p: &Project| {
            p.tracks
                .iter()
                .map(|t| p.track_audible(t))
                .collect::<Vec<_>>()
        };
        project.toggle_track_solo(3, false);
        assert_eq!(audible(&project), [true, true, true, false, false, true]);
        project.toggle_track_solo(1, false);
        assert_eq!(audible(&project), [true, true, true, true, false, true]);
        project.tracks[0].muted = true;
        assert_eq!(audible(&project), [false, false, false, false, false, true]);
        assert_eq!(
            project.send_gain(&project.tracks[1], &project.tracks[1].sends[0]),
            0.0
        );

        project.tracks[0].group_id = Some(2);
        assert_eq!(
            project.validate_groups(),
            Err("group routing contains a cycle")
        );
        project.tracks[0].group_id = Some(1);
        assert_eq!(
            project.validate_groups(),
            Err("group routing contains a cycle")
        );
    }

    #[test]
    fn tap_input_rejects_group_and_return_feedback_and_reserves_missing_source_ids() {
        let mut project = Project::new("Track taps", Tempo::default());
        let mut input = Track::new(1, "Input", TrackKind::Audio);
        input.group_id = Some(2);
        let group = Track::new(2, "Bus", TrackKind::Group);
        let ret = Track::new(3, "Return", TrackKind::Return);
        let tap = |track_id| {
            Some(AudioInputTap::Track {
                track_id,
                stage: TrackTapStage::PostMixer,
            })
        };
        project.tracks = vec![input, group, ret];
        for source in [1, 2, 3] {
            project.tracks[0].input_tap = tap(source);
            assert_eq!(
                project.validate_groups(),
                Err("track input routing contains a cycle")
            );
        }
        project.tracks[0].input_tap = Some(AudioInputTap::Master);
        assert!(project.validate_groups().is_ok());
        project.tracks[0].input_tap = tap(99);
        assert!(project.validate_groups().is_ok());
        assert_eq!(project.next_object_id(), Some(100));
    }

    #[test]
    fn exclusive_and_additive_solo_share_the_same_channel_set() {
        let mut project = Project::new("Solo", Tempo::default());
        project.tracks = vec![
            Track::new(1, "Bass", TrackKind::Midi),
            Track::new(2, "Drums", TrackKind::Audio),
            Track::new(3, "Verb", TrackKind::Return),
        ];
        let solos = |p: &Project| {
            p.tracks
                .iter()
                .filter(|t| t.solo)
                .map(|t| t.id)
                .collect::<Vec<_>>()
        };
        project.toggle_track_solo(1, false);
        assert!(project.track_audible(&project.tracks[2]));
        project.toggle_track_solo(3, true);
        assert_eq!(solos(&project), vec![1, 3]);
        project.toggle_track_solo(1, true);
        assert_eq!(solos(&project), vec![3]);
        assert!(project.direct_outputs_cut());
        project.toggle_track_solo(2, true);
        project.toggle_track_solo(2, false);
        assert_eq!(solos(&project), vec![2]);
        project.toggle_track_solo(1, false);
        project.toggle_track_solo(99, false);
        assert_eq!(solos(&project), vec![1]);
        project.toggle_track_solo(1, false);
        assert!(solos(&project).is_empty());
    }

    #[test]
    fn returns_are_solo_safe_and_a_soloed_return_cuts_direct_outputs() {
        let mut p = Project::new("Solo", Tempo::default());
        let mut kick = Track::new(1, "Kick", TrackKind::Midi);
        kick.sends.push(TrackSend::post_fader(3, 0.5));
        let mut snare = Track::new(2, "Snare", TrackKind::Audio);
        snare.sends.push(TrackSend {
            return_id: 3,
            level: 0.5,
            pre_fader: true,
        });
        let a = Track::new(3, "A Return", TrackKind::Return);
        let b = Track::new(4, "B Return", TrackKind::Return);
        p.tracks = vec![kick, snare, a, b];
        let audible = |p: &Project| {
            p.tracks
                .iter()
                .map(|t| p.track_audible(t))
                .collect::<Vec<_>>()
        };
        assert_eq!(audible(&p), [true, true, true, true]);
        assert!(!p.direct_outputs_cut());

        // Track solo: other tracks go quiet, every return stays.
        p.tracks[0].solo = true;
        assert_eq!(audible(&p), [true, false, true, true]);
        assert!(!p.direct_outputs_cut());
        // The silenced snare's pre-fader send stops too.
        assert_eq!(p.send_gain(&p.tracks[1], &p.tracks[1].sends[0]), 0.0);
        assert_eq!(p.send_gain(&p.tracks[0], &p.tracks[0].sends[0]), 0.5);

        // Return solo alone: tracks still feed it, direct outs are cut,
        // other returns are silent.
        p.tracks[0].solo = false;
        p.tracks[2].solo = true;
        assert_eq!(audible(&p), [true, true, true, false]);
        assert!(p.direct_outputs_cut());
        assert_eq!(p.send_gain(&p.tracks[1], &p.tracks[1].sends[0]), 0.5);

        // Both: the soloed track plays directly again.
        p.tracks[0].solo = true;
        assert!(!p.direct_outputs_cut());
        assert_eq!(audible(&p), [true, false, true, false]);

        // Mute always wins.
        p.tracks[2].muted = true;
        assert!(!p.track_audible(&p.tracks[2]));
    }

    #[test]
    fn nested_group_child_keeps_its_send_audible_when_a_track_or_return_is_soloed() {
        let mut p = Project::new("Nested solo", Tempo::default());
        let outer = Track::new(1, "Beat", TrackKind::Group);
        let mut inner = Track::new(2, "Drums", TrackKind::Group);
        inner.group_id = Some(1);
        let mut kick = Track::new(3, "Kick", TrackKind::Midi);
        kick.group_id = Some(2);
        kick.sends.push(TrackSend::post_fader(5, 0.4));
        let a = Track::new(5, "A Return", TrackKind::Return);
        let b = Track::new(6, "B Return", TrackKind::Return);
        p.tracks = vec![outer, inner, kick, a, b];

        // The nested child's return path is solo-safe.
        p.toggle_track_solo(3, false);
        assert!(p.track_audible(&p.tracks[2]));
        assert!(p.track_audible(&p.tracks[3]));
        assert!(p.track_audible(&p.tracks[4]));
        assert!(!p.direct_outputs_cut());
        assert_eq!(p.send_gain(&p.tracks[2], &p.tracks[2].sends[0]), 0.4);

        // Soloing the return cuts the direct group path but leaves the send.
        p.toggle_track_solo(5, false);
        assert!(p.direct_outputs_cut());
        assert!(
            p.track_audible(&p.tracks[0]),
            "the group still feeds the send"
        );
        assert!(p.track_audible(&p.tracks[1]));
        assert!(p.track_audible(&p.tracks[2]));
        assert!(!p.track_audible(&p.tracks[4]), "the other return is silent");
        assert_eq!(p.send_gain(&p.tracks[2], &p.tracks[2].sends[0]), 0.4);

        // Muting an ancestor still wins over solo and over the safe return.
        p.tracks[0].muted = true;
        assert!(!p.track_audible(&p.tracks[2]));
    }

    #[test]
    fn returns_are_named_a_to_h_and_kept_below_the_tracks() {
        let mut p = Project::new("Returns", Tempo::default());
        assert_eq!(p.next_return_name().as_deref(), Some("A Return"));
        p.tracks.push(Track::new(1, "A Return", TrackKind::Return));
        p.tracks.push(Track::new(2, "Keys", TrackKind::Midi));
        p.tracks.push(Track::new(3, "Bus", TrackKind::Group));
        assert!(p.keep_returns_last());
        let order: Vec<u64> = p.tracks.iter().map(|t| t.id).collect();
        assert_eq!(order, [2, 3, 1]);
        assert!(!p.keep_returns_last(), "already in order");
        assert_eq!(p.next_return_name().as_deref(), Some("B Return"));
        for id in 10..17 {
            let name = p.next_return_name().unwrap();
            p.tracks.push(Track::new(id, name, TrackKind::Return));
        }
        assert_eq!(p.tracks.last().unwrap().name, "H Return");
        assert_eq!(p.next_return_name(), None, "eight is the limit");
        assert!(p.validate_groups().is_ok());
        p.tracks.push(Track::new(20, "I Return", TrackKind::Return));
        assert!(p.validate_groups().is_err());
    }

    #[test]
    fn return_sends_round_trip_and_reject_invalid_routing() {
        let mut project = Project::new("Returns", Tempo::default());
        let mut source = Track::new(1, "Drums", TrackKind::Midi);
        source.sends.push(TrackSend::post_fader(2, 0.5));
        let return_track = Track::new(2, "A Return", TrackKind::Return);
        project.tracks = vec![source, return_track];
        project.master.volume = 0.8;
        project
            .master
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Limiter));
        assert!(project.validate_groups().is_ok());

        let json = serde_json::to_string(&project).unwrap();
        let restored: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, project);

        project.tracks[0].sends[0].return_id = 99;
        assert_eq!(
            project.validate_groups(),
            Err("send references a missing or invalid return channel")
        );
        project.tracks[0].sends[0].return_id = 2;
        project.tracks[1].sends.push(TrackSend::post_fader(2, 1.0));
        assert_eq!(
            project.validate_groups(),
            Err("return and master channels cannot feed return channels")
        );
    }

    #[test]
    fn project_initializes_without_audio_io() {
        let mut p = Project::new("Untitled", Tempo::default());
        p.tracks.push(Track::new(42, "Piano", TrackKind::Midi));
        assert_eq!(p.track_mut(42).unwrap().name, "Piano");
        assert!(p.track_mut(17).is_none());
        assert_eq!(p.time_signature, TimeSignature::default());
    }

    #[test]
    fn thinning_keeps_endpoints_and_stays_within_tolerance() {
        // A smooth ramp collapses to its endpoints; a wobble keeps just
        // enough points for the tolerance, endpoints survive, and any pair
        // closer than the gap must be forced by the error bound.
        let ramp: Vec<(i64, f32)> = (0..=2_000)
            .step_by(20)
            .map(|tick| (tick, tick as f32 / 2_000.0))
            .collect();
        let thinned = thinned_envelope_points(&ramp, 96, 0.005);
        assert_eq!(thinned, [(0, 0.0), (2_000, 1.0)]);

        let wobble: Vec<(i64, f32)> = (0..=2_000)
            .step_by(25)
            .map(|tick| {
                let phase = tick as f32 / 2_000.0 * std::f32::consts::TAU;
                (tick, 0.5 + 0.5 * phase.sin())
            })
            .collect();
        let thinned = thinned_envelope_points(&wobble, 96, 0.005);
        assert_eq!(thinned.first(), wobble.first());
        assert_eq!(thinned.last(), wobble.last());
        assert!(thinned.len() < wobble.len() / 2);
        let deviation = |from: (i64, f32), to: (i64, f32)| {
            let span = (to.0 - from.0).max(1) as f32;
            wobble
                .iter()
                .filter(|(tick, _)| *tick >= from.0 && *tick <= to.0)
                .map(|&(tick, value)| {
                    let fraction = (tick - from.0) as f32 / span;
                    (value - (from.1 + (to.1 - from.1) * fraction)).abs()
                })
                .fold(0.0, f32::max)
        };
        for &(tick, value) in &wobble {
            let mut worst = f32::INFINITY;
            for pair in thinned.windows(2) {
                if tick >= pair[0].0 && tick <= pair[1].0 {
                    let span = (pair[1].0 - pair[0].0).max(1) as f32;
                    let fraction = (tick - pair[0].0) as f32 / span;
                    worst =
                        worst.min((value - (pair[0].1 + (pair[1].1 - pair[0].1) * fraction)).abs());
                }
            }
            assert!(
                worst <= 0.005,
                "sample at {tick} misses the polyline by {worst}"
            );
        }
        for (index, pair) in thinned.windows(2).enumerate() {
            if pair[1].0 - pair[0].0 < 96 {
                let is_endpoint = index + 1 == thinned.len() - 1;
                assert!(
                    is_endpoint || deviation(pair[0], thinned[index + 2]) > 0.005,
                    "dense pair {pair:?} is not forced by the error bound"
                );
            }
        }
    }

    #[test]
    fn thinning_preserves_a_discontinuity_over_the_spacing_rule() {
        // A step from 0 to 1 inside 40 ticks: removing either side breaks
        // the error bound, so both points stay even below the 96-tick gap.
        let samples = [(0, 0.0_f32), (40, 1.0_f32), (200, 1.0_f32)];
        let thinned = thinned_envelope_points(&samples, 96, 0.005);
        assert_eq!(thinned, samples);
    }

    #[test]
    fn merge_recorded_region_keeps_outside_points_and_shapes() {
        let mut lane = AutomationLane::new(AutomationTarget::Volume);
        lane.set_point(MusicalTime::from_ticks(0), 1.0);
        lane.set_point(MusicalTime::from_ticks(1_000), 1.0);
        lane.points[0].segment = AutomationSegment::Hold;
        lane.set_point(MusicalTime::from_ticks(9_000), 0.5);
        lane.points[2].segment = AutomationSegment::Curve {
            bend: 0.25.try_into().unwrap(),
        };
        let baseline = lane.points.clone();
        let recorded = [(2_000, 0.8_f32), (2_500, 0.2_f32), (3_000, 0.6_f32)];
        lane.merge_recorded_region(&baseline, 2_000, 3_000, &recorded);
        assert_eq!(lane.points[0], baseline[0], "outside point untouched");
        assert_eq!(lane.points[1], baseline[1]);
        assert_eq!(lane.points[2].time.ticks(), 2_000);
        assert_eq!(lane.points[2].value, 0.8);
        assert_eq!(lane.points[3].time.ticks(), 2_500);
        assert_eq!(lane.points[4].time.ticks(), 3_000);
        assert_eq!(lane.points[5], baseline[2], "outside point untouched");
        assert_eq!(lane.value_at(MusicalTime::from_ticks(9_500)), Some(0.5));
    }

    #[test]
    fn merge_recorded_region_keeps_a_hold_approach_at_the_release() {
        let mut lane = AutomationLane::new(AutomationTarget::Volume);
        lane.set_point(MusicalTime::from_ticks(0), 0.25);
        lane.set_point(MusicalTime::from_ticks(1_000), 0.25);
        lane.points[1].segment = AutomationSegment::Hold;
        lane.set_point(MusicalTime::from_ticks(9_000), 1.0);
        let baseline = lane.points.clone();
        lane.merge_recorded_region(&baseline, 2_000, 3_000, &[(2_000, 0.9), (3_000, 0.4)]);
        // The held plateau before the region reconnects as a hold after the
        // release, so the value stays put until the next untouched point.
        assert_eq!(lane.points[3].time.ticks(), 3_000);
        assert_eq!(lane.points[3].segment, AutomationSegment::Hold);
        assert_eq!(lane.value_at(MusicalTime::from_ticks(5_000)), Some(0.4));
        assert_eq!(lane.value_at(MusicalTime::from_ticks(9_000)), Some(1.0));
    }
}

#[cfg(test)]
mod new_effect_persistence_tests {
    use super::*;

    #[test]
    fn session_round_trip_saves_effect_chain_and_click_state() {
        let mut project = Project::new("Original FX", Tempo::default());
        let mut vocals = Track::new(1, "Lead", TrackKind::Audio);
        let mut eq = BuiltinEffect::new(BuiltinEffectKind::Eq8);
        eq.gains_db[1] = -6.5;
        vocals.effects.push(eq);
        let mut reverb = BuiltinEffect::new(BuiltinEffectKind::VocalReverb);
        reverb.enabled = false;
        reverb.wet = 0.73;
        vocals.effects.push(reverb);
        project.tracks.push(vocals);
        project.metronome_enabled = true;
        project.metronome_volume = 0.35;
        let serialized = serde_json::to_string(&project).unwrap();
        let recovered: Project = serde_json::from_str(&serialized).unwrap();
        assert_eq!(recovered, project);
        assert!(recovered.metronome_enabled);
        assert_eq!(recovered.metronome_volume, 0.35);
        assert_eq!(recovered.tracks[0].effects.len(), 2);
        assert_eq!(recovered.tracks[0].effects[0].gains_db[1], -6.5);
        assert!(!recovered.tracks[0].effects[1].enabled);
        assert_eq!(recovered.tracks[0].effects[1].wet, 0.73);
    }

    #[test]
    fn old_projects_remain_compatible_without_effects_or_click_metadata() {
        let mut project = Project::new("Old session", Tempo::default());
        project
            .tracks
            .push(Track::new(4, "Old track", TrackKind::Midi));
        let value = serde_json::to_value(&project).unwrap();
        let mut old = value.as_object().unwrap().clone();
        old.remove("metronome_enabled");
        old.remove("metronome_volume");
        for track in old["tracks"].as_array_mut().unwrap() {
            track.as_object_mut().unwrap().remove("effects");
            track.as_object_mut().unwrap().remove("record_input");
        }
        let recovered: Project = serde_json::from_value(serde_json::Value::Object(old)).unwrap();
        assert!(!recovered.metronome_enabled);
        assert_eq!(recovered.metronome_volume, 1.0);
        assert!(recovered.tracks[0].effects.is_empty());
        assert!(recovered.tracks[0].record_input.is_none());
        assert!(recovered.tracks[0].record_input_id.is_none());
        assert_eq!(
            recovered.tracks[0].record_input_channels,
            RecordInputChannels::Stereo
        );
        assert!(recovered.tracks[0].instrument.is_none());
    }

    #[test]
    fn chorus_settings_round_trip_and_old_effects_omit_the_block() {
        let mut chorus = BuiltinEffect::new(BuiltinEffectKind::Chorus);
        chorus.beat.chorus.voices = 4;
        chorus.beat.chorus.ensemble = true;
        chorus.beat.chorus.feedback = -0.5;
        let json = serde_json::to_string(&chorus).unwrap();
        assert_eq!(
            serde_json::from_str::<BuiltinEffect>(&json).unwrap(),
            chorus
        );

        let mut legacy = BuiltinEffect::new(BuiltinEffectKind::Delay);
        legacy.beat.delay_ms = 120.0;
        let json = serde_json::to_string(&legacy).unwrap();
        assert!(!json.contains(r#""chorus""#));
        assert_eq!(
            serde_json::from_str::<BuiltinEffect>(&json).unwrap(),
            legacy
        );
    }

    #[test]
    fn modulation_settings_round_trip_and_defaults_stay_out_of_the_file() {
        let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        flanger.beat.flanger.sync = crate::LfoSync::L8;
        flanger.beat.flanger.depth = 0.8;
        flanger.beat.flanger.delay_ms = 7.25;
        flanger.beat.flanger.feedback = -0.9;
        flanger.beat.flanger.through_zero = true;
        flanger.wet = 0.65;
        let json = serde_json::to_string(&flanger).unwrap();
        assert!(json.contains(r#""flanger""#));
        assert_eq!(
            serde_json::from_str::<BuiltinEffect>(&json).unwrap(),
            flanger
        );

        let mut phaser = BuiltinEffect::new(BuiltinEffectKind::Phaser);
        phaser.beat.phaser = crate::PhaserParams {
            stages: 11,
            sync: crate::LfoSync::L4,
            rate_hz: 2.5,
            depth: 0.9,
            centre_hz: 2400.0,
            feedback: 0.85,
            stereo_deg: 135.0,
        };
        let json = serde_json::to_string(&phaser).unwrap();
        assert!(json.contains(r#""phaser""#));
        assert_eq!(
            serde_json::from_str::<BuiltinEffect>(&json).unwrap(),
            phaser
        );

        let mut pan = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
        pan.beat.auto_pan = crate::AutoPanParams {
            mode: crate::AutoPanMode::Tremolo,
            shape: crate::ModShape::Saw,
            sync: crate::LfoSync::L16,
            rate_hz: 3.0,
            depth: 0.75,
            phase_deg: 270.0,
        };
        let json = serde_json::to_string(&pan).unwrap();
        assert!(json.contains(r#""auto_pan""#));
        assert_eq!(serde_json::from_str::<BuiltinEffect>(&json).unwrap(), pan);

        for kind in [
            BuiltinEffectKind::Chorus,
            BuiltinEffectKind::Flanger,
            BuiltinEffectKind::Phaser,
            BuiltinEffectKind::AutoPan,
        ] {
            let untouched = BuiltinEffect::new(kind);
            let value = serde_json::to_value(&untouched).unwrap();
            assert!(value.get("beat").is_none(), "{kind:?} defaults stay out");
        }

        // Old files with no modulation blocks load defaults and keep Chorus.
        let old = r#"{"kind":"Chorus","enabled":true,"gains_db":[0,0,0,0,0,0,0,0],"wet":0.4,"beat":{"chorus":{"voices":3,"ensemble":true}}}"#;
        let legacy: BuiltinEffect = serde_json::from_str(old).unwrap();
        assert_eq!(legacy.kind, BuiltinEffectKind::Chorus);
        assert_eq!(legacy.beat.chorus.voices, 3);
        assert!(legacy.beat.chorus.ensemble);
        assert_eq!(legacy.beat.flanger, crate::FlangerParams::default());
        assert_eq!(legacy.beat.phaser, crate::PhaserParams::default());
        assert_eq!(legacy.beat.auto_pan, crate::AutoPanParams::default());
    }

    #[test]
    fn utility_settings_round_trip_and_defaults_stay_out_of_the_file() {
        let mut utility = BuiltinEffect::new(BuiltinEffectKind::Utility);
        utility.utility.gain_db = -6.0;
        utility.utility.width = 0.5;
        utility.utility.bass_mono_hz = 120.0;
        utility.utility.phase = crate::UtilityPhase::InvertLeft;
        utility.utility.swap = true;
        let json = serde_json::to_string(&utility).unwrap();
        assert_eq!(
            serde_json::from_str::<BuiltinEffect>(&json).unwrap(),
            utility
        );

        let untouched = BuiltinEffect::new(BuiltinEffectKind::Utility);
        assert!(
            serde_json::to_value(&untouched)
                .unwrap()
                .get("utility")
                .is_none(),
            "defaults must not grow every effect store"
        );
        let old = r#"{"kind":"Utility"}"#;
        let legacy: BuiltinEffect = serde_json::from_str(old).unwrap();
        assert_eq!(legacy.utility, crate::UtilityParams::default());
    }

    #[test]
    fn track_colour_round_trips_and_old_tracks_use_the_palette() {
        let mut track = Track::new(1, "Colour", TrackKind::Audio);
        track.color = Some(TimelineColor::Mint);
        let json = serde_json::to_string(&track).unwrap();
        let recovered: Track = serde_json::from_str(&json).unwrap();
        assert_eq!(recovered.color, Some(TimelineColor::Mint));
        track.color = None;
        let json = serde_json::to_string(&track).unwrap();
        assert!(!json.contains("\"color\""), "default colour stays out");
        let old: Track = serde_json::from_str(
            r#"{"id":1,"name":"Old","kind":"Audio","clips":[],"volume":1.0,"pan":0.0}"#,
        )
        .unwrap();
        assert_eq!(old.color, None);
    }

    #[test]
    fn beat_effects_round_trip_and_old_effects_load_beat_defaults() {
        use crate::{DelaySync, FilterMode, LfoSync, SatCurve};
        let mut project = Project::new("Beat FX", Tempo::default());
        let mut drums = Track::new(1, "Drums", TrackKind::Audio);
        let mut delay = BuiltinEffect::new(BuiltinEffectKind::Delay);
        delay.beat.delay_sync = DelaySync::D4Dotted;
        delay.beat.ping_pong = true;
        let mut filter = BuiltinEffect::new(BuiltinEffectKind::Filter);
        filter.beat.filter_mode = FilterMode::BandPass;
        filter.beat.lfo_sync = LfoSync::L8;
        filter.beat.lfo_depth = 0.5;
        let mut sat = BuiltinEffect::new(BuiltinEffectKind::Saturator);
        sat.beat.sat_curve = SatCurve::Tape;
        let mut limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        limiter.beat.ceiling_db = -1.0;
        let mut crush = BuiltinEffect::new(BuiltinEffectKind::Bitcrusher);
        crush.beat.bits = 4.5;
        drums.effects = vec![delay, filter, sat, limiter, crush];
        project.tracks.push(drums);
        let json = serde_json::to_string(&project).unwrap();
        let recovered: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(recovered, project);

        // Defaults stay out of the file: an untouched EQ writes no `beat`.
        let eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        assert!(serde_json::to_value(&eq).unwrap().get("beat").is_none());
        // Effects saved before the pack existed load the pack defaults.
        let old = r#"{"kind":"Eq3","gains_db":[1,0,0,0,0,0,0,0]}"#;
        let effect: BuiltinEffect = serde_json::from_str(old).unwrap();
        assert!(effect.beat.is_default());
        // Device defaults from the brief.
        let delay = BuiltinEffect::new(BuiltinEffectKind::Delay);
        assert_eq!(delay.beat.delay_sync, DelaySync::D8Dotted);
        assert_eq!((delay.beat.feedback, delay.wet), (0.35, 0.25));
        let crush = BuiltinEffect::new(BuiltinEffectKind::Bitcrusher);
        assert_eq!(
            (crush.beat.bits, crush.beat.downsample, crush.wet),
            (8.0, 1.0, 1.0)
        );
    }

    #[test]
    fn sidechain_key_round_trips_and_old_compressors_have_none() {
        let mut project = Project::new("Ducking", Tempo::default());
        let mut bass = Track::new(2, "Bass", TrackKind::Audio);
        let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
        comp.sidechain = Some(SidechainConfig {
            source_track: 1,
            hpf_hz: 120.0,
            listen: true,
            key_gain_db: -3.0,
        });
        bass.effects.push(comp);
        let mut plain = BuiltinEffect::new(BuiltinEffectKind::Compressor);
        plain.sidechain = Some(SidechainConfig::new(1));
        bass.effects.push(plain);
        bass.effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Compressor));
        project.tracks.push(bass);
        let json = serde_json::to_string(&project).unwrap();
        let recovered: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(recovered, project);
        // Defaults stay out of the file; an unkeyed COMP writes no key at all.
        let value = serde_json::to_value(&project).unwrap();
        let effects = value["tracks"][0]["effects"].as_array().unwrap();
        assert_eq!(
            effects[1]["sidechain"],
            serde_json::json!({"source_track": 1})
        );
        assert!(effects[2].get("sidechain").is_none());

        // A compressor saved before sidechain support loads unkeyed.
        let old = r#"{"kind":"Compressor","threshold_db":-20.0,"ratio":3.0}"#;
        let effect: BuiltinEffect = serde_json::from_str(old).unwrap();
        assert!(effect.sidechain.is_none());
        assert_eq!(effect.ratio, 3.0);
    }
}

#[cfg(test)]
mod controller_persistence_tests {
    use super::*;
    use crate::controllers::{ControllerLane, ControllerTarget};

    #[test]
    fn controller_lanes_and_bend_range_round_trip_and_old_json_loads() {
        let mut project = Project::new("Bends", Tempo::default());
        let mut track = Track::new(1, "Lead", TrackKind::Midi);
        track.pitch_bend_range = 12;
        let mut midi = MidiClip::new(Vec::new());
        let mut lane = ControllerLane::new(ControllerTarget::PitchBend);
        lane.set_point(0, 0.5, false);
        lane.set_point(960, 1.0, false);
        midi.controllers.push(lane);
        midi.controller_mut(ControllerTarget::Cc(64))
            .set_point(0, 1.0, true);
        track.clips.push(Clip {
            id: 2,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(3840),
            kind: ClipKind::Midi(midi),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        project.tracks.push(track);
        let text = serde_json::to_string(&project).unwrap();
        let loaded: Project = serde_json::from_str(&text).unwrap();
        assert_eq!(loaded, project);
        // A project written before controller lanes existed.
        let mut old = serde_json::to_value(&project).unwrap();
        let track = old["tracks"][0].as_object_mut().unwrap();
        track.remove("pitch_bend_range");
        track["clips"][0]["kind"]["Midi"]
            .as_object_mut()
            .unwrap()
            .remove("controllers");
        let old: Project = serde_json::from_value(old).unwrap();
        assert_eq!(old.tracks[0].pitch_bend_range, 2);
        let ClipKind::Midi(midi) = &old.tracks[0].clips[0].kind else {
            panic!()
        };
        assert!(midi.controllers.is_empty());
        // Default range and empty lanes are not written at all.
        let plain = Track::new(3, "Plain", TrackKind::Midi);
        let text = serde_json::to_string(&plain).unwrap();
        assert!(!text.contains("pitch_bend_range"));
        assert!(
            !serde_json::to_string(&MidiClip::default())
                .unwrap()
                .contains("controllers")
        );
    }
}

#[cfg(test)]
mod recording_input_persistence_tests {
    use super::*;

    #[test]
    fn audio_track_capture_source_and_channel_survive_save_and_reopen() {
        let mut project = Project::new("Tracking session", Tempo::default());
        let mut track = Track::new(50, "Vocal", TrackKind::Audio);
        track.record_input = Some("AIR 192 6 Analog Stereo".into());
        track.record_input_id = Some("test-capture-device".into());
        track.record_input_channels = RecordInputChannels::Mono2;
        project.tracks.push(track);

        let text = serde_json::to_string(&project).unwrap();
        let loaded: Project = serde_json::from_str(&text).unwrap();

        assert_eq!(
            loaded.tracks[0].record_input.as_deref(),
            Some("AIR 192 6 Analog Stereo")
        );
        assert_eq!(
            loaded.tracks[0].record_input_id.as_deref(),
            Some("test-capture-device")
        );
        assert_eq!(
            loaded.tracks[0].record_input_channels,
            RecordInputChannels::Mono2
        );
    }

    #[test]
    fn recording_channel_options_follow_source_input_count() {
        use RecordInputChannels::{Mono1, Mono2, Stereo};

        assert!(RecordInputChannels::options(0).is_empty());
        assert_eq!(RecordInputChannels::options(1), &[Mono1]);
        assert_eq!(RecordInputChannels::options(2), &[Mono1, Mono2, Stereo]);
        assert_eq!(Stereo.for_source(1), Mono1);
        assert_eq!(Stereo.for_source(2), Stereo);
        assert!(Mono1.supported_by(1));
        assert!(!Mono2.supported_by(1));
        assert_eq!(Mono2.for_source(1), Mono2);
    }
}

#[cfg(test)]
mod live_clap_persistence_tests {
    use super::*;

    #[test]
    fn optional_live_clap_insert_survives_save_reopen_without_breaking_old_projects() {
        let mut project = Project::new("Live CLAP session", Tempo::default());
        let mut track = Track::new(100, "Guitar", TrackKind::Audio);
        track.live_inserts.push(ClapLiveInsert {
            uid: 0,
            bundle: PathBuf::from("/usr/lib/clap/lsp-plugins.clap"),
            class_id: "in.lsp-plug.compressor_stereo".into(),
            enabled: true,
            state: Some(
                crate::plugin_state::PluginStateBlob::from_bytes(
                    crate::plugin_state::FORMAT_CLAP,
                    "in.lsp-plug.compressor_stereo",
                    48_000,
                    b"native-state",
                )
                .unwrap(),
            ),
            last_touched: None,
            sidechain: None,
        });
        project.tracks.push(track);
        let text = serde_json::to_string(&project).unwrap();
        let loaded: Project = serde_json::from_str(&text).unwrap();
        assert_eq!(loaded, project);
        assert_eq!(
            loaded.tracks[0].live_clap().unwrap().class_id,
            "in.lsp-plug.compressor_stereo"
        );
        assert_eq!(
            loaded.tracks[0]
                .live_clap()
                .unwrap()
                .state
                .as_ref()
                .unwrap()
                .decode(crate::plugin_state::FORMAT_CLAP)
                .unwrap(),
            b"native-state"
        );
        // A previous-generation project without live_clap metadata must still
        // open with the original dry audio path intact.
        let mut old = serde_json::to_value(&project).unwrap();
        old["tracks"][0]
            .as_object_mut()
            .unwrap()
            .remove("live_inserts");
        let old_project: Project = serde_json::from_value(old).unwrap();
        assert!(old_project.tracks[0].live_inserts.is_empty());
    }

    #[test]
    fn the_runtime_key_follows_the_instance_not_its_settings() {
        let insert = ClapLiveInsert {
            uid: 0,
            bundle: PathBuf::from("/usr/lib/clap/a.clap"),
            class_id: "a".into(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        };
        let key = insert.runtime_key(7, 0);
        let mut tweaked = insert.clone();
        tweaked.enabled = false;
        tweaked.state = Some(
            crate::plugin_state::PluginStateBlob::from_bytes(
                crate::plugin_state::FORMAT_CLAP,
                "a",
                48_000,
                b"x",
            )
            .unwrap(),
        );
        assert_eq!(tweaked.runtime_key(7, 0), key, "settings do not change it");
        assert_ne!(insert.runtime_key(8, 0), key, "another track");
        assert_ne!(insert.runtime_key(7, 1), key, "another place in the chain");
        let mut other = insert.clone();
        other.class_id = "b".into();
        assert_ne!(other.runtime_key(7, 0), key, "another plug-in");
        assert_eq!(key, insert.runtime_key(7, 0), "stable");
    }

    #[test]
    fn an_old_single_live_clap_field_loads_as_a_one_item_list_with_the_same_state() {
        let mut project = Project::new("Old", Tempo::default());
        let mut track = Track::new(100, "Guitar", TrackKind::Audio);
        let insert = ClapLiveInsert {
            uid: 0,
            bundle: PathBuf::from("/usr/lib/clap/a.clap"),
            class_id: "a".into(),
            enabled: false,
            state: Some(
                crate::plugin_state::PluginStateBlob::from_bytes(
                    crate::plugin_state::FORMAT_CLAP,
                    "a",
                    44_100,
                    b"blob",
                )
                .unwrap(),
            ),
            last_touched: None,
            sidechain: None,
        };
        track.live_inserts.push(insert.clone());
        project.tracks.push(track);
        // Rewrite the saved form the way an older Rusty wrote it: one
        // object under `live_clap`.
        let mut old = serde_json::to_value(&project).unwrap();
        let track_json = old["tracks"][0].as_object_mut().unwrap();
        let list = track_json.remove("live_inserts").unwrap();
        track_json.insert("live_clap".into(), list[0].clone());
        let loaded: Project = serde_json::from_value(old).unwrap();
        assert_eq!(loaded.tracks[0].live_inserts, vec![insert.clone()]);
        // Several inserts keep their order.
        let mut two = project.clone();
        let mut second = insert;
        second.class_id = "b".into();
        two.tracks[0].live_inserts.push(second);
        let again: Project = serde_json::from_str(&serde_json::to_string(&two).unwrap()).unwrap();
        let ids: Vec<_> = again.tracks[0]
            .live_inserts
            .iter()
            .map(|i| i.class_id.as_str())
            .collect();
        assert_eq!(ids, ["a", "b"]);
    }

    #[test]
    fn audio_clip_reverse_and_pitch_round_trip_and_old_clips_load_plain() {
        let old: AudioClip = serde_json::from_str(r#"{"source":"a.wav","warped":false}"#).unwrap();
        assert!(!old.reversed);
        assert_eq!((old.pitch_semitones, old.fine_cents), (0.0, 0.0));
        assert_eq!(old.playback_rate(), 1.0);
        // Defaults are not written, so unchanged clips keep their saved shape.
        let text = serde_json::to_string(&old).unwrap();
        assert!(!text.contains("reversed") && !text.contains("pitch") && !text.contains("fine"));
        let clip = AudioClip {
            reversed: true,
            pitch_semitones: -7.0,
            fine_cents: 12.5,
            ..AudioClip::new("a.wav".into())
        };
        let back: AudioClip = serde_json::from_str(&serde_json::to_string(&clip).unwrap()).unwrap();
        assert_eq!(back, clip);
    }

    #[test]
    fn audio_clip_playback_rate_follows_semitones_and_cents() {
        let at = |st: f32, cents: f32| {
            AudioClip {
                pitch_semitones: st,
                fine_cents: cents,
                ..AudioClip::new("a.wav".into())
            }
            .playback_rate()
        };
        assert!((at(12.0, 0.0) - 2.0).abs() < 1e-12);
        assert!((at(-12.0, 0.0) - 0.5).abs() < 1e-12);
        assert!((at(0.0, 50.0) - 2.0_f64.powf(0.5 / 12.0)).abs() < 1e-12);
        assert!((at(100.0, 0.0) - 4.0).abs() < 1e-12, "clamped to +24");
        assert_eq!(at(f32::NAN, f32::INFINITY), 1.0);
    }
}

#[cfg(test)]
mod marker_tests {
    use super::*;

    fn marker(id: u64, tick: i64, name: &str) -> Marker {
        Marker {
            id,
            at: MusicalTime::from_ticks(tick),
            name: name.into(),
            color: TimelineColor::Ember,
        }
    }

    #[test]
    fn markers_navigate_strictly_previous_and_next_and_loop_between() {
        let mut project = Project::new("Markers", Tempo::default());
        project.markers = vec![marker(2, 4 * 960, "Chorus"), marker(1, 960, "Verse")];
        assert_eq!(project.previous_marker_tick(4 * 960), Some(960));
        assert_eq!(project.previous_marker_tick(960), None, "strictly before");
        assert_eq!(project.next_marker_tick(0), Some(960));
        assert_eq!(project.next_marker_tick(960), Some(4 * 960));
        assert_eq!(project.next_marker_tick(4 * 960), None);
        assert_eq!(project.marker_loop_around(2 * 960), Some((960, 4 * 960)));
        assert_eq!(project.marker_loop_around(0), None);
        assert_eq!(project.marker_loop_around(9 * 960), None);
    }

    #[test]
    fn marker_loop_shifts_and_deletes_with_time_edits() {
        let mut project = Project::new("Marker shift", Tempo::default());
        project.markers = vec![marker(1, 960, "A"), marker(2, 1920, "B")];
        project.shift_markers_for_insert(2 * 960, 4 * 960);
        assert_eq!(project.markers[0].at.ticks(), 960);
        assert_eq!(project.markers[1].at.ticks(), 6 * 960);
        project.markers.push(marker(3, 5 * 960, "Inside"));
        project.shift_markers_for_delete(3 * 960, 6 * 960);
        assert_eq!(
            project.markers.len(),
            2,
            "the marker inside the cut is removed"
        );
        assert_eq!(project.markers[0].at.ticks(), 960);
        assert_eq!(project.markers[1].at.ticks(), 3 * 960);
    }

    #[test]
    fn old_projects_without_markers_or_colour_load_and_round_trip_unchanged() {
        let mut project = Project::new("Old", Tempo::default());
        project
            .tracks
            .push(Track::new(1, "Audio", TrackKind::Audio));
        let mut text = serde_json::to_value(&project).unwrap();
        text.as_object_mut().unwrap().remove("markers");
        let loaded: Project = serde_json::from_value(text.clone()).unwrap();
        assert!(loaded.markers.is_empty());
        assert_eq!(
            serde_json::to_value(&loaded).unwrap(),
            text,
            "missing optional fields stay absent on save"
        );
    }
}
