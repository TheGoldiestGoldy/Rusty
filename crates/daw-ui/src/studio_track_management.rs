// SPDX-License-Identifier: GPL-3.0-or-later
// Track management used by BOTH Arrangement and Session. Group strips are
// actual graph return buses, not labels or duplicated child faders.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TrackAction {
    Print(u64, TrackPrint),
    Unfreeze(u64),
    Flatten(u64),
    /// Render the take comp into one new clip; takes stay (brief 210).
    FlattenComp(u64),
    /// Show or hide the take lanes under a track.
    ToggleTakeLanes(u64),
    AddMidi,
    AddAudio,
    ImportAudioToTrack(u64),
    NewGroup(Option<u64>),
    AddMidiToGroup(u64),
    AddAudioToGroup(u64),
    BeginRename(u64),
    MoveToGroup(u64, u64),
    Ungroup(u64),
    AddAutomation(u64, daw_core::AutomationTarget),
    /// Lane for the plug-in parameter last moved on this track.
    AddLastTouchedAutomation(u64),
    Remove(u64),
    CopyChannel(u64),
    DuplicateChannel(u64),
    /// Paste the channel clipboard as a new channel below this track.
    PasteChannel(u64),
    /// A new return channel ("A Return" …) with a wet reverb.
    AddReturn,
    /// Persisted strip/clip/Session colour (`None` follows the palette).
    SetColor(u64, Option<daw_core::TimelineColor>),
}

impl TrackAction {
    /// The channel whose menu it came from.
    fn channel(&self) -> Option<u64> {
        match *self {
            Self::AddMidi | Self::AddAudio | Self::AddReturn => None,
            Self::NewGroup(channel) => channel,
            Self::Print(id, _)
            | Self::Unfreeze(id)
            | Self::Flatten(id)
            | Self::FlattenComp(id)
            | Self::ToggleTakeLanes(id)
            | Self::ImportAudioToTrack(id)
            | Self::AddMidiToGroup(id)
            | Self::AddAudioToGroup(id)
            | Self::BeginRename(id)
            | Self::MoveToGroup(id, _)
            | Self::Ungroup(id)
            | Self::AddAutomation(id, _)
            | Self::AddLastTouchedAutomation(id)
            | Self::Remove(id)
            | Self::CopyChannel(id)
            | Self::DuplicateChannel(id)
            | Self::PasteChannel(id)
            | Self::SetColor(id, _) => Some(id),
        }
    }
}

pub(super) struct GroupMenuEntry {
    pub(super) id: u64,
    pub(super) name: String,
    pub(super) ancestors: Vec<u64>,
}

pub(super) fn group_menu_entries(project: &Project) -> Vec<GroupMenuEntry> {
    project
        .tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Group)
        .map(|track| GroupMenuEntry {
            id: track.id,
            name: track.name.clone(),
            ancestors: project
                .group_ancestors(track)
                .map(|parent| parent.id)
                .collect(),
        })
        .collect()
}

/// What a channel menu is about.
#[derive(Clone, Copy)]
pub(super) struct ChannelMenuTarget<'a> {
    pub(super) track: u64,
    pub(super) name: &'a str,
    pub(super) kind: TrackKind,
    pub(super) group: Option<u64>,
    /// How many highlighted channels its rows act on, this one among them.
    pub(super) several: usize,
}

impl<'a> ChannelMenuTarget<'a> {
    pub(super) fn new(track: &'a Track, highlighted: &[u64]) -> Self {
        Self {
            track: track.id,
            name: &track.name,
            kind: track.kind,
            group: track.group_id,
            several: several_with(highlighted, track.id),
        }
    }

    pub(super) fn head(&self) -> (&'a str, std::borrow::Cow<'a, str>) {
        menu_subject("channel", self.name, self.several)
    }

