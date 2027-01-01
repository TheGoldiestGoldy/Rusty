// SPDX-License-Identifier: GPL-3.0-or-later
// The bottom panel's CHANNEL tab (maturity 6, item 2): only what is on the
// selected track, in signal order. The instrument (MIDI) or input (audio)
// comes first, followed by the effects. Library drops can target any gap.

use super::*;

/// One device card in the CHANNEL tab, in signal order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ChannelCard {
    /// The audio track's input: drop-down and meter.
    Input,
    /// The MIDI track's instrument (native device, SoundFont or the default sine).
    Instrument,
    /// A MIDI processor, by index in the MIDI-FX chain.
    MidiEffect(usize),
    /// External instrument, at the input of a MIDI channel.
    PluginInstrument(usize),
    InstrumentRack(u64),
    /// A built-in effect, by index in the track's chain.
    Effect(usize),
    /// A live CLAP/VST3 insert, by index in the track's `live_inserts`.
    Plugin(usize),
    Rack(usize),
}

/// The cards the CHANNEL tab shows for a track. Group buses have neither an
/// instrument nor an input; their chain starts with the first effect.
pub(super) fn channel_cards(track: &Track) -> Vec<ChannelCard> {
    let mut cards = Vec::new();
    match track.kind {
        TrackKind::Audio => cards.push(ChannelCard::Input),
        TrackKind::Midi => {
            cards.extend((0..track.midi_effects.len()).map(ChannelCard::MidiEffect));
            let instrument = Studio::instrument_rack(track)
                .map(|rack| ChannelCard::InstrumentRack(rack.uid))
                .or_else(|| {
                    track
                        .live_instrument_index()
                        .map(ChannelCard::PluginInstrument)
                })
                .unwrap_or(ChannelCard::Instrument);
            cards.push(instrument);
        }
        _ => {}
    }
    cards.extend(track.effect_slots().into_iter().map(|slot| match slot {
        TrackEffectSlot::Builtin(index) => ChannelCard::Effect(index),
        TrackEffectSlot::Plugin(index) => ChannelCard::Plugin(index),
        TrackEffectSlot::Rack(index) => ChannelCard::Rack(index),
    }));
    cards
}

/// Devices the user put on the channel (effects and plug-ins). The input and
/// the default instrument are part of every track and do not count.
fn channel_device_count(track: &Track) -> usize {
    channel_cards(track)
        .into_iter()
        .filter(|card| {
            matches!(
                card,
                ChannelCard::MidiEffect(_)
                    | ChannelCard::Effect(_)
                    | ChannelCard::Plugin(_)
                    | ChannelCard::PluginInstrument(_)
                    | ChannelCard::InstrumentRack(_)
                    | ChannelCard::Rack(_)
            )
        })
        .count()
}

pub(super) const CHANNEL_SCROLL_SOURCE: egui::scroll_area::ScrollSource =
    egui::scroll_area::ScrollSource {
        drag: false,
        ..egui::scroll_area::ScrollSource::ALL
    };

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ChannelEffectDrag {
    pub(super) track: u64,
    pub(super) effect: TrackEffectRef,
}

#[derive(Clone, Default)]
pub(super) struct ChannelStrip {
    effects: Vec<TrackEffectRef>,
    devices: Vec<StripDevice>,
    reveal: Option<StripDevice>,
    offset: f32,
    max_offset: f32,
    view_width: f32,
    /// Asked for by the keys beside the tabs, in the direction of the wheel.
    scroll_by: f32,
}

impl ChannelStrip {
    pub(super) fn id(track: u64) -> egui::Id {
        egui::Id::new(("channel_chain", track))
    }
}

fn fallback_open_id(track: u64) -> egui::Id {
    egui::Id::new(("channel_native_fallback", track))
}

/// A face is as wide as it needs to be to show its controls side by side.
fn instrument_box_width(bank: &str) -> f32 {
    match bank {
        daw_core::LDR3_BANK => 816.0,
        DRUM_RACK_BANK => 1096.0,
        daw_core::JUNE6_BANK => 864.0,
        SAMPLER_BANK => 1072.0,
        daw_core::TINES73_BANK => 816.0,
        // Its header holds the preset and automation keys.
        MULTISAMPLER_BANK => 790.0,
        _ if daw_core::native_device(bank).is_some()
            || daw_engine::NativeKind::from_bank(bank).is_some() =>
        {
            if bank == LNF1_INSTRUMENT_BANK {
                956.0
            } else {
                1040.0
            }
        }
        // The same, without automation.
        _ => 660.0,
    }
}

impl ChannelCard {
    pub(super) fn width(self, track: &Track) -> f32 {
        match self {
            Self::Input => 292.0,
            Self::Instrument => match &track.instrument {
                None => 300.0,
                Some(instrument) => instrument_box_width(&instrument.bank),
            },
            Self::MidiEffect(_) => MIDI_FX_BOX_WIDTH,
            Self::PluginInstrument(_) | Self::Plugin(_) => 424.0,
            Self::InstrumentRack(_) | Self::Rack(_) => 540.0,
            Self::Effect(index) => effect_box_width(track.effects[index].kind),
        }
    }

