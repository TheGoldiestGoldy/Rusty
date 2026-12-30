// SPDX-License-Identifier: GPL-3.0-or-later
//! Sparse Session cells have the stable identity (track ID, scene ID).
use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::meter;
use crate::time::{MusicalTime, PPQ, Tempo, TimeSignature};
use crate::{ClipKind, Project, TrackKind};

/// Tracks per project. Each Arrangement track is one engine node (plus one
/// for a live plug-in), well inside the engine's 512-node graph.
pub const MAX_TRACKS: usize = 128;
/// Arrangement clips per project. Clips share their track's engine node, so
/// this bounds memory and editing cost, not the audio graph.
pub const MAX_ARRANGEMENT_CLIPS: usize = 4096;
/// Session clips per project. Each Session track plays all its clips from
/// one engine node, so this is a memory and editing sanity bound only.
pub const MAX_SESSION_SLOTS: usize = 8192;
/// Scenes per project: a UI bound; scenes cost nothing in the engine.
pub const MAX_SCENES: usize = 1024;
/// Loop-recorded take lanes per track. Each lane is one WAV file, so this
/// bounds the files a single track can accumulate.
pub const MAX_TAKE_LANES_PER_TRACK: usize = 256;

/// Quantum of the Session launch grid: the step a launched clip waits for.
/// Every clip may override it with its own [`LaunchQuantize`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum LaunchGrid {
    /// No wait: a launch starts on the block that carries it.
    None,
    ThirtySecond,
    Sixteenth,
    Eighth,
    Quarter,
    Half,
    #[default]
    Bar,
    TwoBars,
    FourBars,
    EightBars,
}

impl LaunchGrid {
    pub const ALL: [Self; 10] = [
        Self::None,
        Self::ThirtySecond,
        Self::Sixteenth,
        Self::Eighth,
        Self::Quarter,
        Self::Half,
        Self::Bar,
        Self::TwoBars,
        Self::FourBars,
        Self::EightBars,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::ThirtySecond => "1/32",
            Self::Sixteenth => "1/16",
            Self::Eighth => "1/8",
            Self::Quarter => "1/4",
            Self::Half => "1/2",
            Self::Bar => "1 Bar",
            Self::TwoBars => "2 Bars",
            Self::FourBars => "4 Bars",
            Self::EightBars => "8 Bars",
        }
    }

    /// Launch step in ticks; `0` means "start immediately". `bar_ticks` is the
    /// bar length at the launch position, so a bar step follows meter changes.
    pub fn ticks(self, bar_ticks: i64) -> i64 {
        let bar = bar_ticks.max(1);
        match self {
            Self::None => 0,
            Self::ThirtySecond => (PPQ / 8).max(1),
            Self::Sixteenth => (PPQ / 4).max(1),
            Self::Eighth => (PPQ / 2).max(1),
            Self::Quarter => PPQ,
            Self::Half => 2 * PPQ,
            Self::Bar => bar,
            Self::TwoBars => 2 * bar,
            Self::FourBars => 4 * bar,
            Self::EightBars => 8 * bar,
        }
    }
}

/// How a clip starts and stops when it is launched.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum LaunchMode {
    /// Starts on the launch grid and loops until stopped or replaced.
    #[default]
    Trigger,
    /// Plays while the launch is held; released, it stops. The UI sends the
    /// release as a track stop.
    Gate,
    /// First press starts, a second press on the playing clip stops it.
    Toggle,
    /// Restarts from the clip top on every [`RepeatRate`] step.
    Repeat,
}

impl LaunchMode {
    pub const ALL: [Self; 4] = [Self::Trigger, Self::Gate, Self::Toggle, Self::Repeat];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Trigger => "Trigger",
            Self::Gate => "Gate",
            Self::Toggle => "Toggle",
            Self::Repeat => "Repeat",
        }
    }
}

/// Retrigger interval of a [`LaunchMode::Repeat`] clip.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum RepeatRate {
    Sixteenth,
    Eighth,
    #[default]
    Quarter,
    Half,
    Bar,
}

impl RepeatRate {
    pub const ALL: [Self; 5] = [
        Self::Sixteenth,
        Self::Eighth,
        Self::Quarter,
        Self::Half,
        Self::Bar,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Sixteenth => "1/16",
            Self::Eighth => "1/8",
            Self::Quarter => "1/4",
            Self::Half => "1/2",
            Self::Bar => "1 Bar",
        }
    }

    /// Retrigger interval in ticks. `bar_ticks` is the bar length at the launch.
    pub fn ticks(self, bar_ticks: i64) -> i64 {
        match self {
            Self::Sixteenth => (PPQ / 4).max(1),
            Self::Eighth => (PPQ / 2).max(1),
            Self::Quarter => PPQ,
            Self::Half => 2 * PPQ,
            Self::Bar => bar_ticks.max(1),
        }
    }
}

/// Per-clip launch quantum. `Global` follows [`Session::quantization`];
/// `None` starts the clip on the block that carries the launch.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum LaunchQuantize {
    #[default]
    Global,
    None,
    ThirtySecond,
    Sixteenth,
    Eighth,
    Quarter,
    Half,
    Bar,
    TwoBars,
    FourBars,
    EightBars,
}

impl LaunchQuantize {
    pub const ALL: [Self; 11] = [
        Self::Global,
        Self::None,
        Self::ThirtySecond,
        Self::Sixteenth,
        Self::Eighth,
        Self::Quarter,
        Self::Half,
        Self::Bar,
        Self::TwoBars,
        Self::FourBars,
        Self::EightBars,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Global => "Global",
            Self::None => "None",
            Self::ThirtySecond => "1/32",
            Self::Sixteenth => "1/16",
            Self::Eighth => "1/8",
            Self::Quarter => "1/4",
            Self::Half => "1/2",
            Self::Bar => "1 Bar",
            Self::TwoBars => "2 Bars",
            Self::FourBars => "4 Bars",
            Self::EightBars => "8 Bars",
        }
    }

    /// Launch step in ticks; `0` means "start immediately". `global_ticks` is
    /// the already resolved Session grid step.
    pub fn ticks(self, global_ticks: i64, bar_ticks: i64) -> i64 {
        let grid = match self {
            Self::Global => return global_ticks.max(0),
            Self::None => None,
            Self::ThirtySecond => Some(LaunchGrid::ThirtySecond),
            Self::Sixteenth => Some(LaunchGrid::Sixteenth),
            Self::Eighth => Some(LaunchGrid::Eighth),
            Self::Quarter => Some(LaunchGrid::Quarter),
            Self::Half => Some(LaunchGrid::Half),
            Self::Bar => Some(LaunchGrid::Bar),
            Self::TwoBars => Some(LaunchGrid::TwoBars),
            Self::FourBars => Some(LaunchGrid::FourBars),
            Self::EightBars => Some(LaunchGrid::EightBars),
        };
        grid.map_or(0, |grid| grid.ticks(bar_ticks))
    }
}

