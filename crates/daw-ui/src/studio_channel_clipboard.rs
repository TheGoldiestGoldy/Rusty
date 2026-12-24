// SPDX-License-Identifier: GPL-3.0-or-later
// Channel (track) Copy / Duplicate / Paste, and the edit focus that decides
// whether Ctrl+C / Ctrl+V / Ctrl+D act on clips or on the selected channel.
//
// A copy is a clone of the whole `Track` (clips, Session slots, instrument and
// drum rack/sampler state, effects with their parameters, plug-in insert and
// its saved state, mixer settings, automation) with fresh IDs for the track
// and every clip, so nothing is shared with the source. Paste always adds a
// new channel; it never overwrites one. Everything lands in `Project`, so the
// history makes each action one undo step.

/// What the edit shortcuts act on. UI state, not project state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditFocus {
    /// A clip or a lane was clicked last: the shortcuts edit clips.
    Clips,
    /// A channel header (or its menu) was used last: they edit the channel.
    Channel,
    /// An automation lane was used last: they edit its selected points.
    Automation,
}

/// A copied channel. Group buses copy as an empty bus (no member tracks).
#[derive(Debug, Clone)]
struct ChannelClipboard {
    track: Track,
}

/// The Copy / Duplicate / Paste entries at the top of a channel's menu.
fn channel_clipboard_menu(
    ui: &mut egui::Ui,
    track_id: u64,
    kind: TrackKind,
    can_paste: bool,
    action: &mut Option<TrackAction>,
) {
    let copy_help = if kind == TrackKind::Group {
        "copy this channel with its clips, instrument, effects, plug-in settings, mixer settings, sends and automation. groups copy as an empty bus."
    } else {
        "copy this channel with its clips, instrument, effects, plug-in settings, mixer settings, sends and automation."
    };
    if ui
        .add(egui::Button::new("copy channel").shortcut_text("ctrl+c"))
        .help("COPY CHANNEL", copy_help)
        .clicked()
    {
        *action = Some(TrackAction::CopyChannel(track_id));
        ui.close();
    }
    if ui
        .add(egui::Button::new("duplicate channel").shortcut_text("ctrl+d"))
        .help("DUPLICATE CHANNEL", "add an independent copy of this channel right below it.")
        .clicked()
    {
        *action = Some(TrackAction::DuplicateChannel(track_id));
        ui.close();
    }
    let paste = ui.add_enabled(
        can_paste,
        egui::Button::new("paste channel").shortcut_text("ctrl+v"),
    );
    let paste = if can_paste {
        paste.help(
            "PASTE CHANNEL",
            "add the copied channel as a new channel below this one. nothing is overwritten.",
        )
    } else {
        paste
            .help("PASTE CHANNEL", "copy a channel first.")
            .on_disabled_hover_text("copy a channel first.")
    };
    if paste.clicked() {
        *action = Some(TrackAction::PasteChannel(track_id));
        ui.close();
    }
}

impl Studio {
    /// Edit → Delete and the Delete key must never disagree about the target.
    fn delete_edit_selection(&mut self) {
        if self.settings.open || self.show_devices || self.piano_tool_dialog.is_some() {
            return;
        }
        match self.edit_focus {
            EditFocus::Channel => {}
            EditFocus::Automation => self.delete_selected_automation_points(),
            EditFocus::Clips if self.midi_detail_owns_edits() => {
                if let Some(clip) = self.piano_editable_clip() {
                    let roll = self.piano_roll(clip);
                    self.sync_piano_selection(&roll);
                    self.apply_piano_edit(&roll, PianoEdit::Delete(self.piano_selection.clone()));
                }
            }
            EditFocus::Clips => self.delete_selected_clip(),
        }
    }