    /// A row that means one channel only. Among several it says which.
    fn one(&self, alone: &'static str, among: impl Fn(String) -> String) -> EgMenuItem<'static> {
        if self.several > 1 {
            EgMenuItem::new(among(menu_name(self.name)))
        } else {
            EgMenuItem::new(alone)
        }
    }
}

pub(super) fn track_context_menu(
    ui: &mut egui::Ui,
    target: ChannelMenuTarget<'_>,
    groups: &[GroupMenuEntry],
    can_paste: bool,
    action: &mut Option<TrackAction>,
) {
    let ChannelMenuTarget {
        track: track_id,
        kind,
        group: current_group,
        several,
        ..
    } = target;
    let many = several > 1;
    channel_clipboard_menu(ui, track_id, kind, many, can_paste, action);
    eg_menu_rule(ui);
    if ui
        .add(target.one("rename channel…", |name| format!("rename {name}…")))
        .clicked()
    {
        *action = Some(TrackAction::BeginRename(track_id));
        ui.close();
    }
    eg_submenu(ui, EgMenuItem::new("channel colour"), |ui| {
        for color in daw_core::TimelineColor::ALL {
            let name = color.label().to_lowercase();
            if ui
                .add(EgMenuItem::new(&name).swatch(Some(eg_timeline_color(color))))
                .clicked()
            {
                *action = Some(TrackAction::SetColor(track_id, Some(color)));
                ui.close();
            }
        }
        eg_menu_rule(ui);
        if ui.add(EgMenuItem::new("default").swatch(None)).clicked() {
            *action = Some(TrackAction::SetColor(track_id, None));
            ui.close();
        }
    })
    .help(
        "CHANNEL COLOUR",
        "colour this channel's clips, mixer strip and session column.",
    );
    eg_menu_rule(ui);
    if ui.add(EgMenuItem::new("new midi track")).clicked() {
        *action = Some(TrackAction::AddMidi);
        ui.close();
    }
    if ui.add(EgMenuItem::new("new audio track…")).clicked() {
        *action = Some(TrackAction::AddAudio);
        ui.close();
    }
    if ui
        .add(EgMenuItem::new("add return track"))
        .help(
            "ADD RETURN",
            "a shared effect channel with a reverb. feed it with each channel's send knob.",
        )
        .clicked()
    {
        *action = Some(TrackAction::AddReturn);
        ui.close();
    }
    if kind == TrackKind::Audio
        && ui
            .add(target.one("import audio clip into this channel…", |name| {
                format!("import audio clip into {name}…")
            }))
            .clicked()
    {
        *action = Some(TrackAction::ImportAudioToTrack(track_id));
        ui.close();
    }
    if kind == TrackKind::Group {
        if ui
            .add(target.one("midi track in this group", |name| {
                format!("midi track in {name}")
            }))
            .clicked()
        {
            *action = Some(TrackAction::AddMidiToGroup(track_id));
            ui.close();
        }
        if ui
            .add(target.one("audio track in this group…", |name| {
                format!("audio track in {name}…")
            }))
            .clicked()
        {
            *action = Some(TrackAction::AddAudioToGroup(track_id));
            ui.close();
        }
    }
    if matches!(kind, TrackKind::Audio | TrackKind::Midi | TrackKind::Group) {
        if ui
            .add(EgMenuItem::new(match kind {
                _ if many => "group these channels into new bus",
                TrackKind::Group => "group this bus into new bus",
                _ => "group this channel into new bus",
            }))
            .help(
                "NEW GROUP",
                if many {
                    "route these channels through one new group, where the first of them is now."
                } else {
                    "route this channel through a new group at its current position."
                },
            )
            .clicked()
        {
            *action = Some(TrackAction::NewGroup(Some(track_id)));
            ui.close();
        }
        let destinations = groups.iter().filter(|group| {
            group.id != track_id
                && Some(group.id) != current_group
                && !group.ancestors.contains(&track_id)
        });
        if destinations.clone().next().is_some() {
            eg_submenu(ui, EgMenuItem::new("move to group"), |ui| {
                for group in destinations {
                    if ui
                        .add(EgMenuItem::new(&group.name))
                        .help(
                            "MOVE TO GROUP",
                            if many {
                                "route these channels into the selected group."
                            } else {
                                "route this channel into the selected group."
                            },
                        )
                        .clicked()
                    {
                        *action = Some(TrackAction::MoveToGroup(track_id, group.id));
                        ui.close();
                    }
                }
            });
        }
        if current_group.is_some()
            && ui
                .add(EgMenuItem::new("remove from group"))
                .help(
                    "REMOVE FROM GROUP",
                    if many {
                        "route these channels directly to the master."
                    } else {
                        "route this channel directly to the master."
                    },
                )
                .clicked()
        {
            *action = Some(TrackAction::Ungroup(track_id));
            ui.close();
        }
    }
    if matches!(
        kind,
        TrackKind::Midi | TrackKind::Audio | TrackKind::Group | TrackKind::Return
    ) {
        let row = target.one("automation", |name| format!("automation of {name}"));
        eg_submenu(ui, row, |ui| {
            if ui
                .add(EgMenuItem::new("show last-moved plug-in parameter"))
                .help(
                    "PLUG-IN AUTOMATION",
                    "add a lane for the plug-in parameter you moved last on this channel.",
                )
                .clicked()
            {
                *action = Some(TrackAction::AddLastTouchedAutomation(track_id));
                ui.close();
            }
            for (target, label) in [
                (daw_core::AutomationTarget::Volume, "show volume automation"),
                (daw_core::AutomationTarget::Pan, "show pan automation"),
            ] {
                if ui.add(EgMenuItem::new(label)).clicked() {
                    *action = Some(TrackAction::AddAutomation(track_id, target));
                    ui.close();
                }
            }
        });
    }
    eg_menu_rule(ui);
    let delete = match kind {
        _ if many => "delete channels",
        TrackKind::Group => "delete group (keep its channels)",
        TrackKind::Return => "delete return (and the sends to it)",
        _ => "delete channel",
    };
    if ui
        .add(EgMenuItem::new(delete).keys("del"))
        .help(
            "DELETE CHANNEL",
            if many {
                "remove these channels with their clips, devices and automation. rusty asks first unless delete warnings are off. ctrl+z brings them back."
            } else {
                "remove this channel with its clips, devices and automation. rusty asks first unless delete warnings are off. ctrl+z brings it back."
            },
        )
        .clicked()
    {
        *action = Some(TrackAction::Remove(track_id));
        ui.close();
    }
}

pub(super) fn empty_track_context_menu(ui: &mut egui::Ui, action: &mut Option<TrackAction>) {
    if ui.add(EgMenuItem::new("new midi track")).clicked() {
        *action = Some(TrackAction::AddMidi);
        ui.close();
    }
    if ui.add(EgMenuItem::new("new empty audio track")).clicked() {
        *action = Some(TrackAction::AddAudio);
        ui.close();
    }
    if ui.add(EgMenuItem::new("new empty group bus")).clicked() {
        *action = Some(TrackAction::NewGroup(None));
        ui.close();
    }
    if ui
        .add(EgMenuItem::new("add return track"))
        .help(
            "ADD RETURN",
            "a shared effect channel with a reverb. feed it with each channel's send knob.",
        )
        .clicked()
    {
        *action = Some(TrackAction::AddReturn);
        ui.close();
    }
}

/// Shortest a mixer channel fader gets before the strip scrolls instead.
const MIXER_FADER_MIN: f32 = 56.0;

impl Studio {
    pub(super) fn apply_track_action(&mut self, action: TrackAction) {
        // Using a channel's menu puts the channel in focus for Ctrl+C/V/D and
        // Delete. Several selected channels stay selected together.
        self.edit_focus = EditFocus::Channel;
        if let Some(id) = action.channel()
            && self.project.tracks.iter().any(|track| track.id == id)
        {
            self.selected_track = Some(id);
            if !self.selected_tracks.contains(&id) {
                self.selected_tracks = vec![id];
            }
        }
        match action {
            TrackAction::CopyChannel(id) => self.copy_channels(&self.highlighted_with(id)),
            TrackAction::DuplicateChannel(id) => {
                self.duplicate_channels(&self.highlighted_with(id));
            }
            TrackAction::PasteChannel(id) => self.paste_channel(Some(id)),
            TrackAction::Print(id, purpose) => {
                if let Err(error) = self.print_track(id, purpose) {
                    self.error = Some(error);
                }
            }
            TrackAction::Unfreeze(id) | TrackAction::Flatten(id) => {
                if let Err(error) =
                    self.change_frozen_track(id, matches!(action, TrackAction::Flatten(_)))
                {
                    self.error = Some(error);
                }
            }
            TrackAction::FlattenComp(id) => {
                if let Err(error) = self.flatten_comp(id) {
                    self.error = Some(error);
                }
            }
            TrackAction::ToggleTakeLanes(id) => {
                if let Some(track) = self.project.track_mut(id) {
                    track.take_lanes_collapsed = !track.take_lanes_collapsed;
                    self.dirty = true;
                }
            }
            TrackAction::AddMidi => self.add_midi_track_from_ui(),
            TrackAction::AddReturn => self.add_return_track(),
            TrackAction::SetColor(id, color) => {
                let ids = self.highlighted_with(id);
                for track in &mut self.project.tracks {
                    if ids.contains(&track.id) {
                        track.color = color;
                        self.dirty = true;
                    }
                }
            }
            TrackAction::AddAutomation(id, target) => self.add_automation_lane(id, target),
            TrackAction::AddLastTouchedAutomation(id) => self.add_last_touched_automation(id),
            TrackAction::AddAudio => self.request_audio_track(None),
            TrackAction::ImportAudioToTrack(id) => {
                self.choose_audio_file(move |studio, path| studio.session_append_audio(id, path));
            }
            TrackAction::AddMidiToGroup(group) => {
                if self
                    .project
                    .tracks
                    .iter()
                    .any(|t| t.id == group && t.kind == TrackKind::Group)
                {
                    let before = self.project.tracks.len();
                    self.add_midi_track_from_ui();
                    if self.project.tracks.len() > before
                        && let Some(id) = self.selected_track
                    {
                        self.assign_group(id, Some(group));
                    }
                }
            }
            TrackAction::AddAudioToGroup(group) => {
                if self
                    .project
                    .tracks
                    .iter()
                    .any(|t| t.id == group && t.kind == TrackKind::Group)
                {
                    self.request_audio_track(Some(group));
                }
            }
            TrackAction::NewGroup(member) => {
                if self.project.tracks.len() >= MAX_TRACKS {
                    self.error = Some(format!("maximum {MAX_TRACKS} tracks and groups"));
                    return;
                }
                let mut members = member
                    .map(|member| self.top_channels(&self.highlighted_with(member)))
                    .unwrap_or_default();
                members.retain(|id| {
                    self.project.tracks.iter().any(|track| {
                        track.id == *id
                            && matches!(
                                track.kind,
                                TrackKind::Audio | TrackKind::Midi | TrackKind::Group
                            )
                    })
                });
                let index = if member.is_some() {
                    let Some(&member) = members.first() else {
                        return;
                    };
                    let Some(index) = self
                        .project
                        .tracks
                        .iter()
                        .position(|track| track.id == member)
                    else {
                        return;
                    };
                    index
                } else {
                    self.project.tracks.len()
                };
                let id = self.take_next_id();
                let n = self
                    .project
                    .tracks
                    .iter()
                    .filter(|t| t.kind == TrackKind::Group)
                    .count()
                    + 1;
                let mut group = Track::new(id, format!("GROUP {n}"), TrackKind::Group);
                if member.is_some() {
                    let track = &mut self.project.tracks[index];
                    group.group_id = track.group_id.replace(id);
                }
                self.project.tracks.insert(index, group);
                self.project.keep_returns_last();
                for &other in members.iter().skip(1) {
                    self.assign_group(other, Some(id));
                }
                self.selected_track = Some(id);
                self.selected_tracks = vec![id];
                self.dirty = true;
                self.restart_for_edit();
            }
            TrackAction::BeginRename(id) => {
                if let Some(track) = self.project.tracks.iter().find(|track| track.id == id) {
                    self.track_rename = Some((id, track.name.clone()));
                }
            }
            TrackAction::MoveToGroup(id, group) => {
                for id in self.top_channels(&self.highlighted_with(id)) {
                    if id != group {
                        self.assign_group(id, Some(group));
                    }
                }
            }
            TrackAction::Ungroup(id) => {
                for id in self.highlighted_with(id) {
                    self.assign_group(id, None);
                }
            }
            TrackAction::Remove(id) => self.ask_to_remove_channels(self.highlighted_with(id)),
        }
    }