/// One step of a follow action.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum FollowStep {
    #[default]
    Stop,
    /// Restart the clip from its top.
    Again,
    Previous,
    Next,
    First,
    Last,
    /// A random clip of the track (the current one included).
    Any,
    /// A random clip of the track other than the current one.
    Other,
    /// The clip in scene `N` of the same track.
    JumpToScene(u64),
}

impl FollowStep {
    pub const ALL: [Self; 8] = [
        Self::Stop,
        Self::Again,
        Self::Previous,
        Self::Next,
        Self::First,
        Self::Last,
        Self::Any,
        Self::Other,
    ];

    pub fn label(self) -> String {
        match self {
            Self::Stop => "Stop".into(),
            Self::Again => "Again".into(),
            Self::Previous => "Previous".into(),
            Self::Next => "Next".into(),
            Self::First => "First".into(),
            Self::Last => "Last".into(),
            Self::Any => "Any".into(),
            Self::Other => "Other".into(),
            Self::JumpToScene(scene) => format!("Scene {scene}"),
        }
    }
}

/// When a follow action fires, counted from the launch.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum FollowAfter {
    /// After `N` bars. Zero reads as one bar.
    Bars(u16),
    /// After one pass of the clip's own length.
    Linked,
}

impl Default for FollowAfter {
    fn default() -> Self {
        Self::Bars(4)
    }
}

impl FollowAfter {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bars(_) => "Bars",
            Self::Linked => "Linked",
        }
    }
}

/// Ableton-style follow action: after the interval, take `a` with `chance`
/// percent probability, otherwise `b`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct FollowAction {
    #[serde(default)]
    pub after: FollowAfter,
    /// Chance of `a`, in percent (clamped to 0..=100 on load).
    #[serde(default = "full_chance")]
    pub chance: u8,
    #[serde(default = "default_follow_a")]
    pub a: FollowStep,
    #[serde(default)]
    pub b: FollowStep,
}

fn full_chance() -> u8 {
    100
}

fn default_follow_a() -> FollowStep {
    FollowStep::Next
}

impl Default for FollowAction {
    fn default() -> Self {
        Self {
            after: FollowAfter::default(),
            chance: full_chance(),
            a: default_follow_a(),
            b: FollowStep::default(),
        }
    }
}

impl FollowAction {
    pub fn bars(&self) -> Option<u16> {
        match self.after {
            FollowAfter::Bars(bars) => Some(bars.max(1)),
            FollowAfter::Linked => None,
        }
    }
}

/// Launch behaviour of one Session clip. Stored sparsely by clip id, so an
/// Arrangement clip and a slot with the stock behaviour keep no entry.
#[derive(Clone, Debug, Default, PartialEq, Hash, Serialize, Deserialize)]
pub struct ClipLaunch {
    pub clip: u64,
    #[serde(default)]
    pub mode: LaunchMode,
    #[serde(default)]
    pub repeat: RepeatRate,
    /// Start at the play position of the clip that was already playing.
    #[serde(default)]
    pub legato: bool,
    #[serde(default)]
    pub quantize: LaunchQuantize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<FollowAction>,
}

impl ClipLaunch {
    /// True when the entry only states the stock behaviour.
    pub fn is_stock(&self) -> bool {
        self.mode == LaunchMode::Trigger
            && self.repeat == RepeatRate::Quarter
            && !self.legato
            && self.quantize == LaunchQuantize::Global
            && self.follow.is_none()
    }
}

/// Scene properties applied when the scene is launched.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SceneSetting {
    pub scene: u64,
    /// Tempo applied at the scene's launch boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo: Option<Tempo>,
    /// Meter applied from the bar that holds the launch boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_signature: Option<TimeSignature>,
    /// Scene follow action (Jump to scene N, Stop, Again, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<FollowAction>,
}

impl SceneSetting {
    /// True when the setting holds nothing worth saving.
    pub fn is_empty(&self) -> bool {
        self.tempo.is_none() && self.time_signature.is_none() && self.follow.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub scenes: Vec<u64>,
    #[serde(default)]
    pub quantization: LaunchGrid,
    /// Per-clip launch modes, quantize overrides and follow actions. Sparse by
    /// clip id; scenes without an entry use the stock behaviour.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clip_launch: Vec<ClipLaunch>,
    /// Scene tempo/meter/follow, sparse by scene id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scene_settings: Vec<SceneSetting>,
    /// Follow-action chance seed. Saved with the project so a recorded
    /// performance repeats; older projects derive it from the project name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_seed: Option<u64>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            scenes: (1..=8).collect(),
            quantization: LaunchGrid::Bar,
            clip_launch: Vec::new(),
            scene_settings: Vec::new(),
            follow_seed: None,
        }
    }
}

impl Session {
    pub fn launch(&self, clip: u64) -> Option<&ClipLaunch> {
        self.clip_launch.iter().find(|launch| launch.clip == clip)
    }

    /// The clip's launch settings, created with the stock behaviour if needed.
    pub fn launch_mut(&mut self, clip: u64) -> &mut ClipLaunch {
        if let Some(index) = self
            .clip_launch
            .iter()
            .position(|launch| launch.clip == clip)
        {
            return &mut self.clip_launch[index];
        }
        self.clip_launch.push(ClipLaunch {
            clip,
            ..ClipLaunch::default()
        });
        self.clip_launch.last_mut().expect("just pushed")
    }