    /// Ctrl+C / Ctrl+V / Ctrl+X / Ctrl+D. With the channel in focus they act
    /// on the selected channel (Ctrl+X does nothing there); otherwise on clips.
    fn edit_shortcut(&mut self, copy: bool, paste: bool, cut: bool, duplicate: bool) {
        // Automation focus owns Copy/Cut/Paste until a clip, channel or text
        // editor takes focus, even after the last selected point was deleted.
        if self.edit_focus == EditFocus::Automation {
            if copy || cut {
                self.copy_selected_automation_points();
            }
            if cut {
                self.delete_selected_automation_points();
            }
            if paste {
                self.paste_automation_points();
            }
            return;
        }
        if self.edit_focus == EditFocus::Channel {
            let Some(id) = self.selected_track
                .filter(|id| self.project.tracks.iter().any(|track| track.id == *id))
            else { return };
            if copy {
                self.copy_channel(id);
            }
            if paste {
                self.paste_channel(Some(id));
            }
            if duplicate {
                self.duplicate_channel(id);
            }
            return;
        }
        if copy {
            self.copy_selected_clip();
        }
        if paste {
            self.paste_clip();
        }
        if cut && self.selected_arrangement_editable() && self.copy_selected_clip() {
            self.delete_selected_clip();
        }
        if duplicate {
            self.duplicate_selected_clip();
        }
    }

    /// Double-click on a channel header: select it, focus the channel and
    /// show its instrument, effects and plug-in in the CHANNEL tab.
    fn open_channel(&mut self, id: u64) {
        let Some(name) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .map(|track| track.name.clone())
        else {
            return;
        };
        self.click_track_header(id, false);
        self.detail = Detail::Channel;
        // The CHANNEL tab picks the editor from the track. Keep the Devices
        // window on the same device in case it is open.
        let has_soundfont = self
            .project
            .tracks
            .iter()
            .any(|track| track.id == id && track.instrument.is_some());
        if let Some(kind) = self.native_kind(id) {
            self.device_tab = if kind == NativeKind::Lnf1 {
                DeviceTab::Lnf1
            } else {
                DeviceTab::Native
            };
        } else if self.native_device_of(id).is_some() {
            self.device_tab = DeviceTab::Native;
        } else if has_soundfont {
            self.device_tab = DeviceTab::Instrument;
        }
        self.status = format!("{name}: channel");
    }

    /// The track as it is now, with the running plug-ins' latest state.
    /// The source keeps its saved state, so copying is not a project edit.
    fn channel_snapshot(&mut self, id: u64) -> Option<Track> {
        let saved = self.project.tracks.iter().find(|track| track.id == id)?.live_inserts.clone();
        self.capture_live_plugin_states(Some(id));
        let track = self.project.tracks.iter().find(|track| track.id == id)?.clone();
        if let Some(source) = self.project.track_mut(id) {
            source.live_inserts = saved;
        }
        Some(track)
    }

    fn copy_channel(&mut self, id: u64) {
        self.edit_focus = EditFocus::Channel;
        let Some(track) = self.channel_snapshot(id) else { return };
        self.status = format!("copied channel {}. ctrl+v pastes it as a new channel.", track.name);
        self.channel_clipboard = Some(ChannelClipboard { track });
    }

    fn duplicate_channel(&mut self, id: u64) {
        self.edit_focus = EditFocus::Channel;
        let Some(source) = self.channel_snapshot(id) else { return };
        if !self.can_add_channel(&source) {
            return;
        }
        let copy = self.duplicate_of(&source);
        let copy_id = copy.id;
        let name = copy.name.clone();
        let index = self.channel_insert_index(Some(id), &copy);
        self.insert_channel(index, copy);
        self.selected_track = Some(copy_id);
        self.selected_tracks = vec![copy_id];
        self.selected_clip = None;
        self.arrangement_selection.clear();
        self.piano_selected = None;
        self.status = format!("duplicated channel as {name}");
    }

    /// Add the copied channel as a new channel after `after` (else at the
    /// end). The selection stays where it was.
    fn paste_channel(&mut self, after: Option<u64>) {
        self.edit_focus = EditFocus::Channel;
        let Some(source) = self.channel_clipboard.as_ref().map(|clip| clip.track.clone()) else {
            self.status = "copy a channel first.".into();
            return;
        };
        if !self.can_add_channel(&source) {
            return;
        }
        let copy = self.duplicate_of(&source);
        let name = copy.name.clone();
        let index = self.channel_insert_index(after, &copy);
        self.insert_channel(index, copy);
        self.status = format!("pasted channel {name}");
    }