    /// The channels that a menu or a key on `id` is about: all highlighted
    /// ones when it is one of several, else only itself.
    pub(super) fn highlighted_with(&self, id: u64) -> Vec<u64> {
        let several = self.selected_channels();
        if several.contains(&id) {
            several
        } else {
            vec![id]
        }
    }

    /// `ids` without the channels that move along with a group among them.
    fn top_channels(&self, ids: &[u64]) -> Vec<u64> {
        let tracks = self.project.tracks.iter();
        tracks
            .filter(|track| {
                ids.contains(&track.id)
                    && !self
                        .project
                        .group_ancestors(track)
                        .any(|group| ids.contains(&group.id))
            })
            .map(|track| track.id)
            .collect()
    }

    /// Remove channels in one undo step.
    pub(super) fn take_out_tracks(&mut self, ids: &[u64]) {
        let mut going = self
            .project
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| ids.contains(&track.id));
        let first = going
            .next()
            .map(|(place, track)| (place, track.name.clone()));
        let others = going.count();
        let before = self.project.tracks.len();
        for &id in ids {
            self.remove_track(id);
        }
        let Some((place, name)) = first.filter(|_| self.project.tracks.len() != before) else {
            return;
        };
        self.selected_tracks.retain(|id| !ids.contains(id));
        // Something else may have been selected while the plug-ins answered.
        if self.selected_track.is_none_or(|id| ids.contains(&id)) {
            // The channel that moved into the gap is next, or the nearest one
            // on screen: a second Delete then removes a neighbour the eye is
            // already on, and never one inside a folded group.
            let tracks = self.project.tracks.iter().enumerate();
            self.selected_track = tracks
                .filter(|(_, track)| !self.folded_away(track))
                .min_by_key(|(index, _)| (index.abs_diff(place), *index < place))
                .map(|(_, track)| track.id);
        }
        self.status = if others == 0 {
            format!("removed ‘{name}’. ctrl+z brings it back.")
        } else {
            format!("removed {} channels. ctrl+z brings them back.", others + 1)
        };
        if self.selected_clip_pair().is_none() {
            self.selected_clip = self
                .project
                .tracks
                .iter()
                .flat_map(|t| &t.clips)
                .next()
                .map(|clip| clip.id);
            self.piano_selected = None;
        }
        self.dirty = true;
        self.restart_for_edit();
    }

    fn remove_track(&mut self, id: u64) {
        let Some(index) = self.project.tracks.iter().position(|t| t.id == id) else {
            return;
        };
        let removed = self.project.tracks.remove(index);
        self.folded_arrangement_groups.remove(&id);
        for child in &mut self.project.tracks {
            if child.group_id == Some(id) {
                child.group_id = removed.group_id;
            }
            let mut remove_output =
                |instrument: &mut BuiltinInstrument| -> Result<(), std::convert::Infallible> {
                    if let Some(rack) = &mut instrument.drum_rack {
                        rack.pad_outputs.retain(|_, destination| *destination != id);
                    }
                    Ok(())
                };
            if let Some(instrument) = &mut child.instrument {
                remove_output(instrument).unwrap();
            }
            for rack in &mut child.racks {
                rack.try_visit_native_instruments_mut(&mut remove_output)
                    .unwrap();
            }
            child.sends.retain(|send| send.return_id != id);
            child
                .automation
                .retain(|lane| lane.target != AutomationTarget::Send { return_id: id });
        }
        self.session_active.remove(&id);
    }

