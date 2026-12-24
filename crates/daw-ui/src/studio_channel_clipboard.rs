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

use super::*;

/// What the edit shortcuts act on. UI state, not project state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EditFocus {
    /// A clip or a lane was clicked last: the shortcuts edit clips.
    Clips,
    /// A channel header (or its menu) was used last: they edit the channel.
    Channel,
    /// An automation lane was used last: they edit its selected points.
    Automation,
}

/// A copied channel. Group buses copy as an empty bus (no member tracks).
#[derive(Debug, Clone)]
pub(super) struct ChannelClipboard {
    pub(super) track: Track,
}

/// The Copy / Duplicate / Paste entries at the top of a channel's menu.
pub(super) fn channel_clipboard_menu(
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
        .help(
            "DUPLICATE CHANNEL",
            "add an independent copy of this channel right below it.",
        )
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
    pub(super) fn delete_edit_selection(&mut self) {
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
    pub(super) fn edit_shortcut(&mut self, copy: bool, paste: bool, cut: bool, duplicate: bool) {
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
            let Some(id) = self
                .selected_track
                .filter(|id| self.project.tracks.iter().any(|track| track.id == *id))
            else {
                return;
            };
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
    pub(super) fn open_channel(&mut self, id: u64) {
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
        let saved = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)?
            .live_inserts
            .clone();
        self.capture_live_plugin_states(Some(id));
        let track = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)?
            .clone();
        if let Some(source) = self.project.track_mut(id) {
            source.live_inserts = saved;
        }
        Some(track)
    }

    pub(super) fn copy_channel(&mut self, id: u64) {
        self.edit_focus = EditFocus::Channel;
        let Some(track) = self.channel_snapshot(id) else {
            return;
        };
        self.status = format!(
            "copied channel {}. ctrl+v pastes it as a new channel.",
            track.name
        );
        self.channel_clipboard = Some(ChannelClipboard { track });
    }

    pub(super) fn duplicate_channel(&mut self, id: u64) {
        self.edit_focus = EditFocus::Channel;
        let Some(source) = self.channel_snapshot(id) else {
            return;
        };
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
    pub(super) fn paste_channel(&mut self, after: Option<u64>) {
        self.edit_focus = EditFocus::Channel;
        let Some(source) = self
            .channel_clipboard
            .as_ref()
            .map(|clip| clip.track.clone())
        else {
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
        let session_clips: usize = self
            .project
            .tracks
            .iter()
            .map(|t| t.session_slots.len())
            .sum();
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

    pub(super) fn take_next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// An independent copy of `source` for this project: new track ID, new
    /// clip IDs, "<name> copy", not armed. Group membership is kept when the
    /// group still exists. Sidechain keys it uses are kept; tracks keyed from
    /// the source keep pointing at the source.
    pub(super) fn duplicate_of(&mut self, source: &Track) -> Track {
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
            && self.project.tracks.iter().any(|track| {
                track.id == source.id && track.record_input_id == source.record_input_id
            })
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
        let mut retain_pad_outputs =
            |instrument: &mut BuiltinInstrument| -> Result<(), std::convert::Infallible> {
                if let Some(rack) = &mut instrument.drum_rack {
                    rack.pad_outputs.retain(|_, destination| {
                        self.project.tracks.iter().any(|track| {
                            track.id == *destination
                                && matches!(track.kind, TrackKind::Group | TrackKind::Return)
                        })
                    });
                }
                Ok(())
            };
        if let Some(instrument) = &mut copy.instrument {
            retain_pad_outputs(instrument).unwrap();
        }
        for rack in &mut copy.racks {
            rack.try_visit_native_instruments_mut(&mut retain_pad_outputs)
                .unwrap();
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
        let taken = |candidate: &str| {
            self.project
                .tracks
                .iter()
                .any(|track| track.name == candidate)
        };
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
            Some((
                _,
                Track {
                    group_id: Some(group),
                    ..
                },
            )) => block_end(*group),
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
#[path = "studio_channel_clipboard_tests.rs"]
mod channel_clipboard_tests;