    fn can_add_channel(&mut self, source: &Track) -> bool {
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "finish the take before adding channels".into();
            return false;
        }
        if self.project.tracks.len() >= MAX_TRACKS {
            self.status = "track limit reached".into();
            return false;
        }
        if source.kind == TrackKind::Return && self.project.next_return_name().is_none() {
            self.status = format!("a project has at most {} returns", daw_core::MAX_RETURNS);
            return false;
        }
        if self.clip_count().saturating_add(source.clips.len()) > MAX_CLIPS {
            self.error = Some(format!("maximum {MAX_CLIPS} clips"));
            return false;
        }
        let session_clips: usize = self.project.tracks.iter().map(|t| t.session_slots.len()).sum();
        if session_clips.saturating_add(source.session_slots.len()) > MAX_SESSION_SLOTS {
            self.error = Some(format!("maximum {MAX_SESSION_SLOTS} session clips"));
            return false;
        }
        let ids = 1usize
            .saturating_add(source.clips.len())
            .saturating_add(source.session_slots.len())
            .saturating_add(source.take_lanes.len().saturating_mul(2));
        if self.next_id.checked_add(ids as u64).is_none() {
            self.error = Some("no track ids available".into());
            return false;
        }
        true
    }

    fn take_next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// An independent copy of `source` for this project: new track ID, new
    /// clip IDs, "<name> copy", not armed. Group membership is kept when the
    /// group still exists. Sidechain keys it uses are kept; tracks keyed from
    /// the source keep pointing at the source.
    fn duplicate_of(&mut self, source: &Track) -> Track {
        let mut copy = source.clone();
        self.project.rekey_copied_devices(&mut copy);
        // Take lanes own two IDs each (the lane and its take clip), and the
        // comp clips point at the lane ID. Rekey both so the copy can be
        // saved and reopened without duplicate or dangling take identities.
        let mut take_ids = std::collections::HashMap::new();
        for lane in &mut copy.take_lanes {
            let new_lane = self.take_next_id();
            take_ids.insert(lane.id, new_lane);
            lane.id = new_lane;
            lane.take.id = self.take_next_id();
            lane.take.take_id = None;
        }
        copy.id = self.take_next_id();
        for clip in copy.clips.iter_mut().chain(copy.session_slots.values_mut()) {
            clip.id = self.take_next_id();
            clip.take_id = clip.take_id.and_then(|id| take_ids.get(&id).copied());
        }
        // An input the project format cannot save lives beside the track. The
        // clipboard can outlive its project, so check it is the same route.
        if let Some(&channels) = self.session_input_channels.get(&source.id)
            && self.project.tracks.iter().any(|track| track.id == source.id
                && track.record_input_id == source.record_input_id)
        {
            self.session_input_channels.insert(copy.id, channels);
        }
        copy.name = self.copy_name(&source.name);
        copy.armed = false;
        if copy.kind == TrackKind::Group {
            // Groups copy as an empty bus: members stay with the original.
            copy.group_id = None;
        } else if let Some(group) = copy.group_id
            && !self
                .project
                .tracks
                .iter()
                .any(|track| track.id == group && track.kind == TrackKind::Group)
        {
            copy.group_id = None;
        }
        // Sends are copied; a send to a return that is gone is dropped.
        copy.sends.retain(|send| {
            self.project
                .tracks
                .iter()
                .any(|track| track.id == send.return_id && track.kind == TrackKind::Return)
        });
        let mut retain_pad_outputs = |instrument: &mut BuiltinInstrument| -> Result<(), std::convert::Infallible> {
            if let Some(rack) = &mut instrument.drum_rack {
                rack.pad_outputs.retain(|_, destination| self.project.tracks.iter().any(|track| {
                    track.id == *destination && matches!(track.kind, TrackKind::Group | TrackKind::Return)
                }));
            }
            Ok(())
        };
        if let Some(instrument) = &mut copy.instrument {
            retain_pad_outputs(instrument).unwrap();
        }
        for rack in &mut copy.racks {
            rack.try_visit_native_instruments_mut(&mut retain_pad_outputs).unwrap();
        }
        // Session slots need scenes that still exist.
        let scenes = self
            .project
            .session
            .as_ref()
            .map(|session| session.scenes.clone())
            .unwrap_or_default();
        copy.session_slots.retain(|scene, _| scenes.contains(scene));
        copy
    }

    /// "<name> copy", then "<name> copy 2", "<name> copy 3"… if taken.
    fn copy_name(&self, name: &str) -> String {
        let taken = |candidate: &str| self.project.tracks.iter().any(|track| track.name == candidate);
        let base = format!("{name} copy");
        if !taken(&base) {
            return base;
        }
        (2..)
            .map(|n| format!("{base} {n}"))
            .find(|candidate| !taken(candidate))
            .unwrap_or(base)
    }

    /// Where a new channel goes: right after `after`, keeping group blocks
    /// (a bus followed by its members) together.
    fn channel_insert_index(&self, after: Option<u64>, copy: &Track) -> usize {
        let tracks = &self.project.tracks;
        // End of the block a track belongs to: its group bus and members.
        let block_end = |group: u64| {
            tracks
                .iter()
                .enumerate()
                .filter(|(_, track)| track.id == group || track.group_id == Some(group))
                .map(|(index, _)| index + 1)
                .max()
                .unwrap_or(tracks.len())
        };
        let anchor = after.and_then(|id| {
            tracks
                .iter()
                .position(|track| track.id == id)
                .map(|index| (index, &tracks[index]))
        });
        if let Some(group) = copy.group_id {
            // A grouped channel stays inside its group's block.
            return match anchor {
                Some((index, track)) if track.id == group || track.group_id == Some(group) => {
                    index + 1
                }
                _ => block_end(group),
            };
        }
        match anchor {
            None => tracks.len(),
            Some((_, track)) if track.kind == TrackKind::Group => block_end(track.id),
            Some((_, Track { group_id: Some(group), .. })) => block_end(*group),
            Some((index, _)) => index + 1,
        }
    }

    fn insert_channel(&mut self, index: usize, copy: Track) {
        let has_instrument = copy.instrument.is_some();
        let index = index.min(self.project.tracks.len());
        self.project.tracks.insert(index, copy);
        self.dirty = true;
        if has_instrument {
            // Native devices and SoundFonts get their own handles.
            self.soundfont_rebuild_pending = true;
        }
        self.restart_for_edit();
    }
}