    pub(super) fn draw_delete_window(&mut self, ctx: &egui::Context) {
        // Drawn here so every track prompt shares one call per frame.
        self.draw_audio_input_prompt(ctx);
        self.draw_lossy_delete_window(ctx);
        let tracks = &self.project.tracks;
        self.track_delete
            .retain(|id| tracks.iter().any(|track| track.id == *id));
        let asked: Vec<_> = tracks
            .iter()
            .filter(|track| self.track_delete.contains(&track.id))
            .collect();
        let Some(first) = asked.first() else { return };
        let question = if asked.len() == 1 {
            format!("remove ‘{}’?", first.name)
        } else {
            let names: Vec<_> = asked.iter().map(|track| track.name.as_str()).collect();
            format!("remove {} channels? {}", asked.len(), names.join(", "))
        };
        let warning = match first.kind {
            TrackKind::Group if asked.len() == 1 => {
                "its channels will feed this group’s current output directly."
            }
            TrackKind::Return if asked.len() == 1 => {
                "every send to this return is removed too. undo brings both back."
            }
            _ => "clips, devices and automation go too. undo brings everything back.",
        };
        let mut answer = None;
        eg_window("remove channel")
            .id(egui::Id::new("slate_delete_track"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(420.0);
                ui.label(question);
                ui.weak(warning);
                answer = delete_answer(ui, "remove");
                delete_question_tick(ui, &mut self.settings.delete_warnings);
            });
        if let Some(confirmed) = answer {
            let ids = std::mem::take(&mut self.track_delete);
            // A take that started meanwhile keeps the channels, and the box.
            let going = confirmed && self.remove_tracks(&ids);
            self.delete_question_answered(going);
        }
    }

    pub(super) fn assign_group(&mut self, track_id: u64, group_id: Option<u64>) {
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            return;
        };
        if !matches!(
            track.kind,
            TrackKind::Audio | TrackKind::Midi | TrackKind::Group
        ) || track.group_id == group_id
        {
            return;
        }
        if let Some(id) = group_id {
            let Some(parent) = self
                .project
                .tracks
                .iter()
                .find(|t| t.id == id && t.kind == TrackKind::Group)
            else {
                return;
            };
            if id == track_id
                || self
                    .project
                    .group_ancestors(parent)
                    .any(|group| group.id == track_id)
            {
                self.error = Some("that group assignment would create a routing cycle.".into());
                return;
            }
        }

        let previous_group = track.group_id;
        self.project.track_mut(track_id).unwrap().group_id = group_id;
        if let Err(error) = self.project.validate_input_taps() {
            self.project.track_mut(track_id).unwrap().group_id = previous_group;
            self.error = Some(error.into());
            return;
        }

