// SPDX-License-Identifier: GPL-3.0-or-later
// Selecting and removing what is in the bottom panel. The selected device is
// the edit focus itself, so a box is orange exactly when Delete removes it.
// A part inside a device can be the focus instead: `studio_device_parts.rs`.

use super::*;

/// A device in the strip that can be selected and removed. The input, the
/// master fader and the default sine are part of their channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum StripDevice {
    /// The track's own instrument.
    Instrument,
    MidiEffect(u64),
    /// An effect, a plug-in or a rack. Also a plug-in or rack that plays as
    /// the instrument.
    Insert(TrackEffectRef),
}

impl StripDevice {
    pub(super) fn of(card: ChannelCard, track: &Track) -> Option<Self> {
        match card {
            ChannelCard::Input => None,
            ChannelCard::Instrument => track.instrument.is_some().then_some(Self::Instrument),
            ChannelCard::MidiEffect(index) => Some(Self::MidiEffect(track.midi_effects[index].uid)),
            ChannelCard::PluginInstrument(index) => {
                let uid = track.live_inserts[index].uid;
                Some(Self::Insert(TrackEffectRef::Plugin(uid)))
            }
            ChannelCard::InstrumentRack(uid) => Some(Self::Insert(TrackEffectRef::Rack(uid))),
            ChannelCard::Effect(_) | ChannelCard::Plugin(_) | ChannelCard::Rack(_) => {
                card.effect(track).map(Self::Insert)
            }
        }
    }

    fn name(self, track: &Track) -> Option<String> {
        match self {
            Self::Instrument => track.instrument.as_ref().map(|_| "the instrument".into()),
            Self::MidiEffect(uid) => {
                let effect = track.midi_effects.iter().find(|effect| effect.uid == uid)?;
                Some(midi_fx_title(effect.kind).into())
            }
            Self::Insert(TrackEffectRef::Builtin(uid)) => effect_name(&track.effects, uid),
            Self::Insert(TrackEffectRef::Plugin(uid)) => {
                let insert = track.live_inserts.iter().find(|insert| insert.uid == uid)?;
                let name = insert.bundle.file_stem().unwrap_or_default();
                Some(name.to_string_lossy().into_owned())
            }
            Self::Insert(TrackEffectRef::Rack(uid)) => track
                .racks
                .iter()
                .any(|rack| rack.uid == uid)
                .then(|| "the rack".into()),
        }
    }

    /// What the menu of its box calls it, and whether it is on when it can be
    /// turned off.
    pub(super) fn menu_info(self, track: &Track) -> (&'static str, String, Option<bool>) {
        match self {
            Self::Instrument => ("instrument", String::new(), None),
            Self::MidiEffect(_) => ("midi effect", self.name(track).unwrap_or_default(), None),
            Self::Insert(TrackEffectRef::Builtin(uid)) => {
                let effect = track.effects.iter().find(|effect| effect.uid == uid);
                let name = effect.map(|effect| effect.kind.label().to_owned());
                let on = effect.map(|effect| effect.enabled);
                ("effect", name.unwrap_or_default(), on)
            }
            Self::Insert(TrackEffectRef::Plugin(uid)) => {
                let insert = track.live_inserts.iter().find(|insert| insert.uid == uid);
                let on = insert.map(|insert| insert.enabled);
                ("plug-in", self.name(track).unwrap_or_default(), on)
            }
            Self::Insert(TrackEffectRef::Rack(_)) => ("rack", String::new(), None),
        }
    }

    fn take_from(self, track: &mut Track) {
        match self {
            Self::Instrument => track.instrument = None,
            Self::MidiEffect(uid) => track.midi_effects.retain(|effect| effect.uid != uid),
            Self::Insert(device) => match device {
                TrackEffectRef::Builtin(uid) => {
                    track.effects.retain(|effect| effect.uid != uid);
                    if let Some(chain) = &mut track.device_chain {
                        chain.effects.retain(|entry| *entry != device);
                    }
                }
                TrackEffectRef::Plugin(uid) => {
                    let index = track.live_inserts.iter().position(|i| i.uid == uid);
                    if let Some(index) = index {
                        track.remove_live_insert(index);
                    }
                }
                TrackEffectRef::Rack(uid) => {
                    let mut chain = track.resolved_device_chain();
                    chain.effects.retain(|entry| *entry != device);
                    chain.instrument_rack = chain.instrument_rack.filter(|rack| *rack != uid);
                    track.racks.retain(|rack| rack.uid != uid);
                    track.device_chain = Some(chain);
                }
            },
        }
    }
}