    /// Drop a clip's launch entry when it holds only stock behaviour.
    pub fn prune_launch(&mut self, clip: u64) {
        self.clip_launch
            .retain(|launch| launch.clip != clip || !launch.is_stock());
    }

    pub fn scene_setting(&self, scene: u64) -> Option<&SceneSetting> {
        self.scene_settings
            .iter()
            .find(|setting| setting.scene == scene)
    }

    pub fn scene_setting_mut(&mut self, scene: u64) -> &mut SceneSetting {
        if let Some(index) = self
            .scene_settings
            .iter()
            .position(|setting| setting.scene == scene)
        {
            return &mut self.scene_settings[index];
        }
        self.scene_settings.push(SceneSetting {
            scene,
            ..SceneSetting::default()
        });
        self.scene_settings.last_mut().expect("just pushed")
    }

    pub fn prune_scene_setting(&mut self, scene: u64) {
        self.scene_settings
            .retain(|setting| setting.scene != scene || !setting.is_empty());
    }
}

impl Project {
    pub fn next_object_id(&self) -> Option<u64> {
        self.tracks
            .iter()
            .flat_map(|track| {
                let input = match track.input_tap {
                    Some(crate::model::AudioInputTap::Track { track_id, .. }) => Some(track_id),
                    _ => None,
                };
                std::iter::once(track.id)
                    .chain(track.all_clips().map(|clip| clip.id))
                    .chain(track.take_ids())
                    .chain(input)
            })
            .max()
            .unwrap_or(0)
            .checked_add(1)
    }