        let moving: HashSet<_> = self
            .project
            .tracks
            .iter()
            .filter(|track| {
                track.id == track_id
                    || self
                        .project
                        .group_ancestors(track)
                        .any(|group| group.id == track_id)
            })
            .map(|track| track.id)
            .collect();
        let mut subtree = Vec::new();
        for track in std::mem::take(&mut self.project.tracks) {
            if moving.contains(&track.id) {
                subtree.push(track);
            } else {
                self.project.tracks.push(track);
            }
        }
        let target = if let Some(group) = group_id {
            self.project
                .tracks
                .iter()
                .rposition(|track| {
                    track.id == group
                        || self
                            .project
                            .group_ancestors(track)
                            .any(|parent| parent.id == group)
                })
                .map_or(self.project.tracks.len(), |index| index + 1)
        } else {
            self.project
                .tracks
                .iter()
                .position(|track| track.kind == TrackKind::Return)
                .unwrap_or(self.project.tracks.len())
        };
        // Keep the moved bus above its members, even if an earlier row drag
        // placed it below one of them.
        subtree.sort_by_key(|track| track.id != track_id);
        self.project.tracks.splice(target..target, subtree);
        self.dirty = true;
        self.restart_for_edit();
    }

    pub(super) fn draw_rename_window(&mut self, ctx: &egui::Context) {
        let Some((id, text)) = self.track_rename.as_mut() else {
            return;
        };
        let id = *id;
        let mut confirm = false;
        let mut cancel = false;
        eg_window("rename channel")
            .id(egui::Id::new("slate_track_rename"))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label("channel name");
                let field = ui.add(
                    egui::TextEdit::singleline(text)
                        .text_color(EG_BONE)
                        .desired_width(270.0),
                );
                if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    confirm = true;
                }
                ui.horizontal(|ui| {
                    if ui.button("save name").clicked() {
                        confirm = true;
                    }
                    if ui.button("cancel").clicked() {
                        cancel = true;
                    }
                });
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    cancel = true;
                }
            });
        if cancel {
            self.track_rename = None;
        } else if confirm {
            let name = self
                .track_rename
                .as_ref()
                .map(|(_, name)| name.trim())
                .unwrap_or("")
                .to_string();
            if !name.is_empty() {
                if let Some(t) = self.project.track_mut(id) {
                    t.name = name;
                }
                self.dirty = true;
                self.track_rename = None;
            }
        }
    }

    pub(super) fn mixer_editor(&mut self, ui: &mut egui::Ui) {
        let sections_open = self.mixer_sections_open;
        let mut open_master_inserts = false;
        ui.horizontal(|ui| {
            eg_heading(ui, "MIXER", eg_display(14.0), EG_PHOSPHOR);
            ui.label(egui::RichText::new("MIX → MASTER → CHANNEL").font(eg_mono(9.0)).color(EG_ASH))
                .help("MIXER PATH", "select the MASTER strip to show its effect chain in CHANNEL. drag mastering chains onto the master strip or use the MASTER INSERTS key.");
            if ui.small_button(eg_legend("MASTER INSERTS")).help("MASTER INSERTS",
                "select the MASTER strip and show its insert chain in CHANNEL; drop mastering chains or effects on the master strip.").clicked() {
                open_master_inserts = true;
            }
            if ui.small_button(eg_legend("+ RETURN")).help("ADD RETURN",
                "add a return track with a reverb. each channel's send knob feeds it.").clicked() {
                self.add_return_track();
            }
            if ui.small_button(eg_legend(if sections_open { "SECTIONS -" } else { "SECTIONS +" }))
                .help("STRIP SECTIONS",
                    "show or hide each strip's input, output and sends. the inserts summary, rec arm, fader, meters and mute/solo stay visible.")
                .clicked()
            {
                self.mixer_sections_open = !sections_open;
            }
        });
        if open_master_inserts {
            self.select_master();
            self.status = "master inserts · channel".into();
        }
        ui.add_space(4.0);

        let mut changed = false;
        let mut gesture_changes: Vec<(u64, AutomationTarget, f32)> = Vec::new();
        let mut solo_click = None;
        let mut arm_click = None;
        let mut monitor_click = None;
        let mut select = None;
        let mut menu_open = None;
        let master_meters = self.meters.master();
        let loudness = self.meters.loudness();
        let master_clip = self.meters.master_clipped();
        let mut master_clip_reset = false;
        let mut clip_reset = None;
        let mut action = None;
        let groups = group_menu_entries(&self.project);
        let shown = if self.edit_focus == EditFocus::Channel {
            self.selected_channels()
        } else {
            self.selected_track.into_iter().collect()
        };
        let can_paste = self.channel_clipboard.is_some();
        let highlighted = self.several_channels();
        let mut open_channel = None;
        let input_meter = self.visible_input_meter();
        let recording = self.recorder.as_ref().map(|take| {
            (
                take.track_id,
                recording_elapsed(take.progress_frames, self.sample_rate),
            )
        });
        let peak = self.driver.as_ref().map_or(0.0, |d| {
            f32::from_bits(d.telemetry().current_peak_bits.load(Ordering::Relaxed))
        });
        // The fader takes whatever height the strip leaves over, so the whole
        // strip fits the panel. The strip's other rows are measured on the
        // previous frame (per sections state); 260 is a safe first guess.
        let overhead_id = egui::Id::new(("mixer-strip-overhead", sections_open));
        let overhead = ui
            .ctx()
            .data(|data| data.get_temp::<f32>(overhead_id))
            .unwrap_or(260.0);
        let fader_height = (ui.available_height() - overhead - 14.0).clamp(MIXER_FADER_MIN, 218.0);
        // A console has tall, separate channel strips. In a narrow window,
        // the strips scroll horizontally *without* squeezing their contents.
        let mut strip_drop: Option<(u64, LibraryItem)> = None;
        let input_devices = self.input_devices_snapshot();
        let tap_sources = input_tap_sources(&self.project);
        let input_editable = !self.audio_take_present();
        let mut input_pick: Option<(u64, InputChoice)> = None;
        let mut output_pick = None;
        let output_pairs = self.hardware_output_device().map_or(0, |(_, pairs)| pairs);
        let output_editable =
            input_editable && !self.midi_take_present() && self.settings.calibration_job.is_none();
        // One send knob per return on every channel that can send.
        let returns: Vec<(u64, String)> = self
            .project
            .returns()
            .enumerate()
            .map(|(index, ret)| (ret.id, return_letter(&ret.name, index)))
            .collect();
        let mut send_edit: Option<(u64, u64, f32)> = None;
        let mut pre_toggle: Option<(u64, u64)> = None;
        let master_selected = self.master_selected();
        let mut master_volume = self.project.master.volume;
        let mut master_changed = false;
        let mut master_click = false;
        let mut open_master_chain = false;
        let mut master_drop: Option<LibraryItem> = None;
        let master_fx = self
            .project
            .master
            .effects
            .iter()
            .map(|effect| effect.kind.label().to_uppercase())
            .collect::<Vec<_>>();
        let meter_state = &self.meters;
        egui::ScrollArea::both()
            .id_salt("mixer_channel_strips")
            .scroll_source(egui::scroll_area::ScrollSource::SCROLL_BAR |
                egui::scroll_area::ScrollSource::MOUSE_WHEEL)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;
                    // Strips share one size. Off-screen strips keep their
                    // place without being laid out, so 128 tracks cost what
                    // the visible handful costs.
                    let mut strip_size: Option<Vec2> = None;
                    for (index, track) in self.project.tracks.iter_mut().enumerate() {
                        if let Some(size) = strip_size
                            && !ui.is_rect_visible(Rect::from_min_size(ui.cursor().min, size))
                        {
                            ui.allocate_exact_size(size, Sense::hover());
                            continue;
                        }
                        let is_group = track.kind == TrackKind::Group;
                        let is_return = track.kind == TrackKind::Return;
                        let kind = track.kind;
                        let id = track.id;
                        let group_id = track.group_id;
                        let color = eg_track_color_of(track, index);
                        let meter = meter_state.track(id);
                        let rms = meter_state.rms(id);
                        let clipped = meter_state.clipped(id);
                        let look = egui::UiBuilder::new().sense(Sense::CLICK);
                        let strip = ui.scope_builder(look, |ui| {
                            // A click beside the controls selects the channel.
                            if ui.response().clicked() { select = Some(id); }
                            ui.style_mut().interaction.selectable_labels = false;
                            egui::Frame::new()
                            .fill(if shown.contains(&id) { EG_EMBER_LO } else { EG_CARBON })
                            .stroke(Stroke::new(1.0_f32, if shown.contains(&id) {
                                EG_EMBER
                            } else { EG_LINE }))
                            .corner_radius(3)
                            .inner_margin(egui::Margin::symmetric(9, 7))
                            .show(ui, |ui| {
                                ui.set_width(117.0);
                                ui.vertical_centered(|ui| {
                                    let (tab, _) = ui.allocate_exact_size(
                                        Vec2::new(114.0, 3.0), Sense::hover());
                                    ui.painter().rect_filled(tab, 1.0, color);
                                    // Number and kind share the row under the colour tab.
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        ui.label(egui::RichText::new(format!("{:02}", index + 1))
                                            .font(eg_mono(10.0))
                                            .color(if shown.contains(&id) { EG_EMBER } else { EG_ASH }));
                                        ui.label(egui::RichText::new(if is_group { "GROUP BUS" }
                                            else if is_return { "RETURN" }
                                            else if kind == TrackKind::Midi { "INSTRUMENT" }
                                            else { "AUDIO" }).font(eg_mono(8.5)).color(EG_ASH));
                                    });
                                    let label = if group_id.is_some() {
                                        format!("· {}", track.name)
                                    } else { track.name.clone() };
                                    let short = if label.chars().count() > 14 {
                                        format!("{}…", label.chars().take(13).collect::<String>())
                                    } else { label.clone() };
                                    let name = ui.add_sized([115.0, 28.0],
                                        egui::Button::new(egui::RichText::new(short)
                                            .font(eg_ui(11.5)).color(if shown.contains(&id) {
                                                EG_EMBER
                                            } else { EG_BONE }))
                                            .fill(EG_CARBON)).help("CHANNEL", format!(
                                                "{label}. double-click opens its channel. right-click for channel actions."));
                                    if name.clicked() { select = Some(id); }
                                    if double_clicked(&name) { open_channel = Some(id); }
                                    if name.secondary_clicked() { menu_open = Some(id); }
                                    let target = ChannelMenuTarget {
                                        track: id, name: &label, kind, group: group_id,
                                        several: several_with(&highlighted, id),
                                    };
                                    let (what, who) = target.head();
                                    eg_context_menu(&name, what, &who, |ui| track_context_menu(
                                        ui, target, &groups, can_paste, &mut action));
                                    let mut insert_names: Vec<String> = track.effects.iter()
                                        .map(|effect| effect.kind.label().to_uppercase())
                                        .collect();
                                    if !track.live_inserts.is_empty() {
                                        insert_names.push(format!("{} PLUG", track.live_inserts.len()));
                                    }
                                    let inserts = if insert_names.is_empty() {
                                        "NO INSERTS".to_owned()
                                    } else {
                                        insert_names.join(" · ")
                                    };
                                    ui.add(egui::Label::new(egui::RichText::new(inserts)
                                        .font(eg_mono(7.5))
                                        .color(if insert_names.is_empty() { EG_SMOKE } else { EG_ASH }))
                                        .truncate())
                                        .help("INSERTS", "devices on this channel, in signal order. double-click the name to edit them.");
                                    if sections_open && kind == TrackKind::Audio {
                                        let mut view = TrackInputView::of(track);
                                        if let Some(&channels) = self.session_input_channels.get(&track.id) {
                                            view.channels = channels;
                                        }
                                        ui.horizontal(|ui| {
                                            if let Some(choice) = input_dropdown(ui, ("mixer-input", id),
                                                &view, input_devices.as_ref(), &tap_sources, input_editable) {
                                                input_pick = Some((id, choice));
                                            }
                                            let on = self.input_monitors.live(track);
                                            if input_monitor_key(ui, "mixer-monitor", track, on, Vec2::new(36.0, 20.0)) {
                                                monitor_click = Some(id);
                                            }
                                        });
                                        let (meter_rect, _) = ui.allocate_exact_size(Vec2::new(109.0, 20.0), Sense::hover());
                                        let elapsed = recording.as_ref().filter(|(track, _)| *track == id)
                                            .map(|(_, elapsed)| elapsed.as_str());
                                        paint_input_meter(ui, meter_rect, id, input_meter.as_ref(), elapsed);
                                    }
                                    if sections_open
                                        && let Some(pair) = hardware_output_picker(ui, ("mixer-output", id),
                                        self.hardware_outputs.tracks.get(&id).copied(), output_pairs, "to master", output_editable)
                                    {
                                        output_pick = Some((Some(id), pair));
                                    }
                                    ui.add_space(3.0);
                                    ui.horizontal(|ui| {
                                        if eg_key(ui, ("mixer-mute", id), Vec2::new(32.0, 24.0), "M",
                                            track.muted, EgKeyStyle::Toggle)
                                            .help("MUTE", "silence this channel.").clicked() {
                                            if self.session_performance.is_some() && !self.live_pad_routes.is_empty() {
                                                self.status = "end arrangement recording before changing mute on a routed drum mix".into();
                                            } else {
                                                track.muted = !track.muted;
                                            }
                                            changed = true;
                                        }
                                        if eg_key(ui, ("mixer-solo", id), Vec2::new(32.0, 24.0), "S",
                                            track.solo, EgKeyStyle::Toggle)
                                            .help("SOLO", "solo this channel. ctrl-click adds or removes it from the solo set.").clicked() {
                                            solo_click = Some((track.id, ui.input(|input| input.modifiers.ctrl)));
                                            changed = true;
                                        }
                                        if eg_key(ui, ("mixer-arm", id), Vec2::new(32.0, 24.0), "R",
                                            track.armed, EgKeyStyle::Toggle)
                                            .help("REC ARM", "arm this channel for recording.").clicked() {
                                            arm_click = Some(track.id);
                                        }
                                    });
                                    if sections_open && !returns.is_empty() {
                                        ui.add_space(5.0);
                                        if sends_to_returns(kind) {
                                            if let Some(edit) = mixer_send_knobs(ui, id, &track.sends, &returns) {
                                                match edit {
                                                    SendEdit::Level(ret, level) => send_edit = Some((id, ret, level)),
                                                    SendEdit::TogglePre(ret) => pre_toggle = Some((id, ret)),
                                                    SendEdit::ShowAutomation(return_id) => {
                                                        action = Some(TrackAction::AddAutomation(id, AutomationTarget::Send { return_id }));
                                                    }
                                                }
                                            }
                                        } else {
                                            // Same height as the send rows, so strips line up.
                                            let rows = returns.len().div_ceil(SEND_KNOBS_PER_ROW);
                                            ui.allocate_ui(Vec2::new(114.0, rows as f32 * SEND_ROW_H), |ui| {
                                                ui.set_min_height(rows as f32 * SEND_ROW_H);
                                                ui.label(egui::RichText::new(if is_return {
                                                    "SHARED FX · NO SENDS"
                                                } else { "NO SENDS" }).font(eg_mono(8.5)).color(EG_SMOKE));
                                            });
                                        }
                                    }
                                    ui.add_space(3.0);
                                    // Clip led and level readout share one row, so
                                    // the fader gets the height.
                                    ui.horizontal(|ui| {
                                        ui.add_space(14.0);
                                        if eg_key(ui, ("mixer-clip", id), Vec2::new(48.0, 14.0),
                                            "CLIP", clipped, EgKeyStyle::Toggle)
                                            .help("CLIP", "lit when this channel reached 0 dBFS. click to clear all clip leds.")
                                            .clicked()
                                        {
                                            clip_reset = Some(id);
                                        }
                                        ui.add_space(6.0);
                                        ui.label(egui::RichText::new(format!("{:>3.0}%", track.volume * 100.0))
                                            .font(eg_mono(11.0)).color(EG_BONE))
                                            .help("LEVEL", "channel fader level. 100% is unity gain.");
                                    });
                                    ui.horizontal(|ui| {
                                        ui.add_space(26.0);
                                        if eg_fader(ui, &mut track.volume, 1.5, 1.0,
                                            Vec2::new(34.0, fader_height), true, EG_EMBER)
                                            .help("LEVEL", format!("channel fader, now {:.0}%. 100% is unity gain. drag, wheel, or double-click for unity.", track.volume * 100.0)).changed() {
                                            changed = true;
                                            gesture_changes.push((id, AutomationTarget::Volume, track.volume));
                                        }
                                        ui.add_space(4.0);
                                        let (meter_rect, meter_response) = ui.allocate_exact_size(
                                            Vec2::new(20.0, fader_height), Sense::hover());
                                        let half = Vec2::new((meter_rect.width() - 3.0) / 2.0, meter_rect.height());
                                        eg_segment_meter(ui.painter(), Rect::from_min_size(meter_rect.min, half),
                                            meter, 24, true);
                                        eg_segment_meter(ui.painter(), Rect::from_min_size(
                                            meter_rect.min + Vec2::new(half.x + 3.0, 0.0), half),
                                            rms, 24, true);
                                        meter_response.help("CHANNEL METER",
                                            "left bar: block peak after the fader. right bar: rms. a peak at 0 dBFS latches clip.");
                                    });
                                    // Pan knob and routing sit side by side.
                                    ui.horizontal(|ui| {
                                        let pan_changed = eg_device_knob(ui, ("mixer-pan", id), "PAN",
                                            &mut track.pan, -1.0..=1.0, 0.0,
                                            |pan| if pan.abs() < 0.02 { "C".to_string() }
                                                else if pan < 0.0 { format!("L{:.0}", pan.abs() * 100.0) }
                                                else { format!("R{:.0}", pan * 100.0) },
                                            "left to right. double-click centres.");
                                        changed |= pan_changed;
                                        if pan_changed {
                                            gesture_changes.push((id, AutomationTarget::Pan, track.pan));
                                        }
                                        ui.vertical(|ui| {
                                            ui.add_space(22.0);
                                            ui.label(egui::RichText::new(if group_id.is_some() {
                                                "→ GROUP"
                                            } else if is_group { "BUS →\nMASTER" }
                                            else if is_return { "RETURN →\nMASTER" }
                                            else { "→ MASTER" }).font(eg_mono(8.5)).color(EG_SMOKE))
                                                .help("ROUTING", "where this channel's audio goes.");
                                        });
                                    });
                                });
                            }).response.rect
                        }).inner;
                        if strip_size.is_none() {
                            ui.ctx().data_mut(|data| data.insert_temp(overhead_id, strip.size().y - fader_height));
                        }
                        strip_size.get_or_insert(strip.size());
                        note_file_drop_zone(ui, strip, Some(id), None);
                        if let Some(item) = library_drop_on(ui, strip, Some(kind)) {
                            strip_drop = Some((id, item));
                        }
                    }
                    let master_strip = egui::Frame::new()
                        .fill(if master_selected { EG_EMBER_LO } else { EG_CARBON })
                        .stroke(Stroke::new(1.0_f32, if master_selected { EG_EMBER } else { EG_LINE2 }))
                        .corner_radius(3)
                        .inner_margin(egui::Margin::symmetric(10, 10))
                        .show(ui, |ui| {
                            ui.set_width(117.0);
                            ui.vertical_centered(|ui| {
                                let (tab, _) = ui.allocate_exact_size(
                                    Vec2::new(114.0, 3.0), Sense::hover());
                                ui.painter().rect_filled(tab, 0.0, EG_EMBER);
                                ui.add_space(6.0);
                                let name = ui.add_sized([115.0, 28.0],
                                    egui::Button::new(egui::RichText::new("MASTER")
                                        .font(eg_mono(12.0))
                                        .color(if master_selected { EG_EMBER } else { EG_BONE }))
                                        .fill(EG_CARBON))
                                    .help("MASTER", "click to show the master's effects in the CHANNEL tab. drop an effect here to put it on the master.");
                                if name.clicked() { master_click = true; }
                                ui.label(egui::RichText::new("STEREO OUT")
                                    .font(eg_mono(8.5)).color(EG_ASH));
                                if eg_key(ui, "master-strip-chain", Vec2::new(104.0, 20.0),
                                    if master_fx.is_empty() { "+ MASTER CHAIN" } else { "MASTER CHAIN" },
                                    master_selected, EgKeyStyle::Toggle)
                                    .help("MASTER INSERTS", "the master effect chain before the master fader. click to show it in CHANNEL; drop a mastering chain or effect here. empty: add Clean Finish, Punch or Acoustic from library → mastering.")
                                    .clicked()
                                {
                                    open_master_chain = true;
                                }
                                if (output_pairs > 1 || self.hardware_outputs.master.is_some())
                                    && let Some(pair) = hardware_output_picker(ui, "master-output",
                                        self.hardware_outputs.master, output_pairs, "out 1+2", output_editable)
                                {
                                    output_pick = Some((None, pair));
                                }
                                ui.add_space(14.0);
                                ui.label(egui::RichText::new("LEVEL · PEAK")
                                    .font(eg_mono(8.5)).color(EG_ASH));
                                let meter_height = fader_height + 14.0;
                                ui.horizontal(|ui| {
                                    ui.add_space(22.0);
                                    if eg_fader(ui, &mut master_volume, 1.5, 1.0,
                                        Vec2::new(34.0, meter_height), true, EG_EMBER)
                                        .help("MASTER LEVEL", format!(
                                            "master fader, now {:.0}%. 100% is unity gain. master effects come before it.",
                                            master_volume * 100.0))
                                        .changed() {
                                        master_changed = true;
                                    }
                                    ui.add_space(4.0);
                                    let (r, resp) = ui.allocate_exact_size(
                                        Vec2::new(18.0, meter_height), Sense::hover());
                                    // Two bars, left and right channel.
                                    let half = Vec2::new((r.width() - 2.0) / 2.0, r.height());
                                    eg_segment_meter(ui.painter(), Rect::from_min_size(r.min, half),
                                        master_meters.0, 32, true);
                                    eg_segment_meter(ui.painter(), Rect::from_min_size(
                                        r.min + Vec2::new(half.x + 2.0, 0.0), half), master_meters.1, 32, true);
                                    resp.help("MASTER PEAK", "peak level of the master output, left and right.");
                                });
                                ui.label(egui::RichText::new(if peak > 0.0 {
                                    format!("{:.1} dB", 20.0 * peak.log10())
                                } else { "-INF".to_string() })
                                    .font(eg_mono(11.0)).color(EG_BONE));
                                ui.add_space(5.0);
                                ui.label(egui::RichText::new(format!(
                                    "LUFS M {}  S {}  I {}",
                                    Self::lufs_text(loudness.momentary),
                                    Self::lufs_text(loudness.short_term),
                                    Self::lufs_text(loudness.integrated)))
                                    .font(eg_mono(8.0)).color(EG_BONE))
                                    .help("LOUDNESS",
                                        "live ebu r128 loudness: momentary (400 ms), short-term (3 s) and integrated since play from stop.");
                                ui.label(egui::RichText::new(format!(
                                    "MIX TRUE PEAK {} dBTP", Self::true_peak_text(loudness.true_peak)))
                                    .font(eg_mono(8.0)).color(EG_ASH))
                                    .help("MIX TRUE PEAK", "4x estimate before audition and count-in. the clip light also checks the monitored output.");
                                if eg_key(ui, "master-clip", Vec2::new(58.0, 12.0),
                                    "CLIP", master_clip, EgKeyStyle::Toggle)
                                    .help("CLIP", "lit when the mix or monitored output reaches 0 dBFS or an estimated 0 dBTP. click to clear all clip leds.")
                                    .clicked()
                                {
                                    master_clip_reset = true;
                                }
                                ui.add_space(8.0);
                                let fx = if master_fx.is_empty() {
                                    "NO MASTER FX".to_string()
                                } else { master_fx.join(" · ") };
                                ui.add(egui::Label::new(egui::RichText::new(fx)
                                    .font(eg_mono(8.5)).color(if master_fx.is_empty() { EG_SMOKE } else { EG_EMBER }))
                                    .truncate())
                                    .help("MASTER FX", "effects on the whole mix, in order. click master to edit them.");
                            });
                        }).response.rect;
                    // Audio cannot go on the master, so the selected track takes it.
                    note_file_drop_zone(ui, master_strip, self.selected_track, None);
                    master_drop = library_drop_on(ui, master_strip, Some(TrackKind::Master));
                });
            });
        if master_click || open_master_chain {
            self.select_master();
        }
        if master_changed {
            self.project.master.volume = master_volume;
            self.dirty = true;
            self.push_mixer_routes();
            self.automation_knob_change(
                MASTER_CHANNEL_KEY,
                AutomationTarget::MasterVolume,
                master_volume,
            );
        }
        if let Some(item) = master_drop {
            self.apply_master_drop(item);
        }
        if let Some((track, ret, level)) = send_edit {
            self.set_send_level(track, ret, level);
        }
        if let Some((track, ret)) = pre_toggle {
            self.toggle_send_pre_fader(track, ret);
        }
        if let Some(id) = menu_open {
            self.focus_menu_channel(id);
        }
        if let Some(id) = select {
            self.selected_track = Some(id);
            self.selected_tracks = vec![id];
            self.master_focus = None;
            self.edit_focus = EditFocus::Channel;
        }
        if let Some(id) = open_channel {
            self.open_channel(id);
        }
        if let Some((id, additive)) = solo_click {
            if self.session_performance.is_some() && !self.live_pad_routes.is_empty() {
                self.status =
                    "end arrangement recording before changing solo on a routed drum mix".into();
            } else {
                self.project.toggle_track_solo(id, additive);
            }
        }
        if clip_reset.is_some() || master_clip_reset {
            self.reset_clip_meters();
        }
        if let Some(id) = monitor_click {
            self.toggle_input_monitor(id);
        }
        if let Some(id) = arm_click {
            if self.audio_take_present() || self.midi_take_present() {
                self.status = "stop to change input".into();
            } else {
                self.toggle_arm(id);
                let armed = self
                    .project
                    .tracks
                    .iter()
                    .find(|t| t.id == id)
                    .filter(|t| t.armed)
                    .map(|t| t.name.clone());
                self.status = armed.map_or_else(
                    || "record arm off".into(),
                    |name| format!("{name} armed • press rec to record"),
                );
            }
        }
        for (track, target, value) in gesture_changes.drain(..) {
            self.automation_knob_change(track, target, value);
        }
        if changed {
            self.volume_changed(self.selected_track.unwrap_or(0));
        }
        if let Some(action) = action {
            self.apply_track_action(action);
        }
        if let Some((id, item)) = strip_drop {
            self.apply_library_drop(Some(id), item);
        }
        if let Some((id, choice)) = input_pick {
            self.apply_track_input(id, choice);
        }
        if let Some((track, pair)) = output_pick {
            self.set_hardware_output(track, pair);
        }
    }
}