    pub(super) fn effect(self, track: &Track) -> Option<TrackEffectRef> {
        match self {
            Self::Effect(index) => Some(track.effect_ref(TrackEffectSlot::Builtin(index))),
            Self::Plugin(index) => Some(track.effect_ref(TrackEffectSlot::Plugin(index))),
            Self::Rack(index) => Some(track.effect_ref(TrackEffectSlot::Rack(index))),
            _ => None,
        }
    }
}

/// The signal's way from one box to the next.
fn signal_arrow(ui: &mut egui::Ui, height: f32, sign: &str) -> (Rect, egui::Response) {
    let (gap, response) = ui.allocate_exact_size(Vec2::new(18.0, height), Sense::hover());
    let middle = egui::Align2::CENTER_CENTER;
    ui.painter_at(gap)
        .text(gap.center(), middle, sign, eg_mono(12.0), EG_ASH);
    (gap, response)
}

/// Where a device can be dropped: the space before a box, or after the last.
pub(super) fn channel_gap(ui: &mut egui::Ui, height: f32, last: bool) -> Rect {
    let (gap, response) = signal_arrow(ui, height, if last { "+" } else { "→" });
    response.on_hover_text(if last {
        "drop at the end of the chain"
    } else {
        "drop before this device"
    });
    gap
}

pub(super) fn channel_move_target(
    ui: &egui::Ui,
    rect: Rect,
    track: u64,
    before: Option<TrackEffectRef>,
) -> Option<TrackEffectRef> {
    let payload = egui::DragAndDrop::payload::<ChannelEffectDrag>(ui.ctx())?;
    let released = library_drop_hit(ui, rect)?;
    if payload.track != track || Some(payload.effect) == before {
        return None;
    }
    ui.painter().rect_stroke(
        rect.shrink(1.0),
        2.0,
        Stroke::new(1.5_f32, EG_COBALT),
        egui::StrokeKind::Inside,
    );
    if released {
        egui::DragAndDrop::take_payload::<ChannelEffectDrag>(ui.ctx());
        return Some(payload.effect);
    }
    None
}

impl Studio {
    /// Keep the strip of `shown` open beside another chosen row.
    pub(super) fn hold_dashboard(&mut self, shown: Option<u64>) {
        if let Some(channel) = shown {
            self.arrange_drag.held_channel = self
                .selected_track
                .filter(|&row| row != channel)
                .map(|row| (row, channel));
        }
    }

    /// Only the open strip follows the last double-click. Editing, recording
    /// and keyboard commands still use the chosen Arrangement row.
    pub(super) fn displayed_channel(&self) -> Option<u64> {
        let selected = self.chain_owner();
        if self.detail == Detail::Channel
            && let Some((row, channel)) = self.arrange_drag.held_channel
            && selected == Some(row)
            && (channel == MASTER_CHANNEL_KEY
                || self.project.tracks.iter().any(|track| track.id == channel))
        {
            return Some(channel);
        }
        selected
    }

    pub(super) fn channel_panel(&mut self, ui: &mut egui::Ui) {
        if self.displayed_channel() == Some(MASTER_CHANNEL_KEY) {
            self.master_channel_panel(ui);
        } else {
            self.track_channel_panel(ui);
        }
    }

    fn can_group_devices(&self, ctx: &egui::Context, track_id: u64) -> bool {
        let (_, devices) = self.selected_devices(ctx);
        self.project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .is_some_and(track_accepts_native_rack_groups)
            && !devices.is_empty()
            && devices
                .iter()
                .all(|device| matches!(device, StripDevice::Insert(TrackEffectRef::Builtin(_))))
            && !self.audio_take_present()
            && !self.midi_take_present()
    }

    /// Keys for the strip, in the tab row so the boxes get the whole panel.
    pub(super) fn channel_strip_tools(&mut self, ui: &mut egui::Ui) {
        let channel = self.displayed_channel();
        let has_effects = channel
            .and_then(|owner| self.effect_chain(owner))
            .is_some_and(|effects| !effects.is_empty());
        if has_effects && let Some(reason) = self.insert_lock_reason() {
            ui.label(egui::RichText::new(reason).color(EG_AMBER));
        }
        let Some(track_id) = channel.filter(|&id| id != MASTER_CHANNEL_KEY) else {
            return;
        };
        let id = ChannelStrip::id(track_id);
        let Some(mut strip) = ui.data(|data| data.get_temp::<ChannelStrip>(id)) else {
            return;
        };
        for (label, title, body, direction, more) in [
            (
                "‹",
                "SCROLL LEFT",
                "show earlier devices. you can also scroll over the strip.",
                1.0,
                strip.offset > 0.0,
            ),
            (
                "›",
                "SCROLL RIGHT",
                "show later devices. you can also scroll over the strip.",
                -1.0,
                strip.offset + 1.0 < strip.max_offset,
            ),
        ] {
            if ui
                .add_enabled(more, egui::Button::new(label))
                .help(title, body)
                .clicked()
            {
                strip.scroll_by = direction * 0.75 * strip.view_width;
            }
        }
        ui.data_mut(|data| data.insert_temp(id, strip));
        if self.can_group_devices(ui.ctx(), track_id)
            && ui
                .button("group")
                .help("GROUP", "group the selected devices (ctrl+g).")
                .clicked()
        {
            self.group_selected_native_devices(ui.ctx(), track_id);
        }
        let can_create_rack = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .is_some_and(track_can_create_instrument_rack)
            && !self.audio_take_present()
            && !self.midi_take_present();
        if can_create_rack
            && ui
                .button("add instrument rack")
                .help(
                    "INSTRUMENT RACK",
                    "put the instrument in a rack, so you can layer others beside it.",
                )
                .clicked()
            && let Err(error) = self.create_channel_instrument_rack(track_id)
        {
            self.error = Some(error.into());
        }
    }

