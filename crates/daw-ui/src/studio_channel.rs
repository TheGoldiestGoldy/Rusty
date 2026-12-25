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
    pub(super) effects: Vec<TrackEffectRef>,
    pub(super) selected: Option<TrackEffectRef>,
    max_offset: f32,
    pub(super) reveal: Option<TrackEffectRef>,
}

impl ChannelCard {
    pub(super) fn width(self, track: &Track) -> f32 {
        match self {
            Self::Input => 292.0,
            Self::Instrument if track.instrument.is_none() => EG_CARD_SIZE.x,
            Self::Instrument | Self::InstrumentRack(_) => 540.0,
            Self::MidiEffect(_) => 500.0,
            Self::PluginInstrument(_) => 424.0,
            Self::Effect(_) | Self::Plugin(_) | Self::Rack(_) => FX_CARD_WIDTH,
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

pub(super) fn channel_gap(ui: &mut egui::Ui, height: f32, last: bool) -> Rect {
    let (gap, response) = ui.allocate_exact_size(Vec2::new(22.0, height), Sense::hover());
    response.on_hover_text(if last {
        "drop at the end of the chain"
    } else {
        "drop before this device"
    });
    ui.painter_at(gap).text(
        gap.center_top() + Vec2::new(0.0, 10.0),
        egui::Align2::CENTER_CENTER,
        if last { "+" } else { "→" },
        eg_mono(12.0),
        EG_ASH,
    );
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
    pub(super) fn channel_panel(&mut self, ui: &mut egui::Ui) {
        if self.master_selected() {
            self.master_channel_panel(ui);
            return;
        }
        if self.editing_recipe_bus() {
            egui::ScrollArea::vertical()
                .id_salt(("bus-controls", self.selected_track))
                .animated(ui.style().animation_time > 0.0)
                .scroll_source(CHANNEL_SCROLL_SOURCE)
                .auto_shrink([false, false])
                .show(ui, |ui| self.track_channel_controls(ui, true));
        } else {
            self.track_channel_controls(ui, false);
        }
    }

    fn track_channel_controls(&mut self, ui: &mut egui::Ui, active_bus: bool) {
        let Some((track_id, kind, cards, has_instrument, devices)) = self
            .selected_track
            .and_then(|id| self.project.tracks.iter().find(|track| track.id == id))
            .map(|track| {
                let mut midi_fx_shown = false;
                let cards = channel_cards(track)
                    .into_iter()
                    .filter_map(|card| {
                        // The MIDI FX editor already covers the whole ordered MIDI chain.
                        if matches!(card, ChannelCard::MidiEffect(_))
                            && std::mem::replace(&mut midi_fx_shown, true)
                        {
                            return None;
                        }
                        Some((card, card.effect(track), card.width(track)))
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
            return;
        }
        self.mastering_recipe_panel(ui, RecipeTarget::Track(track_id));
        let can_group = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .is_some_and(track_accepts_native_rack_groups)
            && !RackCardSelection::read(ui.ctx(), track_id)
                .devices
                .is_empty()
            && !self.audio_take_present()
            && !self.midi_take_present();
        let group_shortcut = can_group
            && !ui.ctx().wants_keyboard_input()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::G));
        let can_create_rack = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .is_some_and(track_can_create_instrument_rack)
            && !self.audio_take_present()
            && !self.midi_take_present();
        let scroll_id = ui.make_persistent_id(egui::Id::new(("channel_chain", track_id)));
        let strip_id = scroll_id.with("strip");
        let ctx = ui.ctx().clone();
        let saved_strip = ctx.data_mut(|data| data.get_temp::<ChannelStrip>(strip_id));
        let effects: Vec<_> = cards.iter().filter_map(|(_, effect, _)| *effect).collect();
        let reveal = saved_strip.as_ref().and_then(|old| {
            old.reveal.or_else(|| {
                effects
                    .iter()
                    .copied()
                    .find(|effect| !old.effects.contains(effect))
            })
        });
        let mut strip = saved_strip.unwrap_or_default();
        strip.reveal = None;
        strip.selected = reveal
            .or(strip.selected)
            .filter(|effect| effects.contains(effect));
        strip.effects = effects;
        let offset =
            egui::scroll_area::State::load(&ctx, scroll_id).map_or(0.0, |state| state.offset.x);
        let mut scroll_by = 0.0;
        let mut group = group_shortcut;
        let mut create_rack = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(offset > 0.0, egui::Button::new("‹"))
                .help(
                    "SCROLL LEFT",
                    "show earlier devices. you can also scroll over the chain.",
                )
                .clicked()
            {
                scroll_by = 0.75 * ui.clip_rect().width();
            }
            if ui
                .add_enabled(offset + 1.0 < strip.max_offset, egui::Button::new("›"))
                .help(
                    "SCROLL RIGHT",
                    "show later devices. you can also scroll over the chain.",
                )
                .clicked()
            {
                scroll_by = -0.75 * ui.clip_rect().width();
            }
            if can_group
                && ui
                    .button("group")
                    .on_hover_text("group the selected devices (ctrl+g)")
                    .clicked()
            {
                group = true;
            }
            if can_create_rack && ui.button("add instrument rack").clicked() {
                create_rack = true;
            }
        });
        if group {
            self.group_selected_native_devices(ui.ctx(), track_id);
            return;
        }
        if create_rack {
            if let Err(error) = self.create_channel_instrument_rack(track_id) {
                self.error = Some(error.into());
            }
            return;
        }
        let zone = ui.available_rect_before_wrap().intersect(ui.clip_rect());
        let mut drop = None;
        let mut move_effect = None;
        let mut swap = None;
        let armed_effect = self.armed_effect(track_id);
        let armed_instrument = self.library.hot_swap == Some(self.instrument_swap_target(track_id));
        let can_reorder = self.insert_lock_reason().is_none() && strip.effects.len() > 1;
        let scroll = egui::ScrollArea::horizontal()
            .id_salt(("channel_chain", track_id))
            .scroll_source(CHANNEL_SCROLL_SOURCE)
            .animated(ctx.style().animation_time > 0.0)
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .show(ui, |ui| {
                let min_height = if active_bus { FX_CARD_HEIGHT + 32.0 } else { 0.0 };
                let height = ui.available_height().max(min_height);
                if scroll_by != 0.0 {
                    ui.scroll_with_delta(Vec2::new(scroll_by, 0.0));
                }
                ui.horizontal_top(|ui| {
                    for (card_index, (card, effect, width)) in cards.into_iter().enumerate() {
                        if effect.is_some() {
                            let gap = channel_gap(ui, height, false);
                            if let Some(item) = library_effect_drop_on(ui, gap) {
                                drop = Some((effect, item));
                            }
                            if can_reorder && let Some(source) = channel_move_target(ui, gap, track_id, effect) {
                                move_effect = Some((source, effect));
                            }
                        }
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
                        let mut column = ui.new_child(egui::UiBuilder::new()
                            .id(scroll_id.with(("card", effect, effect.is_none().then_some(card))))
                            .max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)));
                        column.set_clip_rect(ui.clip_rect().intersect(rect));
                        let mut show_card = effect.is_some() && reveal == effect;
                        if let Some(effect) = effect {
                            let grip = column.add_sized(Vec2::new(26.0, 24.0), egui::Button::new("↔")
                                .selected(strip.selected == Some(effect))
                                .sense(if can_reorder { Sense::click_and_drag() } else { Sense::click() }))
                                .help("DEVICE POSITION", "drag to a gap, or focus this grip and use left and right to move the device.");
                            if grip.clicked() {
                                grip.request_focus();
                            }
                            if grip.clicked() || grip.gained_focus() {
                                self.focus_detail();
                                strip.selected = Some(effect);
                                show_card = true;
                            }
                            if can_reorder {
                                grip.dnd_set_drag_payload(ChannelEffectDrag { track: track_id, effect });
                            }
                            if grip.has_focus() && ui.input(|input| {
                                !input.key_pressed(egui::Key::Tab) && [
                                    egui::Key::ArrowLeft, egui::Key::ArrowRight,
                                    egui::Key::ArrowUp, egui::Key::ArrowDown,
                                ].into_iter().any(|key| input.key_pressed(key))
                            }) {
                                // Keep focus on the grip even on the first key
                                // frame after a click. Tab still traverses widgets.
                                ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                                let earlier = ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft));
                                let later = ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight));
                                if can_reorder && let Some(at) = strip.effects.iter().position(|entry| *entry == effect) {
                                    if earlier && at > 0 {
                                        move_effect = Some((effect, Some(strip.effects[at - 1])));
                                    } else if later && at + 1 < strip.effects.len() {
                                        move_effect = Some((effect, strip.effects.get(at + 2).copied()));
                                    }
                                }
                            }
                        } else {
                            column.allocate_space(Vec2::new(26.0, 24.0));
                        }
                        let armed = match (card, effect) {
                            (ChannelCard::Effect(_), Some(TrackEffectRef::Builtin(uid))) => Some(armed_effect == Some(uid)),
                            (ChannelCard::Instrument, _) if kind == TrackKind::Midi => Some(armed_instrument),
                            _ => None,
                        };
                        if let Some(armed) = armed {
                            let key = Rect::from_min_size(rect.min + Vec2::new(32.0, 0.0), Vec2::new(48.0, 24.0));
                            if column.put(key, |ui: &mut egui::Ui| eg_key(ui, ("card-swap", card_index), key.size(),
                                "swap", armed, EgKeyStyle::Toggle)).help("HOT-SWAP",
                                "replace this device in place: press swap, then click library sounds. each click is one undo step. press again to stop.").clicked()
                            {
                                swap = Some(effect);
                            }
                        }
                        if show_card {
                            ui.scroll_to_rect(rect, None);
                        }
                        // A longer face can scroll inside its own column. Horizontal trackpad
                        // input belongs to the outer chain unless this face itself overflows.
                        column.style_mut().always_scroll_the_only_direction = false;
                        let available = column.available_size().max(Vec2::ZERO);
                        egui::ScrollArea::both()
                            .id_salt("controls")
                            .max_width(available.x)
                            .max_height(available.y)
                            .min_scrolled_width(0.0)
                            .min_scrolled_height(0.0)
                            .scroll_source(CHANNEL_SCROLL_SOURCE)
                            .auto_shrink([false, false])
                            .show(&mut column, |ui| {
                                if matches!(card, ChannelCard::Plugin(_) | ChannelCard::Rack(_)) {
                                    // Only the host frame is fixed. Keep the whole rack or plug-in
                                    // editor reachable without resizing its external window.
                                    fx_host_card(ui, |ui| self.draw_channel_card(ui, track_id, card, effect, has_instrument));
                                } else {
                                    self.draw_channel_card(ui, track_id, card, effect, has_instrument);
                                }
                            });
                    }
                    let gap = channel_gap(ui, height, true);
                    if let Some(item) = library_effect_drop_on(ui, gap) {
                        drop = Some((None, item));
                    }
                    if can_reorder && let Some(source) = channel_move_target(ui, gap, track_id, None) {
                        move_effect = Some((source, None));
                    }
                    if devices == 0 {
                        eg_drop_slot(ui, "drop an effect or synth here");
                    }
                    // Let a dragged card or Library item reach gaps beyond the viewport.
                    let clip = ui.clip_rect().intersect(zone);
                    if (egui::DragAndDrop::has_payload_of_type::<LibraryItem>(&ctx)
                        || egui::DragAndDrop::has_payload_of_type::<ChannelEffectDrag>(&ctx))
                        && let Some(pointer) = ui.input(|input| input.pointer.hover_pos())
                        && clip.contains(pointer)
                    {
                        let speed = 600.0 * ui.input(|input| input.stable_dt.min(0.05));
                        let delta = if pointer.x < clip.left() + 22.0 && offset > 0.0 {
                            speed
                        } else if pointer.x > clip.right() - 22.0
                            && ui.min_rect().right() > clip.right() + 1.0 {
                            -speed
                        } else { 0.0 };
                        if delta != 0.0 {
                            ui.scroll_with_delta_animation(Vec2::new(delta, 0.0), egui::style::ScrollAnimation::none());
                        }
                    }
                });
            });
        match swap {
            Some(Some(TrackEffectRef::Builtin(uid))) => self.toggle_effect_swap(track_id, uid),
            Some(None) => self.toggle_instrument_swap(track_id),
            _ => {}
        }
        strip.max_offset = (scroll.content_size.x - scroll.inner_rect.width()).max(0.0);
        if let Some((effect, before)) = move_effect
            && self.move_channel_effect(track_id, effect, before)
        {
            // The source is now elsewhere. Resolve its screen rectangle in the next frame.
            strip.selected = Some(effect);
            strip.reveal = Some(effect);
            ctx.request_repaint();
        }
        ctx.data_mut(|data| data.insert_temp(strip_id, strip));
        if let Some((before, result)) = drop {
            match result {
                Ok(item) => self.apply_library_drop_at(
                    Some(track_id),
                    item,
                    DeviceInsertPosition::Effect(before),
                ),
                Err(message) => self.status = message.into(),
            }
        } else if let Some(item) = library_drop_on(ui, zone, Some(kind)) {
            self.apply_library_drop(Some(track_id), item);
        }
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
    ) {
        match card {
            ChannelCard::Input => self.channel_input_card(ui, track_id),
            ChannelCard::MidiEffect(_) => self.draw_midi_fx_chain(ui, ui.available_height()),
            ChannelCard::Instrument => self.channel_instrument_card(ui, track_id, has_instrument),
            ChannelCard::Plugin(index) => self.channel_plugin_card(ui, track_id, index),
            ChannelCard::InstrumentRack(uid) => self.draw_native_rack_card(ui, track_id, uid),
            ChannelCard::PluginInstrument(index) => {
                self.channel_plugin_card(ui, track_id, index);
                let native_active = self
                    .project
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
                    });
                if native_active {
                    self.channel_instrument_card(ui, track_id, has_instrument);
                } else {
                    egui::CollapsingHeader::new("native fallback instrument")
                        .id_salt(("channel_native_fallback", track_id))
                        .show(ui, |ui| {
                            self.channel_instrument_card(ui, track_id, has_instrument);
                        });
                }
            }
            ChannelCard::Rack(_) => {
                if let Some(TrackEffectRef::Rack(uid)) = effect {
                    self.draw_native_rack_card(ui, track_id, uid);
                }
            }
            ChannelCard::Effect(index) => self.draw_effect_cards(ui, track_id, &[index], true),
        }
    }

    fn channel_input_card(&mut self, ui: &mut egui::Ui, track_id: u64) {
        let input_meter = self.visible_input_meter();
        let elapsed = self
            .recorder
            .as_ref()
            .filter(|take| take.track_id == track_id)
            .map(|take| recording_elapsed(take.progress_frames, self.sample_rate));
        eg_panel_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                eg_heading(ui, "INPUT", eg_display(13.0), EG_PHOSPHOR);
                self.track_input_dropdown(ui, track_id);
                let mut toggle_monitor = false;
                let mut armed = false;
                let mut monitored = false;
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
                        Vec2::new(36.0, 20.0),
                    );
                }
                if toggle_monitor {
                    self.toggle_input_monitor(track_id);
                }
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
            });
            let (meter_rect, _) = ui.allocate_exact_size(Vec2::new(180.0, 18.0), Sense::hover());
            paint_input_meter(
                ui,
                meter_rect,
                track_id,
                input_meter.as_ref(),
                elapsed.as_deref(),
            );
        });
    }

    fn channel_instrument_card(&mut self, ui: &mut egui::Ui, track_id: u64, has_instrument: bool) {
        if self
            .project
            .tracks
            .iter()
            .any(|track| track.id == track_id && track.instrument.is_some())
        {
            let editing = !self.audio_take_present() && !self.midi_take_present();
            if let Some(info) =
                self.preset_info(PresetTarget::Instrument { track: track_id }, editing)
                && let Some(action) = preset_strip_ui(ui, &info)
            {
                self.apply_preset_action(action);
            }
            ui.add_space(2.0);
        }
        if self.native_device_of(track_id).is_some() || self.native_kind(track_id).is_some() {
            // PNO-1, EPN-1, SYN-1, FM-1, DRUM RACK, SAMPLER, LNF-1.
            self.native_device_panel(ui);
        } else if has_instrument {
            // SoundFont preset.
            egui::ScrollArea::both()
                .id_salt(("channel_soundfont", track_id))
                .auto_shrink([false, false])
                .show(ui, |ui| self.instrument_device_editor(ui));
        } else {
            // The fallback voice is a plain sine, so the card draws one: a
            // static picture of what plays, not an animation.
            eg_panel_frame().show(ui, |ui| {
                // Same box as the drop socket below it: the frame adds its
                // 8 px margin and 1 px stroke on each side.
                let inner = EG_CARD_SIZE - Vec2::splat(2.0 * (EG_GRID + 1.0));
                ui.set_width(inner.x.min(ui.available_width()));
                ui.set_height(inner.y);
                ui.horizontal_centered(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(56.0, 28.0), Sense::hover());
                    let painter = ui.painter_at(rect);
                    painter.line_segment(
                        [rect.left_center(), rect.right_center()],
                        Stroke::new(1.0_f32, EG_LINE),
                    );
                    let points = (0..=48)
                        .map(|step| {
                            let t = step as f32 / 48.0;
                            Pos2::new(
                                rect.left() + t * rect.width(),
                                rect.center().y - (t * std::f32::consts::TAU * 2.0).sin() * 9.0,
                            )
                        })
                        .collect();
                    painter.add(egui::Shape::line(
                        points,
                        Stroke::new(1.0_f32, EG_BONE.gamma_multiply(0.85)),
                    ));
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            eg_heading(ui, "SINE", eg_display(13.0), EG_PHOSPHOR);
                            ui.label(
                                egui::RichText::new("default voice")
                                    .font(eg_mono(9.0))
                                    .color(EG_ASH),
                            );
                        });
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(
                                    "drag a synth here from the library to swap it.",
                                )
                                .font(eg_ui(11.0))
                                .color(EG_ASH),
                            )
                            .truncate(),
                        );
                    });
                });
            });
        }
    }

    fn channel_plugin_card(&mut self, ui: &mut egui::Ui, track_id: u64, index: usize) {
        let Some(saved) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.live_inserts.get(index).cloned())
        else {
            return;
        };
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
        eg_panel_frame().show(ui, |ui| {
            ui.set_max_width(420.0);
            if !editing {
                ui.disable();
            }
            ui.horizontal(|ui| {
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
                let name_width = (ui.available_width() - 100.0).max(0.0);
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
                if ui
                    .button("remove")
                    .help("REMOVE", "remove the plug-in from this track.")
                    .clicked()
                {
                    action = Some("remove");
                }
            });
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
            Some("toggle") => {
                if saved.enabled {
                    self.capture_live_plugin_states(Some(track_id));
                }
                let found = self
                    .project
                    .tracks
                    .iter()
                    .find(|track| track.id == track_id)
                    .is_some_and(|track| track.live_inserts.get(index).is_some());
                if found {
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
            Some("remove") => {
                self.capture_live_plugin_states(Some(track_id));
                if self.project.tracks.iter().any(|track| track.id == track_id) {
                    self.edit_project(|project| {
                        if let Some(track) = project.track_mut(track_id) {
                            track.remove_live_insert(index);
                        }
                    });
                    self.live_plugin_errors
                        .retain(|(track, _), _| *track != track_id);
                    self.status = "plug-in removed".into();
                    self.restart_for_edit();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "studio_channel_tests.rs"]
mod channel_tests;

#[cfg(test)]
#[path = "studio_ordered_channel_tests.rs"]
mod ordered_channel_tests;