#[cfg(test)]
mod channel_clipboard_tests {
    use super::*;
    use std::collections::HashSet;

    /// A MIDI channel with a clip, a Session clip, an EQ, a drum rack, a
    /// plug-in insert, automation and mixer settings.
    fn rich_studio() -> (Studio, u64) {
        let mut studio = Studio::with_sample_rate(48_000);
        let scene = studio.project.session.as_ref().unwrap().scenes[0];
        let source_id = studio.project.tracks[0].id;
        let group_id = studio.next_id;
        studio.next_id += 1;
        studio.project.tracks.insert(0, Track::new(group_id, "Bus", TrackKind::Group));
        let slot_id = studio.next_id;
        studio.next_id += 1;
        let track = studio.project.track_mut(source_id).unwrap();
        track.group_id = Some(group_id);
        track.volume = 0.7;
        track.pan = -0.4;
        track.muted = true;
        track.armed = true;
        let mut eq = BuiltinEffect::new(BuiltinEffectKind::Eq8);
        eq.gains_db[3] = 4.5;
        track.effects.push(eq);
        track.instrument = Some(BuiltinInstrument::drum_rack(default_drum_rack()));
        track.live_inserts = vec![ClapLiveInsert {
            uid: 0,
            bundle: PathBuf::from("/usr/lib/clap/X.clap"),
            class_id: "x".into(),
            enabled: false,
            state: None,
            last_touched: None,
                    sidechain: None,
}];
        let mut lane = daw_core::AutomationLane::new(daw_core::AutomationTarget::Volume);
        lane.set_point(MusicalTime::from_ticks(PPQ), 0.5);
        lane.set_point(MusicalTime::from_ticks(PPQ * 2), 0.75);
        lane.points[0].segment = daw_core::AutomationSegment::Hold;
        track.automation.push(lane);
        for device_uid in [track.effects[0].uid, track.instrument.as_ref().unwrap().uid, 123] {
            let mut lane = daw_core::AutomationLane::new(AutomationTarget::DeviceParam { device_uid, param: 0 });
            lane.set_point(MusicalTime::ZERO, 0.25);
            lane.set_point(MusicalTime::from_ticks(PPQ), 0.8);
            lane.points[0].segment = daw_core::AutomationSegment::Curve { bend: 0.25.try_into().unwrap() };
            track.automation.push(lane);
        }
        let mut slot = track.clips[0].clone();
        slot.id = slot_id;
        track.session_slots.insert(scene, slot);
        studio.history = ProjectHistory::new(&studio.project);
        (studio, source_id)
    }