    fn track_channel_panel(&mut self, ui: &mut egui::Ui) {
        let Some((track_id, kind, cards, has_instrument, devices)) = self
            .displayed_channel()
            .and_then(|id| self.project.tracks.iter().find(|track| track.id == id))
            .map(|track| {
                let cards = channel_cards(track)
                    .into_iter()
                    .map(|card| {
                        let device = StripDevice::of(card, track);
                        let menu = device.map(|device| device.menu_info(track));
                        (card, card.effect(track), device, card.width(track), menu)
                    })
                    .collect::<Vec<_>>();
                (
                    track.id,
                    track.kind,
                    cards,
                    track.instrument.is_some(),
                    channel_device_count(track),
                )
            })
        else {
            ui.centered_and_justified(|ui| {
                ui.weak("select a track to see its channel.");
            });
            return;
        };
        if self.view == View::Arrangement
            && self
                .project
                .tracks
                .iter()
                .any(|track| track.id == track_id && track.frozen.is_some())
        {
            ui.label("frozen arrangement devices");
            if ui
                .button("unfreeze")
                .help(
                    "UNFREEZE",
                    "restore the original devices for arrangement playback.",
                )
                .clicked()
                && let Err(error) = self.change_frozen_track(track_id, false)
            {
                self.error = Some(error);
            }
            ui.data_mut(|data| data.remove::<ChannelStrip>(ChannelStrip::id(track_id)));
            return;
        }
        if self.can_group_devices(ui.ctx(), track_id)
            && !keys_taken(ui.ctx())
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::G))
        {
            self.group_selected_native_devices(ui.ctx(), track_id);
            return;
        }
        let strip_id = ChannelStrip::id(track_id);
        let ctx = ui.ctx().clone();
        let saved_strip = ctx.data(|data| data.get_temp::<ChannelStrip>(strip_id));
        let effects: Vec<_> = cards.iter().filter_map(|(_, effect, ..)| *effect).collect();
        let devices_shown: Vec<_> = cards
            .iter()
            .filter_map(|(_, _, device, ..)| *device)
            .collect();
        let added = saved_strip.as_ref().and_then(|old| {
            // An instrument can also come into view because the plug-in in
            // front of it was removed. Selecting it would hand it to the same
            // Delete key.
            let uncovered = old.devices.iter().any(|old| !devices_shown.contains(old));
            devices_shown.iter().copied().find(|device| {
                !old.devices.contains(device) && !(uncovered && *device == StripDevice::Instrument)
            })
        });
        let reveal = saved_strip.as_ref().and_then(|old| old.reveal).or(added);
        let mut strip = saved_strip.unwrap_or_default();
        strip.reveal = None;
        strip.effects = effects;
        strip.devices = devices_shown;
        // A device that was just added is selected, unless clips or automation
        // points have the Delete key.
        if let Some(device) = added
            && (self.edit_focus == EditFocus::Channel || self.edit_focus.is_device_of(track_id))
        {
            self.select_device(&ctx, track_id, device, &strip.effects, false);
        }
        let (_, selected) = self.selected_devices(&ctx);
        let lock = self.device_lock(track_id);
        let tracks = &self.project.tracks;
        let kept_face = tracks
            .iter()
            .any(|track| track.id == track_id && keeps_its_face(track));
        let mut picked = None;
        // A part inside a box that the pointer went for. It is the target
        // then, not the box around it.
        let mut part = None;
        let mut menu_row = None;
        let can_group = self.can_group_devices(&ctx, track_id);
        let mut removed = None;
        let scroll_by = std::mem::take(&mut strip.scroll_by);
        let offset = strip.offset;
        let recipe = RecipeTarget::Track(track_id);
        let show_recipe = self.recipe_panel_shown(recipe);
        let jump = self.mastering.jump_to_devices.take() == Some(true);
        let mut drop = None;
        let mut move_effect = None;
        let mut swap = false;
        let armed_instrument = self.library.hot_swap == Some(self.instrument_swap_target(track_id));
        let can_reorder = self.insert_lock_reason().is_none() && strip.effects.len() > 1;
        let mut whole = None;
        let scroll = device_strip(ui, |ui, height| {
            let view = ui.max_rect();
            let scroll = egui::ScrollArea::both()
                .id_salt(strip_id)
                .scroll_source(CHANNEL_SCROLL_SOURCE)
                .animated(ctx.style().animation_time > 0.0)
                .auto_shrink([false, false])
                .min_scrolled_height(0.0)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 0.0);
                    ui.horizontal_top(|ui| {
                        if show_recipe {
                            let size = Vec2::new(RECIPE_BOX_WIDTH, height);
                            device_box(ui, "recipe", size, None, |ui| {
                                self.mastering_recipe_panel(ui, recipe);
                            });
                        }
                        for (position, (card, effect, device, width, menu)) in
                            cards.into_iter().enumerate()
                        {
                            if effect.is_none() && position > 0 {
                                signal_arrow(ui, height, "→");
                            }
                            if effect.is_some() {
                                let gap = channel_gap(ui, height, false);
                                if let Some(item) = library_effect_drop_on(ui, gap) {
                                    drop = Some((effect, item));
                                }
                                if can_reorder
                                    && let Some(source) =
                                        channel_move_target(ui, gap, track_id, effect)
                                {
                                    move_effect = Some((source, effect));
                                }
                            }
                            let chosen = device.map(|device| selected.contains(&device));
                            let key = ("card", effect, effect.is_none().then_some(card));
                            let size = Vec2::new(width, height);
                            let (frame, name) =
                                device_box(ui, key, size, chosen, |ui| match card {
                                    ChannelCard::Instrument if kind == TrackKind::Midi => {
                                        self.instrument_header(
                                            ui,
                                            track_id,
                                            armed_instrument,
                                            &mut swap,
                                        );
                                        device_scroll(ui, "controls", |ui| {
                                            self.channel_instrument_card(
                                                ui,
                                                track_id,
                                                has_instrument,
                                            );
                                        });
                                        None
                                    }
                                    _ => self.draw_channel_card(
                                        ui,
                                        track_id,
                                        card,
                                        effect,
                                        has_instrument,
                                    ),
                                });
                            let rect = frame.rect;
                            part = part.or(DevicePart::press_of(&ctx, track_id));
                            if let Some(device) = device {
                                let lit = selected.contains(&device);
                                if let Some(click) = box_click(ui, &frame, name.as_ref())
                                    && (click == BoxClick::Face || !lit)
                                {
                                    picked = Some((device, click));
                                }
                                // A right-click highlights what its menu is
                                // about. The face of a kept synth opens none.
                                let on_name = name.as_ref().is_some_and(|n| n.secondary_clicked());
                                let kept = kept_face && device == StripDevice::Instrument;
                                let on_frame = frame.secondary_clicked()
                                    && (!kept || on_header_or_edge(&frame));
                                let opens = on_frame || on_name;
                                if !lit && opens {
                                    picked = Some((device, BoxClick::Control));
                                }
                                if let Some((kind, called, on)) = &menu {
                                    let rows = BoxMenuRows {
                                        kind,
                                        name: called,
                                        several: if lit { selected.len() } else { 1 },
                                        on: *on,
                                        can_group: lit && can_group,
                                        lock,
                                    };
                                    if let Some(row) = box_menu(&frame, name.as_ref(), opens, rows)
                                    {
                                        menu_row = Some((device, row));
                                    }
                                }
                                if device_close(ui, device, rect, lock) {
                                    removed = Some(device);
                                }
                            }
                            let mut show_card = (device.is_some() && reveal == device)
                                || (jump && position == 0)
                                || matches!(card, ChannelCard::MidiEffect(index)
                                    if self.take_midi_fx_reveal(track_id, index));
                            if let Some(effect) = effect {
                                let grip = Rect::from_min_size(
                                    rect.min + Vec2::new(5.0, 5.0),
                                    Vec2::new(GRIP_WIDTH - 2.0, 24.0),
                                );
                                if self.device_grip(
                                    ui,
                                    grip,
                                    track_id,
                                    effect,
                                    can_reorder,
                                    &strip,
                                    &mut move_effect,
                                ) {
                                    picked = device.map(|device| (device, BoxClick::Face));
                                    show_card = true;
                                }
                            }
                            if show_card {
                                ui.scroll_to_rect(rect, jump.then_some(egui::Align::Min));
                            }
                            if let ChannelCard::PluginInstrument(index) = card
                                && self.fallback_shown(&ctx, track_id, index)
                            {
                                let fallback = StripDevice::Instrument;
                                let chosen = selected.contains(&fallback);
                                let frame = self.native_fallback_box(
                                    ui,
                                    track_id,
                                    height,
                                    has_instrument.then_some(chosen),
                                );
                                part = part.or(DevicePart::press_of(&ctx, track_id));
                                if has_instrument && let Some(click) = box_click(ui, &frame, None) {
                                    picked = Some((fallback, click));
                                }
                                if has_instrument && device_close(ui, fallback, frame.rect, lock) {
                                    removed = Some(fallback);
                                }
                            }
                        }
                        let gap = channel_gap(ui, height, true);
                        if let Some(item) = library_effect_drop_on(ui, gap) {
                            drop = Some((None, item));
                        }
                        if can_reorder
                            && let Some(source) = channel_move_target(ui, gap, track_id, None)
                        {
                            move_effect = Some((source, None));
                        }
                        if devices == 0 {
                            let size = Vec2::new(200.0, height);
                            eg_drop_slot(ui, size, "drop an effect or synth here");
                        }
                        // Let a dragged card or Library item reach gaps beyond the view.
                        let dragging = egui::DragAndDrop::has_payload_of_type::<LibraryItem>(&ctx)
                            || egui::DragAndDrop::has_payload_of_type::<ChannelEffectDrag>(&ctx);
                        if dragging
                            && let Some(pointer) = ctx.pointer_hover_pos()
                            && let pointer = from_screen(ui, pointer)
                            && view.contains(pointer)
                        {
                            let speed = 600.0 * ui.input(|input| input.stable_dt.min(0.05));
                            let delta = if pointer.x < view.left() + 22.0 && offset > 0.0 {
                                speed
                            } else if pointer.x > view.right() - 22.0
                                && ui.min_rect().right() > view.right() + 1.0
                            {
                                -speed
                            } else {
                                0.0
                            };
                            if delta != 0.0 {
                                ui.scroll_with_delta_animation(
                                    Vec2::new(delta, 0.0),
                                    egui::style::ScrollAnimation::none(),
                                );
                            }
                        }
                    });
                    // Nested device scroll areas consume scroll requests as they finish.
                    // Give the arrow's request to the enclosing strip after drawing them.
                    if scroll_by != 0.0 {
                        ui.scroll_with_delta(Vec2::new(scroll_by, 0.0));
                    }
                });
            if drop.is_none() {
                whole = library_drop_on(ui, view, Some(kind));
            }
            scroll
        });
        if swap {
            self.toggle_instrument_swap(track_id);
        }
        strip.offset = scroll.state.offset.x;
        strip.view_width = scroll.inner_rect.width();
        strip.max_offset = (scroll.content_size.x - strip.view_width).max(0.0);
        if let Some((effect, before)) = move_effect
            && self.move_channel_effect(track_id, effect, before)
        {
            // The source is now elsewhere. Resolve its screen rectangle in the next frame.
            let moved = Some(StripDevice::Insert(effect));
            picked = moved.map(|device| (device, BoxClick::Face));
            strip.reveal = moved;
            ctx.request_repaint();
        }
        if let Some(part) = part {
            self.highlight_part(&ctx, track_id, part);
        } else if let Some(picked) = picked {
            self.click_device(&ctx, track_id, picked, &strip.effects);
        }
        ctx.data_mut(|data| data.insert_temp(strip_id, strip));
        if let Some(device) = removed {
            self.remove_devices(track_id, &[device]);
        }
        if let Some((device, row)) = menu_row {
            self.box_menu_action(&ctx, track_id, device, row);
        }
        if let Some((before, result)) = drop {
            match result {
                Ok(item) => self.apply_library_drop_at(
                    Some(track_id),
                    item,
                    DeviceInsertPosition::Effect(before),
                ),
                Err(message) => self.status = message.into(),
            }
        } else if let Some(item) = whole {
            self.apply_library_drop(Some(track_id), item);
        }
    }

    /// The handle that moves a device, by drag or with the arrow keys.
    /// Returns whether it was picked, so that its box is selected and shown.
    #[allow(clippy::too_many_arguments)]
    fn device_grip(
        &self,
        ui: &mut egui::Ui,
        rect: Rect,
        track: u64,
        effect: TrackEffectRef,
        can_reorder: bool,
        strip: &ChannelStrip,
        move_effect: &mut Option<(TrackEffectRef, Option<TrackEffectRef>)>,
    ) -> bool {
        let sense = if can_reorder {
            Sense::click_and_drag()
        } else {
            Sense::click()
        };
        let mut place = ui.new_child(
            egui::UiBuilder::new()
                .id(ui.id().with(("grip", effect)))
                .max_rect(rect),
        );
        let grip = place
            .put(rect, |ui: &mut egui::Ui| {
                let (rect, response) = ui.allocate_exact_size(rect.size(), sense);
                let ink = if response.hovered() || response.has_focus() {
                    EG_BONE
                } else {
                    EG_ASH
                };
                eg_glyph_icon(ui.painter(), rect.shrink(4.0), EgGlyph::Grip, ink);
                if response.has_focus() {
                    let ring = Stroke::new(1.0_f32, EG_COBALT);
                    ui.painter()
                        .rect_stroke(rect.shrink(1.0), 2.0, ring, egui::StrokeKind::Inside);
                }
                response
            })
            .help(
                "DEVICE POSITION",
                "drag to a gap, or focus this grip and use left and right to move the device.",
            );
        #[cfg(test)]
        {
            let shown = to_screen(ui, rect);
            ui.data_mut(|data| data.insert_temp(egui::Id::new(("grip", effect)), shown));
        }
        if grip.clicked() {
            focus_by_click(ui.ctx(), grip.id);
        }
        let picked = grip.clicked() || grip.gained_focus();
        if can_reorder {
            grip.dnd_set_drag_payload(ChannelEffectDrag { track, effect });
        }
        let arrow = ui.input(|input| {
            !input.key_pressed(egui::Key::Tab)
                && [
                    egui::Key::ArrowLeft,
                    egui::Key::ArrowRight,
                    egui::Key::ArrowUp,
                    egui::Key::ArrowDown,
                ]
                .into_iter()
                .any(|key| input.key_pressed(key))
        });
        if grip.has_focus() && arrow {
            // Keep focus on the grip even on the first key frame after a
            // click. Tab still traverses widgets.
            ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
            focus_by_keys(ui.ctx());
            let pressed = |key| ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key));
            let earlier = pressed(egui::Key::ArrowLeft);
            let later = pressed(egui::Key::ArrowRight);
            if can_reorder && let Some(at) = strip.effects.iter().position(|entry| *entry == effect)
            {
                if earlier && at > 0 {
                    *move_effect = Some((effect, Some(strip.effects[at - 1])));
                } else if later && at + 1 < strip.effects.len() {
                    *move_effect = Some((effect, strip.effects.get(at + 2).copied()));
                }
            }
        }
        picked
    }

    /// Swap, presets and automation of the track's own instrument.
    fn instrument_header(
        &mut self,
        ui: &mut egui::Ui,
        track_id: u64,
        armed: bool,
        swap: &mut bool,
    ) {
        let own = self
            .project
            .tracks
            .iter()
            .any(|track| track.id == track_id && track.instrument.is_some());
        device_header(ui, false, own, |ui| {
            ui.label(device_title("instrument"));
            ui.add_space(6.0);
            *swap = eg_key(
                ui,
                ("card-swap", track_id),
                Vec2::new(48.0, 22.0),
                "swap",
                armed,
                EgKeyStyle::Toggle,
            )
            .help(
                "HOT-SWAP",
                "replace this device in place: press swap, then click library sounds. each click is one undo step. press again to stop.",
            )
            .clicked();
            ui.add_space(6.0);
            self.instrument_tools(ui, track_id);
        });
    }

    /// Presets and automation of the track's own instrument, in one row.
    fn instrument_tools(&mut self, ui: &mut egui::Ui, track_id: u64) {
        let named = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .is_some_and(|track| track.instrument.is_some());
        let editing = !self.audio_take_active();
        if named
            && let Some(info) =
                self.preset_info(PresetTarget::Instrument { track: track_id }, editing)
            && let Some(action) = preset_row_ui(ui, &info)
        {
            self.apply_preset_action(action);
        }
        self.native_instrument_automation_menu(ui, track_id);
    }

    pub(super) fn move_channel_effect(
        &mut self,
        track_id: u64,
        effect: TrackEffectRef,
        before: Option<TrackEffectRef>,
    ) -> bool {
        if self.insert_lock_reason().is_some() || Some(effect) == before {
            return false;
        }
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            return false;
        };
        if self.view == View::Arrangement && track.frozen.is_some() {
            return false;
        }
        let mut order = track.resolved_device_chain();
        let Some(index) = order.effects.iter().position(|entry| *entry == effect) else {
            return false;
        };
        let destination = if let Some(before) = before {
            let Some(index) = order.effects.iter().position(|entry| *entry == before) else {
                return false;
            };
            index
        } else {
            order.effects.len()
        };
        if destination == index + 1 {
            return false;
        }
        order.effects.remove(index);
        order.insert_effect(effect, before);
        self.edit_project(|project| {
            if let Some(track) = project.track_mut(track_id) {
                track.device_chain = Some(order);
            }
        });
        if !self.playing && self.driver.is_some() {
            self.capture_live_plugin_states(Some(track_id));
            let _ = self.park_driver();
            self.start_monitor_driver();
        } else {
            self.restart_for_edit();
        }
        true
    }

    fn draw_channel_card(
        &mut self,
        ui: &mut egui::Ui,
        track_id: u64,
        card: ChannelCard,
        effect: Option<TrackEffectRef>,
        has_instrument: bool,
    ) -> Option<egui::Response> {
        match card {
            ChannelCard::Input => self.channel_input_card(ui, track_id),
            ChannelCard::MidiEffect(index) => self.draw_midi_fx_box(ui, track_id, index),
            ChannelCard::Instrument => self.channel_instrument_card(ui, track_id, has_instrument),
            ChannelCard::Plugin(index) | ChannelCard::PluginInstrument(index) => {
                return self.channel_plugin_card(ui, track_id, index);
            }
            ChannelCard::InstrumentRack(uid) => self.draw_native_rack_card(ui, track_id, uid),
            ChannelCard::Rack(_) => {
                if let Some(TrackEffectRef::Rack(uid)) = effect {
                    self.draw_native_rack_card(ui, track_id, uid);
                }
            }
            ChannelCard::Effect(index) => self.draw_effect_cards(ui, track_id, &[index], None),
        }
        None
    }

    /// Whether the track's own instrument plays because the plug-in can't.
    fn fallback_plays(&self, track_id: u64, index: usize) -> bool {
        self.project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.live_inserts.get(index))
            .is_none_or(|insert| {
                !insert.enabled
                    || self.plugin_manager.blocked_reason(&insert.bundle).is_some()
                    || self
                        .live_plugin_errors
                        .contains_key(&(track_id, insert.uid))
            })
    }

    /// Whether that instrument has a box: when it plays, or on request.
    pub(super) fn fallback_shown(&self, ctx: &egui::Context, track_id: u64, index: usize) -> bool {
        let open = ctx.data(|data| data.get_temp(fallback_open_id(track_id)));
        open.unwrap_or(false) || self.fallback_plays(track_id, index)
    }

    /// The box of that instrument, after the plug-in's own.
    fn native_fallback_box(
        &mut self,
        ui: &mut egui::Ui,
        track_id: u64,
        height: f32,
        // Whether it is selected, if it is more than the default sine.
        selected: Option<bool>,
    ) -> egui::Response {
        let width = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .map_or(0.0, |track| ChannelCard::Instrument.width(track));
        signal_arrow(ui, height, "/");
        let size = Vec2::new(width, height);
        let has_instrument = selected.is_some();
        let (frame, ()) = device_box(ui, "fallback", size, selected, |ui| {
            device_header(ui, false, has_instrument, |ui| {
                ui.label(device_title("fallback"));
                ui.add_space(6.0);
                self.instrument_tools(ui, track_id);
            });
            device_scroll(ui, "controls", |ui| {
                self.channel_instrument_card(ui, track_id, has_instrument);
            });
        });
        frame
    }

    fn channel_input_card(&mut self, ui: &mut egui::Ui, track_id: u64) {
        let input_meter = self.visible_input_meter();
        let elapsed = self
            .recorder
            .as_ref()
            .filter(|take| take.track_id == track_id)
            .map(|take| recording_elapsed(take.progress_frames, self.sample_rate));
        let mut armed = false;
        let mut monitored = false;
        let mut toggle_monitor = false;
        device_header(ui, false, false, |ui| {
            ui.label(device_title("INPUT"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(track) = self
                    .project
                    .tracks
                    .iter()
                    .find(|track| track.id == track_id && track.kind == TrackKind::Audio)
                {
                    armed = track.armed;
                    monitored = self.input_monitors.live(track);
                    toggle_monitor = input_monitor_key(
                        ui,
                        "channel-monitor",
                        track,
                        monitored,
                        Vec2::new(44.0, 22.0),
                    );
                }
            });
        });
        if toggle_monitor {
            self.toggle_input_monitor(track_id);
        }
        self.track_input_dropdown(ui, track_id);
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(match (armed, monitored) {
                (true, true) => "ARMED · LIVE",
                (true, false) => "ARMED · LIVE OFF",
                (false, true) => "LIVE · NOT ARMED",
                (false, false) => "arm to record · mon to hear",
            })
            .font(eg_mono(9.0))
            .color(if armed { RECORDING_RED } else { EG_ASH }),
        );
        ui.add_space(4.0);
        let width = ui.available_width();
        let (meter_rect, _) = ui.allocate_exact_size(Vec2::new(width, 18.0), Sense::hover());
        paint_input_meter(
            ui,
            meter_rect,
            track_id,
            input_meter.as_ref(),
            elapsed.as_deref(),
        );
    }

    fn channel_instrument_card(&mut self, ui: &mut egui::Ui, track_id: u64, has_instrument: bool) {
        if self.native_device_of(track_id).is_some() || self.native_kind(track_id).is_some() {
            // PNO-1, EPN-1, SYN-1, FM-1, DRUM RACK, SAMPLER, LNF-1.
            self.native_device_panel(ui);
        } else if has_instrument {
            // SoundFont preset.
            self.instrument_device_editor(ui);
        } else {
            // The fallback voice is a plain sine, so the card draws one: a
            // static picture of what plays, not an animation.
            let size = Vec2::new(ui.available_width(), 128.0);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 2.0, EG_VOID);
            painter.line_segment(
                [rect.left_center(), rect.right_center()],
                Stroke::new(1.0_f32, EG_LINE),
            );
            let points = (0..=96)
                .map(|step| {
                    let t = step as f32 / 96.0;
                    Pos2::new(
                        rect.left() + t * rect.width(),
                        rect.center().y - (t * std::f32::consts::TAU * 2.0).sin() * 40.0,
                    )
                })
                .collect();
            painter.add(egui::Shape::line(
                points,
                Stroke::new(2.0_f32, EG_BONE.gamma_multiply(0.85)),
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                eg_heading(ui, "SINE", eg_display(13.0), EG_PHOSPHOR);
                ui.label(
                    egui::RichText::new("default voice")
                        .font(eg_mono(9.0))
                        .color(EG_ASH),
                );
            });
            ui.label(
                egui::RichText::new("drag a synth here from the library to swap it.")
                    .font(eg_ui(11.0))
                    .color(EG_ASH),
            );
        }
    }

    /// Returns the plug-in's name, which takes clicks for its window.
    fn channel_plugin_card(
        &mut self,
        ui: &mut egui::Ui,
        track_id: u64,
        index: usize,
    ) -> Option<egui::Response> {
        let saved = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.live_inserts.get(index).cloned())?;
        let midi = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(Track::live_instrument_index)
            == Some(index);
        let editing = self.plugin_graph_editable();
        let failed = self
            .live_plugin_runtimes
            .values()
            .any(|runtime| runtime.serves(track_id, &saved) && runtime.failure.get().is_some());
        let can_run = self.plugin_manager.blocked_reason(&saved.bundle).is_none();
        let key_slot = plugin_key_slot(
            self.project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .expect("plugin card has a track"),
            index,
        );
        let key_choices: Vec<KeyChoice> = key_slot.map_or_else(Vec::new, |slot| {
            sidechain_choices(&self.project, track_id, slot)
        });
        let mut sidechain = saved.sidechain.clone();
        let mut key_changed = false;
        let mut action = None;
        let name = device_header(ui, !midi, true, |ui| {
            if !editing {
                ui.disable();
            }
            if eg_key(
                ui,
                ("plugin-power", track_id, index),
                Vec2::new(30.0, 22.0),
                "ON",
                saved.enabled,
                EgKeyStyle::Toggle,
            )
            .help(
                "POWER",
                "bypass or enable the plug-in. its settings are kept.",
            )
            .clicked()
            {
                action = Some("toggle");
            }
            let name = saved
                .bundle
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy();
            let name_width = (ui.available_width() - 40.0).max(0.0);
            let name_label = ui
                .add_sized(
                    Vec2::new(name_width, 22.0),
                    egui::Label::new(
                        egui::RichText::new(name.to_uppercase())
                            .font(eg_display(13.0))
                            .color(if saved.enabled { EG_PHOSPHOR } else { EG_SMOKE }),
                    )
                    .halign(egui::Align::Min)
                    .truncate()
                    .sense(Sense::click()),
                )
                .help(
                    "LIVE PLUG-IN",
                    format!(
                        "{}. double-click to open or close its window.",
                        if saved.class_id.is_empty() {
                            saved.bundle.display().to_string()
                        } else {
                            saved.class_id.clone()
                        }
                    ),
                );
            if name_label.double_clicked() && saved.enabled {
                action = Some("editor");
            }
            ui.label(
                egui::RichText::new(live_plugin_format(&saved.bundle).unwrap_or("PLUG-IN"))
                    .font(eg_mono(9.0))
                    .color(EG_ASH),
            );
            name_label
        });
        if midi && !self.fallback_plays(track_id, index) {
            let id = fallback_open_id(track_id);
            let mut open = ui.data(|data| data.get_temp::<bool>(id)).unwrap_or(false);
            if ui
                .toggle_value(&mut open, "native fallback instrument")
                .help(
                    "FALLBACK",
                    "show the track's own instrument, which plays when this plug-in can't.",
                )
                .changed()
            {
                ui.data_mut(|data| data.insert_temp(id, open));
            }
        }
        device_scroll(ui, "controls", |ui| {
            if !editing {
                ui.disable();
            }
            let target = PresetTarget::Plugin {
                track: track_id,
                index,
            };
            if let Some(info) = self.preset_info(target, editing)
                && let Some(preset_action) = preset_strip_ui(ui, &info)
            {
                self.apply_preset_action(preset_action);
            }
            ui.horizontal_wrapped(|ui| {
                if midi {
                    ui.label(
                        egui::RichText::new("INSTRUMENT")
                            .font(eg_mono(9.0))
                            .color(EG_ASH),
                    );
                }
                self.live_insert_status(ui, track_id, &saved, midi);
                if failed
                    && can_run
                    && ui
                        .button("reload")
                        .help(
                            "RELOAD",
                            "restart this isolated worker with its last saved state.",
                        )
                        .clicked()
                {
                    action = Some("reload");
                }
                ui.small(if saved.state.is_some() {
                    "saved state in project"
                } else {
                    "no saved state"
                });
            });
            self.plugin_editor_row(ui, track_id, index, saved.enabled);
            if !midi && key_slot.is_some() {
                key_changed |=
                    Studio::draw_plugin_key_row(ui, &key_choices, track_id, index, &mut sidechain);
            }
            self.plugin_param_section(ui, track_id, index, saved.enabled);
        });
        if key_changed {
            self.edit_project(|project| {
                if let Some(insert) = project
                    .track_mut(track_id)
                    .and_then(|t| t.live_inserts.get_mut(index))
                {
                    insert.sidechain = sidechain;
                }
            });
            self.restart_for_edit();
        }
        match action {
            Some("editor") => self.toggle_plugin_editor(track_id, index),
            Some("reload") => self.reload_plugin_bundle(&saved.bundle),
            Some("toggle") => self.toggle_plugin_power(track_id, index),
            _ => {}
        }
        Some(name)
    }

    /// Turn a plug-in off, or on again. What it sounds like is stored first,
    /// while it still runs.
    pub(super) fn toggle_plugin_power(&mut self, track_id: u64, index: usize) {
        let track = self.project.tracks.iter().find(|t| t.id == track_id);
        let insert = track.and_then(|track| track.live_inserts.get(index));
        let Some(on) = insert.map(|insert| insert.enabled) else {
            return;
        };
        if on {
            self.capture_live_plugin_states(Some(track_id));
        }
        self.edit_project(|project| {
            if let Some(insert) = project
                .track_mut(track_id)
                .and_then(|t| t.live_inserts.get_mut(index))
            {
                insert.enabled = !insert.enabled;
            }
        });
        self.restart_for_edit();
    }
}

#[cfg(test)]
#[path = "studio_channel_tests.rs"]
mod channel_tests;

#[cfg(test)]
#[path = "studio_ordered_channel_tests.rs"]
mod ordered_channel_tests;