#[cfg(test)]
mod group_mixer_tests {
    use super::*;

    #[test]
    fn group_return_bus_controls_real_audio_from_child_midi_node() {
        let child_id = Studio::track_midi_node(2).unwrap();
        let group_id = Studio::group_node(1).unwrap();
        let mut builder = GraphBuilder::new(48_000);
        builder.add_node(NodeSpec::midi(child_id));
        builder.add_node(NodeSpec::returns(group_id));
        builder.add_node(NodeSpec::master(MASTER_ID));
        builder.route(child_id, group_id, 1.0);
        builder.route(group_id, MASTER_ID, 1.0);
        let mut graph = builder.build().unwrap();
        graph.note_on(child_id, 69, 100);
        let mut peak = 0.0_f32;
        for frame in 0..256_u64 {
            let rendered = graph.render_frame(frame);
            peak = peak.max(rendered.left.abs());
        }
        assert!(peak > 0.001, "Child synth did not reach group bus/master");
        graph.set_gain(group_id, 0.0);
        for frame in 256..512 {
            let rendered = graph.render_frame(frame);
            assert_eq!(
                rendered,
                StereoFrame::ZERO,
                "Muted group leaked child audio at frame {frame}"
            );
        }
    }

    #[test]
    fn nested_group_graph_matches_the_flat_equivalent_sample_for_sample() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.metronome_enabled = false;
        let mut outer = Track::new(1, "Beat", TrackKind::Group);
        outer.volume = 0.25;
        let mut inner = Track::new(2, "Drums", TrackKind::Group);
        inner.group_id = Some(1);
        inner.volume = 0.5;
        let mut kick = Track::new(3, "Kick", TrackKind::Midi);
        kick.group_id = Some(2);
        kick.solo = true;
        let mut snare = Track::new(4, "Snare", TrackKind::Midi);
        snare.group_id = Some(2);
        studio.project.tracks = vec![outer, inner, kick, snare];
        let mut nested = studio.compiled_graph_with_live(false).unwrap();