    /// Give a cloned project its own object identity without breaking any
    /// reference: every track, clip, take and marker id and every id that
    /// points at one (group, send, input tap, take origin, Session launch
    /// entry, A/B side, automation/MIDI send target) moves by the same
    /// `offset`. The offset must be at least the current id space so no two
    /// ids can meet. A template clone uses this so editing it can never be
    /// confused with the project it came from.
    pub fn offset_object_ids(&mut self, offset: u64) -> Result<(), &'static str> {
        if offset == 0 {
            return Err("ID offset must be positive");
        }
        fn bump(id: &mut u64, offset: u64) -> Result<(), &'static str> {
            *id = id.checked_add(offset).ok_or("ID space exhausted")?;
            Ok(())
        }
        for entry in &mut self.pending_plugin_values {
            bump(&mut entry.track, offset)?;
        }
        for track in &mut self.tracks {
            bump(&mut track.id, offset)?;
            if let Some(group) = &mut track.group_id {
                bump(group, offset)?;
            }
            for send in &mut track.sends {
                bump(&mut send.return_id, offset)?;
            }
            if let Some(crate::model::AudioInputTap::Track { track_id, .. }) = &mut track.input_tap
            {
                bump(track_id, offset)?;
            }
            let mut offset_outputs = |instrument: &mut crate::BuiltinInstrument| {
                if let Some(rack) = &mut instrument.drum_rack {
                    for destination in rack.pad_outputs.values_mut() {
                        bump(destination, offset)?;
                    }
                }
                Ok(())
            };
            if let Some(instrument) = &mut track.instrument {
                offset_outputs(instrument)?;
            }
            for rack in &mut track.racks {
                rack.try_visit_native_instruments_mut(&mut offset_outputs)?;
            }
            for lane in &mut track.take_lanes {
                bump(&mut lane.id, offset)?;
                bump(&mut lane.take.id, offset)?;
                if let Some(origin) = &mut lane.take.take_id {
                    bump(origin, offset)?;
                }
            }
            for clip in track
                .clips
                .iter_mut()
                .chain(track.session_slots.values_mut())
            {
                bump(&mut clip.id, offset)?;
                if let Some(origin) = &mut clip.take_id {
                    bump(origin, offset)?;
                }
            }
            for lane in &mut track.automation {
                if let crate::model::AutomationTarget::Send { return_id } = &mut lane.target {
                    bump(return_id, offset)?;
                }
            }
            // A compressor or plug-in key from another track.
            for effect in &mut track.effects {
                if let Some(sidechain) = &mut effect.sidechain {
                    bump(&mut sidechain.source_track, offset)?;
                }
            }
            for insert in &mut track.live_inserts {
                if let Some(sidechain) = &mut insert.sidechain {
                    bump(&mut sidechain.source_track, offset)?;
                }
            }
        }
        for effect in &mut self.master.effects {
            if let Some(sidechain) = &mut effect.sidechain {
                bump(&mut sidechain.source_track, offset)?;
            }
        }
        for side in &mut self.ab_sides {
            bump(&mut side.track, offset)?;
        }
        for marker in &mut self.markers {
            bump(&mut marker.id, offset)?;
        }
        if let Some(session) = &mut self.session {
            for launch in &mut session.clip_launch {
                bump(&mut launch.clip, offset)?;
            }
        }
        for mapping in &mut self.midi_mappings {
            match &mut mapping.target {
                crate::midi_map::MidiTarget::Param(crate::model::AutomationTarget::Send {
                    return_id,
                }) => bump(return_id, offset)?,
                crate::midi_map::MidiTarget::Transport(
                    crate::midi_map::TransportAction::TrackArm(id)
                    | crate::midi_map::TransportAction::TrackMute(id)
                    | crate::midi_map::TransportAction::TrackSolo(id)
                    | crate::midi_map::TransportAction::TrackSelect(id),
                ) => bump(id, offset)?,
                _ => {}
            }
        }
        self.prepare_session()
    }

    /// Names the first captured Session clip that fails validation, so a
    /// load error can say which one instead of only that one is invalid.
    pub fn captured_clip_problem(&self) -> Option<String> {
        self.tracks.iter().find_map(|track| {
            track.clips.iter().find_map(|clip| {
                let capture = clip.session_capture.as_ref()?;
                let reason = if clip.start.ticks() < 0 {
                    "it starts before the project"
                } else if clip.duration.ticks() <= 0 {
                    "it has no length"
                } else if clip.take_id.is_some() {
                    "it also belongs to a take lane"
                } else if !capture.is_valid() {
                    "its recorded timing is out of range"
                } else {
                    return None;
                };
                Some(format!(
                    "captured session clip {} on track '{}' is invalid: {reason}",
                    clip.id, track.name
                ))
            })
        })
    }

    /// Called before installing a deserialized project or decoding its assets.
    pub fn prepare_session(&mut self) -> Result<(), &'static str> {
        let mut ids = HashSet::new();
        for track in &mut self.tracks {
            if !ids.insert(track.id)
                || !track.all_clips().all(|c| ids.insert(c.id))
                || !track.take_ids().all(|id| ids.insert(id))
            {
                return Err("duplicate track or clip ID");
            }
            for clip in &track.clips {
                if let Some(capture) = &clip.session_capture
                    && (clip.start.ticks() < 0
                        || clip.duration.ticks() <= 0
                        || clip.take_id.is_some()
                        || !capture.is_valid())
                {
                    return Err("invalid captured Session clip");
                }
            }
            if !track.take_lanes.is_empty()
                && (track.kind != TrackKind::Audio
                    || track.take_lanes.iter().any(|lane| {
                        !matches!(lane.take.kind, ClipKind::Audio(_))
                            || lane.take.duration.ticks() <= 0
                    }))
            {
                return Err("take lanes hold audio passes on an Audio track");
            }
            if track.take_lanes.len() > MAX_TAKE_LANES_PER_TRACK {
                return Err("track exceeds the take lane limit");
            }
            // A take reference is optional, recoverable metadata. If its
            // lane is not on this track, keep the audio but drop the stale
            // origin instead of refusing to open the project.
            let lane_ids: HashSet<u64> = track.take_lanes.iter().map(|lane| lane.id).collect();
            for clip in track.all_clips_mut() {
                if clip.take_id.is_some_and(|id| !lane_ids.contains(&id)) {
                    clip.take_id = None;
                }
            }
        }
        let count: usize = self.tracks.iter().map(|t| t.clips.len()).sum();
        if count > MAX_ARRANGEMENT_CLIPS || self.tracks.len() > MAX_TRACKS {
            return Err("project exceeds track or arrangement clip limit");
        }
        let captured_ids = self
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter(|clip| clip.session_capture.is_some())
            .map(|clip| clip.id)
            .collect::<HashSet<_>>();
        self.session_mixes.retain_mut(|mix| {
            mix.clips.retain(|clip| captured_ids.contains(clip));
            !mix.clips.is_empty() && !mix.events.is_empty()
        });
        if self
            .session_mixes
            .iter()
            .map(|mix| mix.events.len())
            .sum::<usize>()
            > crate::session_capture::MAX_MIXER_EVENTS
            || self
                .session_mixes
                .iter()
                .flat_map(|mix| &mix.events)
                .any(|event| !event.is_valid())
        {
            return Err("invalid captured Session mixer events");
        }
        if self.session.is_none() {
            if self.tracks.iter().any(|t| !t.session_slots.is_empty()) {
                return Err("Session slots require scenes");
            }
            let rows = self
                .tracks
                .iter()
                .map(|t| t.clips.len())
                .max()
                .unwrap_or(0)
                .max(8);
            let mut id = self.next_object_id().ok_or("ID space exhausted")?;
            id.checked_add(count as u64).ok_or("ID space exhausted")?;
            for t in &mut self.tracks {
                if !matches!(t.kind, TrackKind::Midi | TrackKind::Audio) {
                    continue;
                }
                for (row, original) in t.clips.iter().enumerate() {
                    let mut clip = original.clone();
                    clip.id = id;
                    id += 1;
                    clip.start = crate::MusicalTime::ZERO;
                    clip.duration = crate::MusicalTime::from_ticks(clip.session_loop_ticks());
                    clip.session_capture = None;
                    t.session_slots.insert(row as u64 + 1, clip);
                }
            }
            self.session = Some(Session {
                scenes: (1..=rows as u64).collect(),
                ..Session::default()
            });
        }
        let session = self.session.as_ref().unwrap();
        let scenes: HashSet<_> = session.scenes.iter().copied().collect();
        if scenes.len() != session.scenes.len() || scenes.len() > MAX_SCENES || scenes.is_empty() {
            return Err("invalid or duplicate Session scenes");
        }
        if self
            .tracks
            .iter()
            .map(|t| t.session_slots.len())
            .sum::<usize>()
            > MAX_SESSION_SLOTS
        {
            return Err("too many Session clips");
        }
        for track in &self.tracks {
            for (scene, clip) in &track.session_slots {
                if !scenes.contains(scene)
                    || clip.session_capture.is_some()
                    || clip.duration.ticks() <= 0
                    || !matches!(
                        (track.kind, &clip.kind),
                        (TrackKind::Audio, ClipKind::Audio(_))
                            | (TrackKind::Midi, ClipKind::Midi(_))
                    )
                {
                    return Err("invalid Session slot assignment");
                }
            }
        }
        // Sparse launch settings name a Session clip or scene. A stale name is
        // recoverable metadata, like a stale take origin: drop it instead of
        // refusing to open the project.
        let clip_ids: HashSet<u64> = self
            .tracks
            .iter()
            .flat_map(|track| track.session_slots.values().map(|clip| clip.id))
            .collect();
        if let Some(session) = self.session.as_mut() {
            let mut seen = HashSet::new();
            session.clip_launch.retain_mut(|launch| {
                if !clip_ids.contains(&launch.clip) || !seen.insert(launch.clip) {
                    return false;
                }
                if let Some(follow) = &mut launch.follow {
                    follow.chance = follow.chance.min(100);
                    if let FollowAfter::Bars(bars) = follow.after {
                        follow.after = FollowAfter::Bars(bars.clamp(1, 1024));
                    }
                }
                !launch.is_stock()
            });
            let mut seen = HashSet::new();
            session.scene_settings.retain_mut(|setting| {
                if !scenes.contains(&setting.scene) || !seen.insert(setting.scene) {
                    return false;
                }
                if setting.time_signature.is_some_and(|signature| {
                    TimeSignature::new(signature.numerator, signature.denominator).is_err()
                }) {
                    setting.time_signature = None;
                }
                if let Some(follow) = &mut setting.follow {
                    follow.chance = follow.chance.min(100);
                }
                !setting.is_empty()
            });
            if session.clip_launch.len() > MAX_SESSION_SLOTS {
                return Err("too many Session launch settings");
            }
        }
        self.next_object_id().ok_or("ID space exhausted")?;
        Ok(())
    }

    /// Stable seed for follow-action chance. A project that uses follow
    /// actions saves its seed; older projects derive one from the name, so a
    /// reopened performance repeats the same choices.
    pub fn follow_seed(&self) -> u64 {
        self.session
            .as_ref()
            .and_then(|session| session.follow_seed)
            .unwrap_or_else(|| {
                crate::model::midi_fx_seed_for_name(&self.name) ^ 0x9E37_79B9_7F4A_7C15
            })
    }

    /// Bar length in ticks at `tick`, following the project's meter changes.
    pub fn bar_ticks_at(&self, tick: i64) -> i64 {
        let (_, _, signature) = meter::MeterTimeline::new(self.time_signature, &self.meter_changes)
            .bar_at_tick(tick.max(0));
        meter::bar_ticks(signature)
    }

    /// Apply a scene's tempo and meter at `tick`, the launch boundary the
    /// Session grid chose. The tempo lands on the tempo map at that exact
    /// tick, so every frame before it keeps its timing; the meter applies from
    /// the bar that holds the boundary. Returns whether either changed.
    pub fn apply_scene_at(&mut self, scene: u64, tick: i64) -> bool {
        let Some(setting) = self
            .session
            .as_ref()
            .and_then(|session| session.scene_setting(scene))
            .cloned()
        else {
            return false;
        };
        let tick = tick.max(0);
        let mut changed = false;
        if let Some(tempo) = setting.tempo
            && self.tempo_map.tempo_at(MusicalTime::from_ticks(tick)).ok() != Some(tempo)
            && self
                .tempo_map
                .insert(MusicalTime::from_ticks(tick), tempo)
                .is_ok()
        {
            changed = true;
        }
        if let Some(signature) = setting.time_signature {
            let (bar, offset) =
                meter::bar_and_offset_of_tick(&self.meter_changes, self.time_signature, tick);
            let bar = if offset == 0 { bar } else { bar + 1 };
            let bar = u32::try_from(bar).unwrap_or(u32::MAX);
            if meter::meter_at(&self.meter_changes, self.time_signature, u64::from(bar))
                != signature
            {
                meter::set_meter(&mut self.meter_changes, self.time_signature, bar, signature);
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::{Clip, MidiClip, MusicalTime, PPQ, Tempo, Track};

    fn with_take(take_lanes: usize, comp_take: Option<u64>) -> Project {
        use crate::model::TakeLane;
        let mut project = Project::new("Takes", Tempo::default());
        let mut track = Track::new(7, "Guitar", TrackKind::Audio);
        for n in 0..take_lanes as u64 {
            track.take_lanes.push(TakeLane {
                id: 1000 + n,
                take: Clip {
                    id: 2000 + n,
                    start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(PPQ),
                    kind: ClipKind::Audio(crate::AudioClip::new("take.wav".into())),
                    scale_override: None,
                    envelopes: Vec::new(),
                    session_capture: None,
                    take_id: None,
                    groove: None,
                    color: None,
                },
                partial: false,
            });
        }
        if let Some(take) = comp_take {
            track.clips.push(Clip {
                id: 9000,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
                kind: ClipKind::Audio(crate::AudioClip::new("take.wav".into())),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: Some(take),
                groove: None,
                color: None,
            });
        }
        project.tracks.push(track);
        project
    }

    #[test]
    fn orphan_comp_take_references_are_dropped_on_load() {
        let mut project = with_take(2, Some(1001));
        assert!(project.prepare_session().is_ok());
        assert_eq!(project.tracks[0].clips[0].take_id, Some(1001));

        let mut missing = with_take(2, Some(4242));
        assert!(missing.prepare_session().is_ok());
        assert_eq!(missing.tracks[0].clips[0].take_id, None);

        // A take on another track does not satisfy the reference.
        let mut elsewhere = with_take(0, Some(1001));
        let mut other = Track::new(8, "Other", TrackKind::Audio);
        other.take_lanes = with_take(2, None).tracks[0].take_lanes.clone();
        elsewhere.tracks.push(other);
        assert!(elsewhere.prepare_session().is_ok());
        assert_eq!(elsewhere.tracks[0].clips[0].take_id, None);
    }

    #[test]
    fn session_slot_comp_references_repair_on_load() {
        let mut project = with_take(2, None);
        project.session = Some(Session {
            scenes: vec![1],
            ..Session::default()
        });
        project.tracks[0].session_slots.insert(
            1,
            Clip {
                id: 9100,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
                kind: ClipKind::Audio(crate::AudioClip::new("take.wav".into())),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: Some(4242),
                groove: None,
                color: None,
            },
        );
        assert!(project.prepare_session().is_ok());
        let repaired = &project.tracks[0].session_slots[&1];
        assert_eq!(repaired.take_id, None);
        assert_eq!(repaired.id, 9100);
        assert!(matches!(repaired.kind, ClipKind::Audio(_)));
    }

    #[test]
    fn take_lanes_are_bounded_per_track() {
        let mut at_limit = with_take(MAX_TAKE_LANES_PER_TRACK, None);
        assert!(at_limit.prepare_session().is_ok());
        let mut over = with_take(MAX_TAKE_LANES_PER_TRACK + 1, None);
        assert_eq!(
            over.prepare_session(),
            Err("track exceeds the take lane limit")
        );
    }

    fn legacy() -> Project {
        let mut project = Project::new("Review", Tempo::default());
        let mut track = Track::new(7, "Piano", TrackKind::Midi);
        track.clips.push(Clip {
            id: 9,
            start: MusicalTime::from_ticks(PPQ),
            duration: MusicalTime::from_ticks(2 * PPQ),
            kind: ClipKind::Midi(MidiClip::default()),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        project.tracks.push(track);
        project.tracks.push(Track::new(8, "Bus", TrackKind::Group));
        let mut old = serde_json::to_value(project).unwrap();
        old.as_object_mut().unwrap().remove("session");
        serde_json::from_value(old).unwrap()
    }

    #[test]
    fn legacy_migration_then_sparse_reordered_scene_roundtrip() {
        let mut p = legacy();
        let arrangement = p.tracks[0].clips.clone();
        p.prepare_session().unwrap();
        assert_eq!(p.tracks[0].clips, arrangement);
        assert!(p.tracks[1].session_slots.is_empty());
        let mut slot = p.tracks[0].session_slots.remove(&1).unwrap();
        assert_eq!(slot.id, 10);
        assert_eq!(slot.start, MusicalTime::ZERO);
        slot.duration = MusicalTime::from_ticks(PPQ / 2);
        p.tracks[0].session_slots.insert(8, slot);
        let layout = p.session.as_mut().unwrap();
        layout.scenes.reverse();
        layout.quantization = LaunchGrid::Sixteenth;
        let mut restored: Project =
            serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        restored.prepare_session().unwrap();
        assert_eq!(p, restored);
        assert_eq!(restored.tracks[0].clips, arrangement);
        assert_eq!(restored.next_object_id(), Some(11));
        restored.tracks[0].session_slots.clear();
        restored.prepare_session().unwrap();
        assert!(restored.tracks[0].session_slots.is_empty());
    }

    #[test]
    fn reject_orphan_scene_duplicate_ids_and_bus_cells() {
        let mut p = legacy();
        p.prepare_session().unwrap();
        let slot = p.tracks[0].session_slots.remove(&1).unwrap();
        p.tracks[0].session_slots.insert(99, slot.clone());
        assert!(p.prepare_session().is_err());
        p.tracks[0].session_slots.clear();
        p.tracks[1].session_slots.insert(1, slot.clone());
        assert!(p.prepare_session().is_err());
        p.tracks[1].session_slots.clear();
        p.tracks[0].session_slots.insert(1, Clip { id: 9, ..slot });
        assert!(p.prepare_session().is_err());
    }

    fn session_project() -> Project {
        let mut p = Project::new("Launch", Tempo::from_bpm(120.0).unwrap());
        let mut track = Track::new(7, "Drums", TrackKind::Midi);
        for (scene, id) in [(1_u64, 20_u64), (2, 21), (4, 22)] {
            track.session_slots.insert(
                scene,
                Clip {
                    id,
                    start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(4 * PPQ),
                    kind: ClipKind::Midi(MidiClip::default()),
                    scale_override: None,
                    envelopes: Vec::new(),
                    session_capture: None,
                    take_id: None,
                    groove: None,
                    color: None,
                },
            );
        }
        p.tracks.push(track);
        p.prepare_session().unwrap();
        p
    }

    #[test]
    fn launch_steps_follow_the_bar_and_meter() {
        assert_eq!(LaunchGrid::None.ticks(3840), 0);
        assert_eq!(LaunchGrid::ThirtySecond.ticks(3840), PPQ / 8);
        assert_eq!(LaunchGrid::Sixteenth.ticks(3840), PPQ / 4);
        assert_eq!(LaunchGrid::Eighth.ticks(3840), PPQ / 2);
        assert_eq!(LaunchGrid::Quarter.ticks(3840), PPQ);
        assert_eq!(LaunchGrid::Half.ticks(3840), 2 * PPQ);
        assert_eq!(LaunchGrid::Bar.ticks(3360), 3360, "7/8 bar");
        assert_eq!(LaunchGrid::TwoBars.ticks(3360), 2 * 3360);
        assert_eq!(LaunchGrid::FourBars.ticks(3360), 4 * 3360);
        assert_eq!(LaunchGrid::EightBars.ticks(3360), 8 * 3360);
        // Global and None resolve around the Session grid step.
        assert_eq!(LaunchQuantize::Global.ticks(960, 3840), 960);
        assert_eq!(LaunchQuantize::Global.ticks(0, 3840), 0);
        assert_eq!(LaunchQuantize::None.ticks(960, 3840), 0);
        assert_eq!(LaunchQuantize::Bar.ticks(960, 3360), 3360);
        assert_eq!(LaunchQuantize::EightBars.ticks(960, 3360), 8 * 3360);
        assert_eq!(RepeatRate::Sixteenth.ticks(3840), PPQ / 4);
        assert_eq!(RepeatRate::Bar.ticks(3360), 3360);
        assert_eq!(FollowAction::default().bars(), Some(4));
        assert_eq!(
            FollowAction {
                after: FollowAfter::Linked,
                ..FollowAction::default()
            }
            .bars(),
            None
        );
    }

    #[test]
    fn clip_launch_and_scene_settings_roundtrip_and_survive_reopen() {
        let mut p = session_project();
        let layout = p.session.as_mut().unwrap();
        layout.quantization = LaunchGrid::Eighth;
        layout.follow_seed = Some(0x1234_5678_9ABC_DEF0);
        let launch = layout.launch_mut(21);
        launch.mode = LaunchMode::Repeat;
        launch.repeat = RepeatRate::Half;
        launch.legato = true;
        launch.quantize = LaunchQuantize::TwoBars;
        launch.follow = Some(FollowAction {
            after: FollowAfter::Bars(2),
            chance: 40,
            a: FollowStep::Next,
            b: FollowStep::JumpToScene(4),
        });
        // A stock entry is not stored.
        layout.launch_mut(20);
        layout.prune_launch(20);
        let scene = layout.scene_setting_mut(2);
        scene.tempo = Tempo::from_bpm(140.0).ok();
        scene.time_signature = TimeSignature::new(7, 8).ok();
        scene.follow = Some(FollowAction {
            after: FollowAfter::Bars(8),
            chance: 100,
            a: FollowStep::JumpToScene(1),
            b: FollowStep::Stop,
        });
        let bytes = serde_json::to_vec(&p).unwrap();
        let mut restored: Project = serde_json::from_slice(&bytes).unwrap();
        restored.prepare_session().unwrap();
        assert_eq!(restored, p);
        let restored = restored.session.as_ref().unwrap();
        assert_eq!(restored.clip_launch.len(), 1);
        assert_eq!(restored.launch(21), p.session.as_ref().unwrap().launch(21));
        assert_eq!(restored.follow_seed, Some(0x1234_5678_9ABC_DEF0));
        assert_eq!(
            restored.scene_setting(2).and_then(|scene| scene.tempo),
            Tempo::from_bpm(140.0).ok()
        );
    }

    #[test]
    fn projects_without_launch_settings_load_unchanged() {
        let p = session_project();
        let mut old = serde_json::to_value(&p).unwrap();
        let session = old
            .get_mut("session")
            .and_then(serde_json::Value::as_object_mut)
            .unwrap();
        for field in ["clip_launch", "scene_settings", "follow_seed"] {
            assert!(
                session.remove(field).is_none(),
                "{field} is skipped when empty"
            );
        }
        let mut loaded: Project = serde_json::from_value(old).unwrap();
        loaded.prepare_session().unwrap();
        assert_eq!(loaded, p);
        assert_eq!(loaded.session.as_ref().unwrap().clip_launch.len(), 0);
        assert_eq!(loaded.schema_version, crate::CURRENT_SCHEMA_VERSION);
        // A project without a saved seed still repeats its follow choices.
        assert_eq!(loaded.follow_seed(), p.follow_seed());
    }

    #[test]
    fn stale_launch_settings_are_repaired_on_load() {
        let mut p = session_project();
        let layout = p.session.as_mut().unwrap();
        layout.launch_mut(999).mode = LaunchMode::Toggle;
        layout.launch_mut(21).follow = Some(FollowAction {
            chance: 200,
            ..FollowAction::default()
        });
        layout.scene_setting_mut(99).tempo = Tempo::from_bpm(90.0).ok();
        layout.scene_setting_mut(1).time_signature = Some(TimeSignature {
            numerator: 0,
            denominator: 3,
        });
        let mut restored: Project =
            serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        restored.prepare_session().unwrap();
        let layout = restored.session.as_ref().unwrap();
        assert!(layout.launch(999).is_none(), "unknown clip is dropped");
        assert_eq!(layout.launch(21).unwrap().follow.unwrap().chance, 100);
        assert!(
            layout.scene_setting(99).is_none(),
            "unknown scene is dropped"
        );
        assert!(
            layout.scene_setting(1).is_none(),
            "an invalid meter is dropped, not the project"
        );
    }

    #[test]
    fn scene_tempo_applies_at_its_launch_tick_without_moving_earlier_frames() {
        let mut p = session_project();
        p.session.as_mut().unwrap().scene_setting_mut(2).tempo = Tempo::from_bpm(140.0).ok();
        let rate = 48_000;
        let boundary = 2 * p.bar_ticks_at(0); // bar 3, the scene's launch step
        let old_boundary = p
            .tempo_map
            .sample_frame_at(MusicalTime::from_ticks(boundary), rate)
            .unwrap();
        assert!(p.apply_scene_at(2, boundary));
        assert_eq!(
            p.tempo_map
                .sample_frame_at(MusicalTime::from_ticks(boundary), rate)
                .unwrap(),
            old_boundary,
            "every frame up to the launch boundary keeps its timing"
        );
        assert_eq!(
            p.tempo_map
                .bpm_at(MusicalTime::from_ticks(boundary))
                .unwrap(),
            140.0
        );
        assert_eq!(
            p.tempo_map
                .bpm_at(MusicalTime::from_ticks(boundary - 1))
                .unwrap(),
            120.0
        );
        // The next bar is shorter in frames at 140 than at 120.
        let next = p
            .tempo_map
            .sample_frame_at(
                MusicalTime::from_ticks(boundary + p.bar_ticks_at(boundary)),
                rate,
            )
            .unwrap();
        let span_at_120 = old_boundary
            - p.tempo_map
                .sample_frame_at(MusicalTime::ZERO, rate)
                .unwrap();
        assert!(
            next - old_boundary < span_at_120,
            "launching scene 2 speeds up"
        );
        // Reopening keeps the scene and the tempo the launch applied.
        let mut reopened: Project =
            serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        reopened.prepare_session().unwrap();
        assert!(!reopened.apply_scene_at(2, boundary));
        assert_eq!(
            reopened
                .tempo_map
                .bpm_at(MusicalTime::from_ticks(boundary))
                .unwrap(),
            140.0
        );
    }

    #[test]
    fn offset_object_ids_moves_every_object_and_reference_together() {
        let mut p = session_project();
        // A group bus, a member routed into it, a send, an input tap, a take
        // lane, an A/B side, a marker, a MIDI-learn send and Session launch
        // data all point at object ids, so they must move with them.
        let group = Track::new(8, "Bus", TrackKind::Group);
        let mut member = Track::new(9, "Member", TrackKind::Audio);
        member.group_id = Some(8);
        member
            .sends
            .push(crate::model::TrackSend::post_fader(8, 0.5));
        member.input_tap = Some(crate::model::AudioInputTap::Track {
            track_id: 9,
            stage: crate::model::TrackTapStage::PreFx,
        });
        member.take_lanes.push(crate::model::TakeLane {
            id: 40,
            take: Clip {
                id: 41,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
                kind: ClipKind::Audio(crate::model::AudioClip::new("take.wav".into())),
                scale_override: None,
                session_capture: None,
                take_id: Some(40),
                groove: None,
                color: None,
                envelopes: Vec::new(),
            },
            partial: false,
        });
        member.clips.push(Clip {
            id: 42,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Audio(crate::model::AudioClip::new("comp.wav".into())),
            scale_override: None,
            session_capture: None,
            take_id: Some(40),
            groove: None,
            color: None,
            envelopes: Vec::new(),
        });
        let mut comp =
            crate::model::BuiltinEffect::new(crate::model::BuiltinEffectKind::Compressor);
        comp.sidechain = Some(crate::model::SidechainConfig::new(9));
        member.effects.push(comp);
        member.live_inserts.push(crate::model::ClapLiveInsert {
            uid: 77,
            bundle: "x.clap".into(),
            class_id: String::new(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: Some(crate::model::SidechainConfig::new(8)),
        });
        p.tracks.push(member);
        p.tracks.push(group);
        p.ab_sides.push(crate::model::DeviceAbSide {
            track: 9,
            device: 3,
            side: crate::model::AbSide::B,
        });
        p.markers.push(crate::model::Marker {
            id: 55,
            at: MusicalTime::ZERO,
            name: "Intro".into(),
            color: crate::model::TimelineColor::Ember,
        });
        p.midi_mappings.push(crate::midi_map::MidiMapping {
            port: String::new(),
            channel: None,
            control: crate::midi_map::MidiControl::Cc(20),
            mode: crate::midi_map::MidiLearnMode::Absolute,
            min: 0.0,
            max: 1.0,
            takeover: crate::midi_map::MidiTakeover::Jump,
            target: crate::midi_map::MidiTarget::Param(crate::model::AutomationTarget::Send {
                return_id: 8,
            }),
        });
        let mut transport = p.midi_mappings[0].clone();
        transport.target =
            crate::midi_map::MidiTarget::Transport(crate::midi_map::TransportAction::TrackMute(9));
        p.midi_mappings.push(transport);
        let launch = p.session.as_mut().unwrap().launch_mut(20);
        launch.follow = Some(crate::session::FollowAction::default());
        let offset = p.next_object_id().unwrap();
        let before = p.clone();
        p.pending_plugin_values
            .push(crate::plugin_state::PendingPluginValues {
                track: 9,
                insert: 77,
                bundle: "x.clap".into(),
                class_id: String::new(),
                values: vec![(7, 0.9)],
            });
        p.offset_object_ids(offset).unwrap();
        assert_eq!(p.pending_plugin_values[0].track, 9 + offset);
        assert_eq!(p.pending_plugin_values[0].insert, 77);
        assert_eq!(
            p.next_object_id(),
            before.next_object_id().map(|id| id + offset)
        );
        let member = p
            .tracks
            .iter()
            .find(|track| track.id == 9 + offset)
            .unwrap();
        assert_eq!(member.group_id, Some(8 + offset));
        assert_eq!(member.sends[0].return_id, 8 + offset);
        assert_eq!(
            member.input_tap,
            Some(crate::model::AudioInputTap::Track {
                track_id: 9 + offset,
                stage: crate::model::TrackTapStage::PreFx,
            })
        );
        let lane = &member.take_lanes[0];
        assert_eq!(lane.id, 40 + offset);
        assert_eq!(lane.take.id, 41 + offset);
        assert_eq!(lane.take.take_id, Some(40 + offset));
        assert_eq!(member.clips[0].id, 42 + offset);
        assert_eq!(member.clips[0].take_id, Some(40 + offset));
        assert_eq!(
            member.effects[0].sidechain.as_ref().unwrap().source_track,
            9 + offset
        );
        assert_eq!(
            member.live_inserts[0]
                .sidechain
                .as_ref()
                .unwrap()
                .source_track,
            8 + offset
        );
        assert_eq!(
            p.midi_mappings[1].target,
            crate::midi_map::MidiTarget::Transport(crate::midi_map::TransportAction::TrackMute(
                9 + offset
            ))
        );
        assert_eq!(p.ab_sides[0].track, 9 + offset);
        assert_eq!(p.markers[0].id, 55 + offset);
        assert!(p.session.as_ref().unwrap().launch(20 + offset).is_some());
        assert!(p.session.as_ref().unwrap().launch(20).is_none());
        assert_eq!(
            p.midi_mappings[0].target,
            crate::midi_map::MidiTarget::Param(crate::model::AutomationTarget::Send {
                return_id: 8 + offset
            })
        );
        // The moved project still validates and round-trips.
        let restored: Project = serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        let mut restored = restored;
        restored.prepare_session().unwrap();
        assert_eq!(restored, p);
        // A zero offset cannot be mistaken for independence.
        assert!(p.offset_object_ids(0).is_err());
    }

    #[test]
    fn scene_meter_applies_from_the_bar_that_holds_the_boundary() {
        let mut p = session_project();
        p.session
            .as_mut()
            .unwrap()
            .scene_setting_mut(4)
            .time_signature = TimeSignature::new(3, 4).ok();
        // Mid-bar boundary: the change takes effect at the next bar line.
        assert!(p.apply_scene_at(4, PPQ));
        assert_eq!(p.bar_ticks_at(0), 4 * PPQ);
        assert_eq!(p.bar_ticks_at(4 * PPQ), 3 * PPQ);
        assert_eq!(
            p.meter_changes,
            vec![(1, TimeSignature::new(3, 4).unwrap())]
        );
    }

    #[test]
    fn captured_clip_problem_names_the_clip_and_track() {
        use crate::session_capture::{CapturedSessionClip, CapturedSessionCue};
        let mut project = Project::new("Captured", crate::Tempo::default());
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        let mut clip = Clip {
            id: 7,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(MidiClip::default()),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: Some(CapturedSessionClip {
                loop_ticks: std::num::NonZeroU64::new(PPQ as u64).unwrap(),
                phase_ticks: 0,
                launch_age_ticks: 0,
                start_offset_ns: 0,
                end_offset_ns: 0,
                cue: CapturedSessionCue::Initial,
                follow_stop: false,
                source_clip: 9,
                opening_audio: None,
            }),
            take_id: None,
            groove: None,
            color: None,
        };
        track.clips.push(clip.clone());
        project.tracks.push(track);
        assert_eq!(project.captured_clip_problem(), None);
        clip.duration = MusicalTime::from_ticks(0);
        project.tracks[0].clips[0] = clip;
        assert_eq!(
            project.prepare_session(),
            Err("invalid captured Session clip")
        );
        assert_eq!(
            project.captured_clip_problem().as_deref(),
            Some("captured session clip 7 on track 'Keys' is invalid: it has no length")
        );
    }
}