fn effect_name(effects: &[BuiltinEffect], uid: u64) -> Option<String> {
    let effect = effects.iter().find(|effect| effect.uid == uid)?;
    Some(effect.kind.label().into())
}

/// Whether a text field has the keyboard. It keeps Delete, Backspace and undo
/// for itself. Another widget that has it, such as a grip or the drum pads,
/// does not.
pub(super) fn text_field_has_keyboard(ctx: &egui::Context) -> bool {
    let focused = ctx.memory(|memory| memory.focused());
    focused.is_some_and(|id| egui::text_edit::TextEditState::load(ctx, id).is_some())
}

/// Whether Delete or Backspace arrived in this frame only as repeats of a key
/// that is still held down.
fn delete_key_only_repeats(ctx: &egui::Context) -> bool {
    ctx.input(|input| {
        let mut held = false;
        for event in &input.events {
            if let egui::Event::Key {
                key: egui::Key::Delete | egui::Key::Backspace,
                pressed: true,
                repeat,
                ..
            } = event
            {
                if !repeat {
                    return false;
                }
                held = true;
            }
        }
        held
    })
}

impl Studio {
    pub(super) fn device_name(&self, owner: u64, device: StripDevice) -> Option<String> {
        if owner == MASTER_CHANNEL_KEY {
            let StripDevice::Insert(TrackEffectRef::Builtin(uid)) = device else {
                return None;
            };
            return effect_name(&self.project.master.effects, uid);
        }
        let track = self.project.tracks.iter().find(|track| track.id == owner)?;
        device.name(track)
    }