    fn all_ids(project: &Project) -> Vec<u64> {
        project
            .tracks
            .iter()
            .flat_map(|t| std::iter::once(t.id).chain(t.all_clips().map(|c| c.id)))
            .collect()
    }

    fn track(studio: &Studio, id: u64) -> &Track {
        studio.project.tracks.iter().find(|t| t.id == id).unwrap()
    }

    /// An audio channel with two loop passes and an A/B comp segment.
    fn take_studio() -> (Studio, u64) {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.add_audio_track();
        let track_id = studio.selected_track.unwrap();
        let lane_a = studio.next_id;
        studio.next_id += 1;
        let take_a = studio.next_id;
        studio.next_id += 1;
        let lane_b = studio.next_id;
        studio.next_id += 1;
        let take_b = studio.next_id;
        studio.next_id += 1;
        let comp_id = studio.next_id;
        studio.next_id += 1;
        let track = studio.project.track_mut(track_id).unwrap();
        for (lane_id, take_id, source) in
            [(lane_a, take_a, "a.wav"), (lane_b, take_b, "b.wav")]
        {
            track.take_lanes.push(daw_core::TakeLane {
                id: lane_id,
                take: Clip {
                    id: take_id,
                    start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(PPQ),
                    kind: ClipKind::Audio(daw_core::AudioClip::new(source.into())),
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
        track.clips.push(Clip {
            id: comp_id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Audio(daw_core::AudioClip::new("a.wav".into())),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: Some(lane_a),
            groove: None,
            color: None,
        });
        studio.history = ProjectHistory::new(&studio.project);
        (studio, track_id)
    }

    #[test]
    fn duplicating_a_track_with_takes_rekeys_lanes_and_comp_links() {
        let (mut studio, source_id) = take_studio();
        let source = track(&studio, source_id).clone();
        let before = studio.project.tracks.len();
        studio.duplicate_channel(source_id);
        assert_eq!(studio.project.tracks.len(), before + 1);
        let copy_id = studio.selected_track.unwrap();
        let copy = track(&studio, copy_id).clone();
        let source_lane_ids: HashSet<_> =
            source.take_lanes.iter().map(|lane| lane.id).collect();
        let source_take_ids: HashSet<_> =
            source.take_lanes.iter().map(|lane| lane.take.id).collect();
        assert_eq!(copy.take_lanes.len(), source.take_lanes.len());
        for lane in &copy.take_lanes {
            assert!(!source_lane_ids.contains(&lane.id));
            assert!(!source_take_ids.contains(&lane.take.id));
            assert_eq!(lane.take.take_id, None);
        }
        let comp = copy.clips.iter().find(|clip| clip.take_id.is_some()).unwrap();
        assert!(
            copy.take_lanes
                .iter()
                .any(|lane| Some(lane.id) == comp.take_id),
            "the copied comp must point at the copied lane"
        );
        assert!(studio.project.prepare_session().is_ok());
        assert_eq!(&source, track(&studio, source_id));
    }

    #[test]
    fn pasting_a_comp_segment_on_another_track_drops_the_take_link() {
        let (mut studio, source_id) = take_studio();
        let comp = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == source_id)
            .unwrap()
            .clips
            .iter()
            .find(|clip| clip.take_id.is_some())
            .unwrap()
            .clone();
        studio.add_audio_track();
        let target_id = studio.selected_track.unwrap();
        assert_ne!(target_id, source_id);
        studio.clip_clipboard = vec![(source_id, comp)];
        studio.selected_track = Some(target_id);
        studio.selected_clip = None;
        studio.paste_clip();
        let pasted = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == target_id)
            .unwrap()
            .clips
            .last()
            .unwrap();
        assert_eq!(pasted.take_id, None);
        assert!(studio.project.prepare_session().is_ok());
    }

    #[test]
    fn take_lane_ids_are_reserved_when_checking_channel_id_space() {
        let (mut studio, source_id) = take_studio();
        let before = studio.project.tracks.len();
        studio.next_id = u64::MAX - 4;
        studio.duplicate_channel(source_id);
        assert_eq!(studio.project.tracks.len(), before);
        assert_eq!(studio.error.as_deref(), Some("no track ids available"));
    }

    #[test]
    fn duplicate_channel_copies_everything_with_new_ids() {
        let (mut studio, source_id) = rich_studio();
        let before = studio.project.tracks.len();
        studio.duplicate_channel(source_id);
        assert_eq!(studio.project.tracks.len(), before + 1);
        let copy_id = studio.selected_track.unwrap();
        assert_ne!(copy_id, source_id);
        assert_eq!(studio.edit_focus, EditFocus::Channel);
        let source = track(&studio, source_id).clone();
        let copy = track(&studio, copy_id).clone();
        // Right below its source, inside the same group.
        let index = |id| studio.project.tracks.iter().position(|t| t.id == id).unwrap();
        assert_eq!(index(copy_id), index(source_id) + 1);
        assert_eq!(copy.group_id, source.group_id);
        assert_eq!(copy.name, format!("{} copy", source.name));
        assert!(!copy.armed, "a copy is never armed");
        assert_eq!(copy.kind, source.kind);
        assert_eq!(copy.volume, source.volume);
        assert_eq!(copy.pan, source.pan);
        assert_eq!(copy.muted, source.muted);
        assert_eq!(copy.solo, source.solo);
        let effect_uid = copy.effects[0].uid;
        let instrument_uid = copy.instrument.as_ref().unwrap().uid;
        assert_ne!(effect_uid, source.effects[0].uid);
        assert_ne!(instrument_uid, source.instrument.as_ref().unwrap().uid);
        let mut copied_effects = copy.effects.clone();
        copied_effects[0].uid = source.effects[0].uid;
        assert_eq!(copied_effects, source.effects);
        let mut copied_instrument = copy.instrument.clone().unwrap();
        copied_instrument.uid = source.instrument.as_ref().unwrap().uid;
        assert_eq!(Some(copied_instrument), source.instrument);
        assert_eq!(copy.live_inserts, source.live_inserts);
        let mut expected = source.automation.clone();
        expected[1].target = AutomationTarget::DeviceParam { device_uid: effect_uid, param: 0 };
        expected[2].target = AutomationTarget::DeviceParam { device_uid: instrument_uid, param: 0 };
        assert_eq!(copy.automation, expected);
        assert_eq!(copy.clips.len(), source.clips.len());
        assert_eq!(copy.session_slots.len(), source.session_slots.len());
        for (a, b) in copy.all_clips().zip(source.all_clips()) {
            assert_ne!(a.id, b.id);
            assert_eq!(a.kind, b.kind);
            assert_eq!(a.start, b.start);
            assert_eq!(a.duration, b.duration);
        }
        let ids = all_ids(&studio.project);
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len(), "IDs must be unique");
        assert_eq!(studio.project.next_object_id(), Some(studio.next_id));
        assert!(studio.project.validate_groups().is_ok());
        // A second duplicate gets a free name.
        studio.duplicate_channel(source_id);
        let names = studio.project.tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>();
        assert!(names.contains(&"Demo Sine Synth copy 2"), "{names:?}");
    }

    #[test]
    fn editing_duplicate_leaves_original_unchanged() {
        let (mut studio, source_id) = rich_studio();
        let original = track(&studio, source_id).clone();
        studio.duplicate_channel(source_id);
        let copy_id = studio.selected_track.unwrap();
        let copy = studio.project.track_mut(copy_id).unwrap();
        if let ClipKind::Midi(midi) = &mut copy.clips[0].kind {
            midi.notes[0].pitch = 30;
        }
        copy.effects[0].gains_db[3] = -9.0;
        let rack = copy.instrument.as_mut().unwrap().drum_rack.as_mut().unwrap();
        rack.pads[0].gain = 0.1;
        copy.automation[0].points[0].value = 1.9;
        copy.volume = 1.2;
        assert_eq!(track(&studio, source_id), &original);
    }

    #[test]
    fn paste_creates_new_channel_never_overwrites() {
        let (mut studio, source_id) = rich_studio();
        studio.copy_channel(source_id);
        let other = studio.project.tracks.iter().find(|t| t.kind == TrackKind::Group).unwrap().id;
        studio.selected_track = Some(other);
        let selected = track(&studio, other).clone();
        let before = studio.project.tracks.len();
        studio.paste_channel(Some(other));
        assert_eq!(studio.project.tracks.len(), before + 1);
        assert_eq!(studio.selected_track, Some(other));
        assert_eq!(track(&studio, other), &selected, "paste never overwrites");
        studio.paste_channel(Some(other));
        assert_eq!(studio.project.tracks.len(), before + 2);
        let copies = studio
            .project
            .tracks
            .iter()
            .filter(|t| t.name.starts_with("Demo Sine Synth copy"))
            .collect::<Vec<_>>();
        assert_eq!(copies.len(), 2);
        assert_ne!(copies[0].id, copies[1].id);
        assert_ne!(copies[0].clips[0].id, copies[1].clips[0].id);
        let ids = all_ids(&studio.project);
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
        // Both pasted channels keep their group and sit inside its block.
        assert!(studio.project.validate_groups().is_ok());
        assert!(copies.iter().all(|t| t.group_id == Some(other)));
        // Empty clipboard: nothing happens.
        studio.channel_clipboard = None;
        studio.paste_channel(None);
        assert_eq!(studio.project.tracks.len(), before + 2);
    }

    #[test]
    fn group_channel_copies_as_an_empty_bus() {
        let (mut studio, source_id) = rich_studio();
        let group = track(&studio, source_id).group_id.unwrap();
        studio.duplicate_channel(group);
        let copy = studio.selected_track.unwrap();
        assert_eq!(track(&studio, copy).kind, TrackKind::Group);
        assert!(!studio.project.tracks.iter().any(|t| t.group_id == Some(copy)));
        // The new bus goes after the original group's members.
        let index = |id| studio.project.tracks.iter().position(|t| t.id == id).unwrap();
        assert_eq!(index(copy), index(source_id) + 1);
        assert_eq!(index(group) + 1, index(source_id));
    }

    #[test]
    fn track_limit_stops_duplicate() {
        let (mut studio, source_id) = rich_studio();
        while studio.project.tracks.len() < MAX_TRACKS {
            let id = studio.next_id;
            studio.next_id += 1;
            studio.project.tracks.push(Track::new(id, "Filler", TrackKind::Audio));
        }
        studio.duplicate_channel(source_id);
        assert_eq!(studio.project.tracks.len(), MAX_TRACKS);
        assert_eq!(studio.status, "track limit reached");
    }

    #[test]
    fn ctrl_d_with_channel_focus_duplicates_channel_and_with_clip_focus_duplicates_clip() {
        let mut studio = Studio::with_sample_rate(48_000);
        let track_id = studio.project.tracks[0].id;
        let clip_id = studio.project.tracks[0].clips[0].id;
        // Clip focus: Ctrl+D duplicates the clip on the same track.
        studio.select_arrangement_clip(track_id, clip_id, false, false);
        assert_eq!(studio.edit_focus, EditFocus::Clips);
        let tracks = studio.project.tracks.len();
        studio.edit_shortcut(false, false, false, true);
        assert_eq!(studio.project.tracks.len(), tracks);
        assert_eq!(studio.project.tracks[0].clips.len(), 2);
        // Channel focus: Ctrl+D duplicates the channel.
        studio.click_track_header(track_id, false);
        assert_eq!(studio.edit_focus, EditFocus::Channel);
        studio.edit_shortcut(false, false, false, true);
        assert_eq!(studio.project.tracks.len(), tracks + 1);
        assert_eq!(studio.project.tracks[1].clips.len(), 2);
        assert_eq!(studio.project.tracks[0].clips.len(), 2);
        // Ctrl+C then Ctrl+V on the channel pastes a new channel.
        studio.edit_shortcut(true, false, false, false);
        assert!(studio.channel_clipboard.is_some());
        studio.edit_shortcut(false, true, false, false);
        assert_eq!(studio.project.tracks.len(), tracks + 2);
        // Ctrl+X on the channel does nothing.
        let project = studio.project.clone();
        studio.edit_shortcut(false, false, true, false);
        assert_eq!(studio.project, project);
    }

    #[test]
    fn channel_duplicate_undo_and_redo() {
        let (mut studio, source_id) = rich_studio();
        studio.click_track_header(source_id, false);
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        let before = studio.project.clone();
        studio.duplicate_channel(source_id);
        let after = studio.project.clone();
        let copy_id = studio.selected_track.unwrap();
        let duplicated = studio.editor_selection();
        studio.history.observe(&mut studio.project, duplicated, false);
        studio.history_step(false);
        assert_eq!(studio.project, before, "one undo removes the copy");
        assert_eq!(studio.selected_track, Some(source_id));
        studio.history_step(true);
        assert_eq!(studio.project, after, "redo restores it with the same IDs");
        assert!(studio.project.tracks.iter().any(|t| t.id == copy_id));
        assert_eq!(studio.selected_track, Some(copy_id));
    }

    #[test]
    fn double_click_header_selects_and_opens_channel_tab() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(44_100);
        studio.add_audio_track();
        let target = studio.project.tracks[0].id;
        studio.selected_track = studio.project.tracks.last().map(|t| t.id);
        studio.detail = Detail::Clip;
        studio.edit_focus = EditFocus::Clips;
        let frame = |studio: &mut Studio, events: Vec<egui::Event>| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
                },
            );
        };
        frame(&mut studio, vec![]);
        let head = ctx
            .read_response(egui::Id::new(("arrangement_track_head", target)))
            .unwrap()
            .rect;
        // The painted MIDI tag, not a button on the header.
        let spot = head.min + Vec2::new(14.0, 25.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: spot,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut studio, vec![egui::Event::PointerMoved(spot)]);
        for _ in 0..2 {
            frame(&mut studio, vec![button(true)]);
            frame(&mut studio, vec![button(false)]);
        }
        assert_eq!(studio.selected_track, Some(target));
        assert_eq!(studio.detail, Detail::Channel);
        assert_eq!(studio.edit_focus, EditFocus::Channel);
    }

    #[test]
    fn channel_menu_lists_copy_duplicate_paste_before_rename() {
        let source = include_str!("studio_track_management.rs");
        let menu = source.find("channel_clipboard_menu(ui, track_id").unwrap();
        let rename = source.find("rename track…").unwrap();
        assert!(menu < rename);
    }
}