        studio.project.tracks.remove(1);
        studio.project.tracks[0].volume = 0.125;
        studio.project.tracks[1].group_id = Some(1);
        studio.project.tracks[2].group_id = Some(1);
        let mut flat = studio.compiled_graph_with_live(false).unwrap();
        for graph in [&mut nested, &mut flat] {
            graph.note_on(Studio::track_midi_node(3).unwrap(), 69, 100);
            graph.note_on(Studio::track_midi_node(4).unwrap(), 73, 100);
        }
        let mut nested_output = [StereoFrame::ZERO; 256];
        let mut flat_output = [StereoFrame::ZERO; 256];
        nested.render_block(0, &mut nested_output);
        flat.render_block(0, &mut flat_output);
        assert!(nested_output.iter().any(|frame| frame.left.abs() > 0.001));
        assert_eq!(nested_output, flat_output);
    }

    #[test]
    fn group_assignment_rejects_cycles_without_moving_rows() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks = vec![
            Track::new(1, "Beat", TrackKind::Group),
            Track::new(2, "Drums", TrackKind::Group),
            Track::new(3, "Kick", TrackKind::Midi),
        ];
        studio.assign_group(3, Some(2));
        studio.assign_group(2, Some(1));
        let before = studio.project.clone();
        studio.assign_group(1, Some(2));
        assert_eq!(studio.project, before);
        assert!(studio.error.as_deref().unwrap().contains("routing cycle"));
        assert!(studio.project.validate_groups().is_ok());
    }

    #[test]
    fn track_colour_override_reaches_the_strip_palette() {
        let mut studio = Studio::with_sample_rate(44_100);
        let id = studio.project.tracks[0].id;
        let default = eg_track_color_of(&studio.project.tracks[0], 0);
        studio.apply_track_action(TrackAction::SetColor(
            id,
            Some(daw_core::TimelineColor::Sky),
        ));
        assert_eq!(
            studio.project.tracks[0].color,
            Some(daw_core::TimelineColor::Sky)
        );
        assert_ne!(
            eg_track_color_of(&studio.project.tracks[0], 0),
            default,
            "the saved colour must win over the position palette"
        );
        studio.apply_track_action(TrackAction::SetColor(id, None));
        assert_eq!(studio.project.tracks[0].color, None);
        assert_eq!(eg_track_color_of(&studio.project.tracks[0], 0), default);
    }

    #[test]
    fn mixer_header_keeps_returns_without_duplicate_track_add_keys() {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = Studio::with_sample_rate(44_100);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.mixer_editor(ui));
            },
        );
        let labels = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(labels.iter().any(|label| label == "MIXER"));
        assert!(
            labels.iter().any(|label| label == "+ RETURN"),
            "return controls stay"
        );
        assert!(
            labels.iter().any(|label| label == "NO INSERTS"),
            "inserts summary shows"
        );
        assert!(
            labels.iter().any(|label| label.starts_with("SECTIONS")),
            "sections toggle shows"
        );
        for duplicate in ["+ MIDI", "+ AUDIO", "+ GROUP"] {
            assert!(
                !labels.iter().any(|label| label == duplicate),
                "Mixer must not duplicate {duplicate}"
            );
        }
    }
}