    /// Why no device can leave this channel now.
    pub(super) fn device_lock(&self, owner: u64) -> Option<&'static str> {
        if self.arrangement_frozen_track(owner) {
            return Some("unfreeze the track before removing its devices.");
        }
        self.insert_lock_reason()
    }

    /// The orange devices: what Delete removes. Empty while their channel is
    /// not on screen, so that nothing out of sight can go.
    pub(super) fn selected_devices(&self, ctx: &egui::Context) -> (u64, Vec<StripDevice>) {
        let EditFocus::Device { owner, device } = self.edit_focus else {
            return (0, Vec::new());
        };
        if self.detail != Detail::Channel || self.displayed_channel() != Some(owner) {
            return (owner, Vec::new());
        }
        let range = RackCardSelection::read(ctx, owner).devices;
        let mut devices = match device {
            StripDevice::Insert(insert) if range.contains(&insert) => {
                range.into_iter().map(StripDevice::Insert).collect()
            }
            _ => vec![device],
        };
        devices.retain(|device| {
            self.device_name(owner, *device).is_some()
                && (*device != StripDevice::Instrument || self.own_instrument_shown(ctx, owner))
        });
        (owner, devices)
    }

    /// Whether the strip has a box for the track's own instrument. A plug-in
    /// or a rack that plays instead can hide it.
    fn own_instrument_shown(&self, ctx: &egui::Context, track_id: u64) -> bool {
        let Some(track) = self.project.tracks.iter().find(|t| t.id == track_id) else {
            return false;
        };
        channel_cards(track).into_iter().any(|card| match card {
            ChannelCard::Instrument => true,
            ChannelCard::PluginInstrument(index) => self.fallback_shown(ctx, track_id, index),
            _ => false,
        })
    }

    /// A click in a device's box. A control keeps the channel that the user
    /// plays and edits: an on-screen key must not move the live keyboard.
    pub(super) fn click_device(
        &mut self,
        ctx: &egui::Context,
        owner: u64,
        (device, click): (StripDevice, BoxClick),
        order: &[TrackEffectRef],
    ) {
        match click {
            BoxClick::Face => {
                let range = ctx.input(|input| input.modifiers.shift);
                self.select_device(ctx, owner, device, order, range);
            }
            BoxClick::Control => self.highlight_device(ctx, owner, device, order, false),
        }
    }

    /// A row of a box's menu was clicked. Like the keys, it means every
    /// highlighted device when its own is one of them.
    pub(super) fn box_menu_action(
        &mut self,
        ctx: &egui::Context,
        owner: u64,
        device: StripDevice,
        action: BoxMenu,
    ) {
        match action {
            BoxMenu::Remove => {
                let (lit_on, lit) = self.selected_devices(ctx);
                if lit_on == owner && lit.contains(&device) {
                    self.remove_devices(owner, &lit);
                } else {
                    self.remove_devices(owner, &[device]);
                }
            }
            BoxMenu::Group => self.group_selected_native_devices(ctx, owner),
            BoxMenu::Power => self.toggle_device_power(owner, device),
        }
    }

    fn toggle_device_power(&mut self, owner: u64, device: StripDevice) {
        if let Some(reason) = self.insert_lock_reason() {
            self.status = reason.into();
            return;
        }
        match device {
            StripDevice::Insert(TrackEffectRef::Builtin(uid)) => {
                let found = self
                    .effect_chain(owner)
                    .is_some_and(|effects| effects.iter().any(|effect| effect.uid == uid));
                if found {
                    self.edit_project(|project| {
                        let effects = if owner == MASTER_CHANNEL_KEY {
                            Some(&mut project.master.effects)
                        } else {
                            project.track_mut(owner).map(|track| &mut track.effects)
                        };
                        let effect = effects.and_then(|e| e.iter_mut().find(|e| e.uid == uid));
                        if let Some(effect) = effect {
                            effect.enabled = !effect.enabled;
                        }
                    });
                    // The device no longer is what its preset holds.
                    self.presets.current.remove(&(owner, uid));
                    self.fx_rebuild_pending = true;
                }
            }
            StripDevice::Insert(TrackEffectRef::Plugin(uid)) => {
                let track = self.project.tracks.iter().find(|track| track.id == owner);
                let index = track.and_then(|t| t.live_inserts.iter().position(|i| i.uid == uid));
                if let Some(index) = index {
                    self.toggle_plugin_power(owner, index);
                }
            }
            _ => {}
        }
    }

    /// Select a device. `extend` adds the effects from the last one to this.
    pub(super) fn select_device(
        &mut self,
        ctx: &egui::Context,
        owner: u64,
        device: StripDevice,
        order: &[TrackEffectRef],
        extend: bool,
    ) {
        // Picking a device gives its actual owner keyboard focus, even if a
        // different row was last selected for editing.
        if self.arrange_drag.held_channel.is_some() && self.displayed_channel() == Some(owner) {
            // The click below would end the focus that a range starts from.
            let focus = self.edit_focus;
            if owner == MASTER_CHANNEL_KEY {
                self.select_master();
            } else {
                self.click_track_header(owner, false);
            }
            self.arrange_drag.held_channel = None;
            self.edit_focus = focus;
        }
        self.highlight_device(ctx, owner, device, order, extend);
    }

    fn highlight_device(
        &mut self,
        ctx: &egui::Context,
        owner: u64,
        device: StripDevice,
        order: &[TrackEffectRef],
        extend: bool,
    ) {
        let mut range = RackCardSelection::read(ctx, owner);
        match device {
            StripDevice::Insert(insert) if order.contains(&insert) => {
                let extend = extend && self.edit_focus.is_device_of(owner);
                range.select(insert, order, extend);
            }
            _ => range = RackCardSelection::default(),
        }
        range.write(ctx, owner);
        self.focus_detail();
        self.edit_focus = EditFocus::Device { owner, device };
    }

    /// Remove devices in one undo step. The focus stays on them, so undo also
    /// brings the selection back, and a held key has nothing more to remove.
    pub(super) fn take_out_devices(&mut self, owner: u64, devices: &[StripDevice]) {
        let found: Vec<_> = devices
            .iter()
            .filter_map(|device| Some((*device, self.device_name(owner, *device)?)))
            .collect();
        let Some((_, name)) = found.first() else {
            return;
        };
        if let Some(reason) = self.device_lock(owner) {
            self.status = reason.into();
            return;
        }
        let what = if found.len() == 1 {
            name.clone()
        } else {
            format!("{} devices", found.len())
        };
        let has = |wanted: fn(&StripDevice) -> bool| found.iter().any(|(device, _)| wanted(device));
        let plugin = has(|d| matches!(d, StripDevice::Insert(TrackEffectRef::Plugin(_))));
        self.edit_project(|project| {
            if owner == MASTER_CHANNEL_KEY {
                project.master.effects.retain(|effect| {
                    let this = StripDevice::Insert(TrackEffectRef::Builtin(effect.uid));
                    !found.iter().any(|(device, _)| *device == this)
                });
            } else if let Some(track) = project.track_mut(owner) {
                for (device, _) in &found {
                    device.take_from(track);
                }
            }
        });
        for (device, _) in &found {
            let target = match *device {
                StripDevice::Instrument => PresetTarget::Instrument { track: owner },
                StripDevice::MidiEffect(uid) => PresetTarget::Midi { track: owner, uid },
                StripDevice::Insert(TrackEffectRef::Builtin(uid)) => {
                    PresetTarget::Effect { track: owner, uid }
                }
                StripDevice::Insert(TrackEffectRef::Rack(uid)) => {
                    PresetTarget::Rack { track: owner, uid }
                }
                StripDevice::Insert(TrackEffectRef::Plugin(uid)) => {
                    self.live_plugin_errors.remove(&(owner, uid));
                    continue;
                }
            };
            self.presets.current.remove(&target.key());
        }
        if plugin {
            // Its presets are kept by place, and the places have moved.
            self.presets
                .current
                .retain(|(track, key), _| *track != owner || *key >> 63 == 0);
        }
        let instrument = has(|device| *device == StripDevice::Instrument);
        if instrument {
            self.drum_ui = DrumRackUi::default();
        }
        // One rebuild is enough, whatever was removed.
        if plugin {
            self.restart_for_edit();
        } else if instrument {
            self.soundfont_rebuild_pending = true;
        } else {
            self.fx_rebuild_pending = true;
        }
        self.status = format!("removed {what}. ctrl+z brings it back.");
    }

    /// What Edit → Delete says and whether it has something to remove.
    pub(super) fn delete_target(
        &self,
        ctx: &egui::Context,
        has_notes: bool,
    ) -> (&'static str, &'static str, bool) {
        match self.edit_focus {
            EditFocus::Clips if self.midi_detail_owns_edits() => {
                ("delete notes", "delete only the selected notes.", has_notes)
            }
            EditFocus::Clips => (
                "delete clips",
                "delete the selected clips.",
                self.selected_clip.is_some(),
            ),
            EditFocus::Automation => (
                "delete points",
                "delete the selected automation points.",
                !self.automation_selected.is_empty(),
            ),
            EditFocus::Device { .. } => (
                "delete device",
                "remove the selected devices. undo restores them.",
                !self.selected_devices(ctx).1.is_empty(),
            ),
            // Named by what was highlighted, also once it is gone: the row
            // is then off, and does not speak of another kind of thing.
            EditFocus::Part { part, .. } => {
                let (label, help) = match part {
                    DevicePart::Rack(RackPart::Chain(_)) => (
                        "delete chain",
                        "remove the highlighted chain with what is in it. undo restores it.",
                    ),
                    DevicePart::Rack(_) => (
                        "delete device",
                        "remove the highlighted device from its chain. undo restores it.",
                    ),
                    DevicePart::Pad => (
                        "clear pad",
                        "empty the highlighted pad. its knobs stay. undo restores its sound.",
                    ),
                };
                (label, help, self.part_target().is_some())
            }
            EditFocus::Channel => {
                let (label, help) = if self.settings.delete_warnings.ask() {
                    (
                        "delete channel…",
                        "remove the selected channel. rusty asks first.",
                    )
                } else {
                    (
                        "delete channel",
                        "remove the selected channels with their clips and devices. undo restores them.",
                    )
                };
                (label, help, !self.selected_channels().is_empty())
            }
        }
    }

    /// Whether an open window keeps Delete away from what lies behind it.
    /// A selected device stays in reach beside the Devices window: that
    /// window edits the same channel, and the device's box is orange. Clips,
    /// notes, points and channels behind a window stay.
    pub(super) fn delete_is_blocked(&self) -> bool {
        self.settings.open
            || self.piano_tool_dialog.is_some()
            || self.show_devices
                && !matches!(
                    self.edit_focus,
                    EditFocus::Device { .. } | EditFocus::Part { .. }
                )
    }

    /// Whether a question, a menu or a window in front keeps Delete,
    /// Backspace, undo and redo away from the song behind it. The Devices
    /// window and the others that `dialog_or_menu_open` lets pass edit the
    /// song themselves.
    pub(super) fn window_keeps_keys(&self, ctx: &egui::Context) -> bool {
        self.delete_question_open() || dialog_or_menu_open(ctx)
    }

    /// Ctrl+Z, Ctrl+Shift+Z or Ctrl+Y. A grip or the drum pads can have the
    /// keyboard after a Delete; only a text field undoes for itself. Behind a
    /// question, a menu or a window the keys are not meant for the song, and
    /// Rusty says so: the window may only stand there, and silence would look
    /// like a broken undo.
    pub(super) fn undo_or_redo_key(&mut self, ctx: &egui::Context) {
        let (undo, redo) = ctx.input(|input| {
            let command = input.modifiers.command;
            let z = command && input.key_pressed(egui::Key::Z);
            let y = command && input.key_pressed(egui::Key::Y);
            let shift = input.modifiers.shift;
            (z && !shift, z && shift || y)
        });
        if !(undo || redo) || text_field_has_keyboard(ctx) {
            return;
        }
        if self.something_in_front(ctx) {
            let step = if redo { "redo" } else { "undo" };
            self.status = format!("{step} ignored: close the open menu or window first");
        } else {
            self.history_step(redo);
        }
    }

    /// Space does not start the song while a window is open. Silence would look
    /// like a broken transport. Questions and menus are seen without it.
    pub(super) fn say_space_is_ignored(&mut self, ctx: &egui::Context) {
        let space = self.key_owner(ctx, egui::Key::Space, egui::Modifiers::NONE);
        if space == KeyOwner::Front
            && !keyboard_is_in_front(ctx)
            && !self.delete_question_open()
            && !self.asks_about_unsaved_work()
            && !egui::Popup::is_any_open(ctx)
        {
            self.status = "play ignored: close the open menu or window first".into();
        }
    }

    /// Whether Delete and Ctrl+X have to leave the song alone, and says so. He
    /// looks at a row of the library or at a button that he reached with Tab.
    /// The clip that is still selected may be out of view.
    pub(super) fn delete_means_nothing(&mut self, ctx: &egui::Context) -> bool {
        let owner = self.key_owner(ctx, egui::Key::Delete, egui::Modifiers::NONE);
        let device = matches!(
            self.edit_focus,
            EditFocus::Device { .. } | EditFocus::Part { .. }
        );
        let nothing = owner == KeyOwner::Widget && !(device && reached_with_tab(ctx));
        if nothing {
            self.status = "delete ignored: click what you want to delete first".into();
        }
        nothing
    }

    /// Delete or Backspace was pressed. While something is in front, the key is
    /// not meant for the song behind it. While the drum pads have the keyboard
    /// it means the lit pad: whoever just played one does not mean the whole
    /// rack.
    pub(super) fn delete_key(&mut self, ctx: &egui::Context) {
        if self.keys_taken(ctx) || !self.marker_is_focused(ctx) && self.delete_means_nothing(ctx) {
            return;
        }
        if self.drum_ui.grid_has_focus(ctx)
            && let Some(owner) = self.drum_ui.track
        {
            self.highlight_part(ctx, owner, DevicePart::Pad);
        }
        // One press in a frame. After a slow frame two can arrive together,
        // and nobody has seen what the first one left highlighted.
        let frame = ctx.cumulative_frame_nr();
        let id = egui::Id::new("delete key frame");
        let last = ctx.data_mut(|data| {
            let last = data.get_temp::<u64>(id);
            data.insert_temp(id, frame);
            last
        });
        if last != Some(frame) {
            self.delete_edit_selection(ctx);
        }
    }

    /// Edit → Delete and the Delete key must never disagree about the target.
    pub(super) fn delete_edit_selection(&mut self, ctx: &egui::Context) {
        if self.delete_is_blocked() {
            return;
        }
        if self.plugin_starts.removals.waiting() {
            // Another channel, device or part follows the removal that waits.
            // shortcut: clips, notes, points and markers are held until it is
            // done; queue them too when a musician meets that.
            let follows = matches!(
                self.edit_focus,
                EditFocus::Channel | EditFocus::Device { .. } | EditFocus::Part { .. }
            );
            if !follows || self.marker_is_focused(ctx) {
                self.still_removing();
                return;
            }
        }
        // A key that stays down repeats. It removes one selection, not also
        // what lies behind it or moves into its place.
        let points = self.edit_focus == EditFocus::Automation;
        if !points && !self.midi_detail_owns_edits() && delete_key_only_repeats(ctx) {
            return;
        }
        if self.delete_focused_marker(ctx) {
            return;
        }
        match self.edit_focus {
            EditFocus::Device { .. } => {
                let (owner, devices) = self.selected_devices(ctx);
                self.remove_devices(owner, &devices);
            }
            EditFocus::Part { .. } => {
                if let Some((owner, part)) = self.part_target() {
                    self.remove_part(owner, part);
                }
            }
            EditFocus::Channel => {
                let channels = self.selected_channels();
                self.ask_to_remove_channels(channels);
            }
            EditFocus::Automation => self.delete_selected_automation_points(),
            EditFocus::Clips if self.midi_detail_owns_edits() => {
                if let Some(clip) = self.piano_editable_clip() {
                    let roll = self.piano_roll(clip);
                    self.sync_piano_selection(&roll);
                    self.apply_piano_edit(&roll, PianoEdit::Delete(self.piano_selection.clone()));
                } else if self.displayed_detail() == Detail::DrumSequencer {
                    // The step grid has no highlighted step for the key.
                    self.status = "click a step to remove it.".into();
                }
            }
            EditFocus::Clips => self.delete_selected_clip(),
        }
    }

    /// The channels that Delete would remove, in track order. Never the master.
    pub(super) fn selected_channels(&self) -> Vec<u64> {
        let Some(selected) = self.selected_track.filter(|_| !self.master_selected()) else {
            return Vec::new();
        };
        let several = self.selected_tracks.contains(&selected);
        self.project
            .tracks
            .iter()
            .filter(|track| {
                track.id == selected || several && self.selected_tracks.contains(&track.id)
            })
            .filter(|track| !self.folded_away(track))
            .map(|track| track.id)
            .collect()
    }

    /// The highlighted channels when there are several.
    pub(super) fn several_channels(&self) -> Vec<u64> {
        if self.selected_tracks.len() > 1 {
            self.selected_channels()
        } else {
            Vec::new()
        }
    }

    /// Hidden inside a folded group. The mixer shows every channel.
    pub(super) fn folded_away(&self, track: &Track) -> bool {
        self.view == View::Arrangement
            && self.detail != Detail::Mixer
            && self
                .project
                .group_ancestors(track)
                .any(|group| self.folded_arrangement_groups.contains(&group.id))
    }

    fn marker_is_focused(&self, ctx: &egui::Context) -> bool {
        self.view == View::Arrangement
            && !marker_shortcuts_blocked(self, ctx)
            && MarkerUiState::load(ctx).focused_marker().is_some()
    }

    /// A highlighted marker is what Delete means, not the clip or channel that
    /// was selected before it. False when no marker is highlighted.
    pub(super) fn delete_focused_marker(&mut self, ctx: &egui::Context) -> bool {
        if !self.marker_is_focused(ctx) {
            return false;
        }
        let mut markers = MarkerUiState::load(ctx);
        let Some(id) = markers.focused_marker() else {
            return false;
        };
        if self.delete_marker(id) {
            markers.clear_marker_context();
            markers.save(ctx);
        }
        true
    }

    /// A channel takes its clips along, so Rusty asks first, from the key
    /// and from a menu alike. With the delete warnings off it removes the
    /// channels at once: undo brings them back whole. When undo could not,
    /// it asks all the same.
    pub(super) fn ask_to_remove_channels(&mut self, channels: Vec<u64>) {
        if channels.is_empty() || !self.channels_can_go() {
            return;
        }
        if self.settings.delete_warnings.ask() {
            self.track_delete = channels;
        } else {
            self.remove_tracks(&channels);
        }
    }

    /// A take needs its channel until it has ended. Says so when there is one.
    pub(super) fn channels_can_go(&mut self) -> bool {
        let taking = self.mastering_capture_active();
        if taking {
            self.error = Some("finish the take before removing channels.".into());
        }
        !taking
    }

    /// Show a finished take. Delete then acts on its clip, not on the channel
    /// that was selected before the recording.
    pub(super) fn show_recorded_clip(&mut self) {
        self.detail = Detail::Clip;
        self.edit_focus = EditFocus::Clips;
        self.piano_note_owned = false;
        self.piano_keyboard_focus = false;
    }
}
