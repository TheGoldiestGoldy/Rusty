// SPDX-License-Identifier: GPL-3.0-or-later
// The bottom panel's CHANNEL tab (maturity 6, item 2): only what is on the
// selected track, in signal order. The instrument (MIDI) or input (audio)
// comes first, followed by the effects. Library drops can target any gap.

/// One device card in the CHANNEL tab, in signal order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ChannelCard {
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
fn channel_cards(track: &Track) -> Vec<ChannelCard> {
    let mut cards = Vec::new();
    match track.kind {
        TrackKind::Audio => cards.push(ChannelCard::Input),
        TrackKind::Midi => {
            cards.extend((0..track.midi_effects.len()).map(ChannelCard::MidiEffect));
            let instrument = Studio::instrument_rack(track)
                .map(|rack| ChannelCard::InstrumentRack(rack.uid))
                .or_else(|| track.live_instrument_index().map(ChannelCard::PluginInstrument))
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
        .filter(|card| matches!(card, ChannelCard::MidiEffect(_) | ChannelCard::Effect(_) | ChannelCard::Plugin(_) | ChannelCard::PluginInstrument(_) | ChannelCard::InstrumentRack(_) | ChannelCard::Rack(_)))
        .count()
}

const CHANNEL_SCROLL_SOURCE: egui::scroll_area::ScrollSource = egui::scroll_area::ScrollSource {
    drag: false,
    ..egui::scroll_area::ScrollSource::ALL
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct ChannelEffectDrag {
    track: u64,
    effect: TrackEffectRef,
}

#[derive(Clone, Default)]
struct ChannelStrip {
    effects: Vec<TrackEffectRef>,
    selected: Option<TrackEffectRef>,
    max_offset: f32,
    reveal: Option<TrackEffectRef>,
}

impl ChannelCard {
    fn width(self, track: &Track) -> f32 {
        match self {
            Self::Input => 292.0,
            Self::Instrument if track.instrument.is_none() => EG_CARD_SIZE.x,
            Self::Instrument | Self::InstrumentRack(_) => 540.0,
            Self::MidiEffect(_) => 500.0,
            Self::PluginInstrument(_) => 424.0,
            Self::Effect(_) | Self::Plugin(_) | Self::Rack(_) => FX_CARD_WIDTH,
        }
    }

    fn effect(self, track: &Track) -> Option<TrackEffectRef> {
        match self {
            Self::Effect(index) => Some(track.effect_ref(TrackEffectSlot::Builtin(index))),
            Self::Plugin(index) => Some(track.effect_ref(TrackEffectSlot::Plugin(index))),
            Self::Rack(index) => Some(track.effect_ref(TrackEffectSlot::Rack(index))),
            _ => None,
        }
    }
}

fn channel_gap(ui: &mut egui::Ui, height: f32, last: bool) -> Rect {
    let (gap, response) = ui.allocate_exact_size(Vec2::new(22.0, height), Sense::hover());
    response.on_hover_text(if last { "drop at the end of the chain" } else { "drop before this device" });
    ui.painter_at(gap).text(
        gap.center_top() + Vec2::new(0.0, 10.0),
        egui::Align2::CENTER_CENTER,
        if last { "+" } else { "→" },
        eg_mono(12.0),
        EG_ASH,
    );
    gap
}

fn channel_move_target(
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
    ui.painter().rect_stroke(rect.shrink(1.0), 2.0, Stroke::new(1.5_f32, EG_COBALT), egui::StrokeKind::Inside);
    if released {
        egui::DragAndDrop::take_payload::<ChannelEffectDrag>(ui.ctx());
        return Some(payload.effect);
    }
    None
}

impl Studio {
    fn channel_panel(&mut self, ui: &mut egui::Ui) {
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
                let cards = channel_cards(track).into_iter().filter_map(|card| {
                    // The MIDI FX editor already covers the whole ordered MIDI chain.
                    if matches!(card, ChannelCard::MidiEffect(_)) && std::mem::replace(&mut midi_fx_shown, true) {
                        return None;
                    }
                    Some((card, card.effect(track), card.width(track)))
                }).collect::<Vec<_>>();
                (track.id, track.kind, cards, track.instrument.is_some(), channel_device_count(track))
            })
        else {
            ui.centered_and_justified(|ui| {
                ui.weak("select a track to see its channel.");
            });
            return;
        };
        if self.view == View::Arrangement && self.project.tracks.iter().any(|track| track.id == track_id && track.frozen.is_some()) {
            ui.label("frozen arrangement devices");
            if ui.button("unfreeze").help("UNFREEZE", "restore the original devices for arrangement playback.").clicked()
                && let Err(error) = self.change_frozen_track(track_id, false)
            {
                self.error = Some(error);
            }
            return;
        }
        self.mastering_recipe_panel(ui, RecipeTarget::Track(track_id));
        let can_group = self.project.tracks.iter().find(|track| track.id == track_id)
            .is_some_and(track_accepts_native_rack_groups)
            && !RackCardSelection::read(ui.ctx(), track_id).devices.is_empty()
            && self.recorder.is_none() && self.midi_take.is_none();
        let group_shortcut = can_group && !ui.ctx().wants_keyboard_input()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::G));
        let can_create_rack = self.project.tracks.iter().find(|track| track.id == track_id)
            .is_some_and(track_can_create_instrument_rack)
            && self.recorder.is_none() && self.midi_take.is_none();
        let scroll_id = ui.make_persistent_id(egui::Id::new(("channel_chain", track_id)));
        let strip_id = scroll_id.with("strip");
        let ctx = ui.ctx().clone();
        let saved_strip = ctx.data_mut(|data| data.get_temp::<ChannelStrip>(strip_id));
        let effects: Vec<_> = cards.iter().filter_map(|(_, effect, _)| *effect).collect();
        let reveal = saved_strip.as_ref().and_then(|old| {
            old.reveal.or_else(|| effects.iter().copied().find(|effect| !old.effects.contains(effect)))
        });
        let mut strip = saved_strip.unwrap_or_default();
        strip.reveal = None;
        strip.selected = reveal.or(strip.selected).filter(|effect| effects.contains(effect));
        strip.effects = effects;
        let offset = egui::scroll_area::State::load(&ctx, scroll_id).map_or(0.0, |state| state.offset.x);
        let mut scroll_by = 0.0;
        let mut group = group_shortcut;
        let mut create_rack = false;
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(offset > 0.0, egui::Button::new("‹"))
                .help("SCROLL LEFT", "show earlier devices. you can also scroll over the chain.").clicked()
            {
                scroll_by = 0.75 * ui.clip_rect().width();
            }
            if ui.add_enabled(offset + 1.0 < strip.max_offset, egui::Button::new("›"))
                .help("SCROLL RIGHT", "show later devices. you can also scroll over the chain.").clicked()
            {
                scroll_by = -0.75 * ui.clip_rect().width();
            }
            if can_group && ui.button("group").on_hover_text("group the selected devices (ctrl+g)").clicked() {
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
                Ok(item) => self.apply_library_drop_at(Some(track_id), item, DeviceInsertPosition::Effect(before)),
                Err(message) => self.status = message.into(),
            }
        } else if let Some(item) = library_drop_on(ui, zone, Some(kind)) {
            self.apply_library_drop(Some(track_id), item);
        }
    }

    fn move_channel_effect(&mut self, track_id: u64, effect: TrackEffectRef, before: Option<TrackEffectRef>) -> bool {
        if self.insert_lock_reason().is_some() || Some(effect) == before {
            return false;
        }
        let Some(track) = self.project.track_mut(track_id) else { return false };
        if self.view == View::Arrangement && track.frozen.is_some() {
            return false;
        }
        let mut order = track.resolved_device_chain();
        let Some(index) = order.effects.iter().position(|entry| *entry == effect) else { return false };
        let destination = if let Some(before) = before {
            let Some(index) = order.effects.iter().position(|entry| *entry == before) else { return false };
            index
        } else {
            order.effects.len()
        };
        if destination == index + 1 {
            return false;
        }
        order.effects.remove(index);
        order.insert_effect(effect, before);
        track.device_chain = Some(order);
        self.dirty = true;
        if !self.playing && self.driver.is_some() {
            self.capture_live_plugin_states(Some(track_id));
            let _ = self.park_driver();
            self.start_monitor_driver();
        } else {
            self.restart_for_edit();
        }
        true
    }

    fn draw_channel_card(&mut self, ui: &mut egui::Ui, track_id: u64, card: ChannelCard, effect: Option<TrackEffectRef>, has_instrument: bool) {
        match card {
            ChannelCard::Input => self.channel_input_card(ui, track_id),
            ChannelCard::MidiEffect(_) => self.draw_midi_fx_chain(ui, ui.available_height()),
            ChannelCard::Instrument => self.channel_instrument_card(ui, track_id, has_instrument),
            ChannelCard::Plugin(index) => self.channel_plugin_card(ui, track_id, index),
            ChannelCard::InstrumentRack(uid) => self.draw_native_rack_card(ui, track_id, uid),
            ChannelCard::PluginInstrument(index) => {
                self.channel_plugin_card(ui, track_id, index);
                let native_active = self.project.tracks.iter().find(|track| track.id == track_id)
                    .and_then(|track| track.live_inserts.get(index)).is_none_or(|insert| {
                        !insert.enabled || self.plugin_manager.blocked_reason(&insert.bundle).is_some()
                            || self.live_plugin_errors.contains_key(&(track_id, index))
                    });
                if native_active {
                    self.channel_instrument_card(ui, track_id, has_instrument);
                } else {
                    egui::CollapsingHeader::new("native fallback instrument")
                        .id_salt(("channel_native_fallback", track_id)).show(ui, |ui| {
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
                if let Some(track) = self.project.tracks.iter()
                    .find(|track| track.id == track_id && track.kind == TrackKind::Audio)
                {
                    armed = track.armed;
                    monitored = self.input_monitors.live(track);
                    toggle_monitor = input_monitor_key(
                        ui, "channel-monitor", track, monitored, Vec2::new(34.0, 20.0));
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
            let (meter_rect, _) =
                ui.allocate_exact_size(Vec2::new(180.0, 18.0), Sense::hover());
            paint_input_meter(ui, meter_rect, track_id, input_meter.as_ref(), elapsed.as_deref());
        });
    }

    fn channel_instrument_card(&mut self, ui: &mut egui::Ui, track_id: u64, has_instrument: bool) {
        if self
            .project
            .tracks
            .iter()
            .any(|track| track.id == track_id && track.instrument.is_some())
        {
            let editing = self.recorder.is_none() && self.midi_take.is_none();
            if let Some(info) = self.preset_info(PresetTarget::Instrument { track: track_id }, editing)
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
                    painter.line_segment([rect.left_center(), rect.right_center()], Stroke::new(1.0_f32, EG_LINE));
                    let points = (0..=48)
                        .map(|step| {
                            let t = step as f32 / 48.0;
                            Pos2::new(rect.left() + t * rect.width(), rect.center().y - (t * std::f32::consts::TAU * 2.0).sin() * 9.0)
                        })
                        .collect();
                    painter.add(egui::Shape::line(points, Stroke::new(1.0_f32, EG_BONE.gamma_multiply(0.85))));
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            eg_heading(ui, "SINE", eg_display(13.0), EG_PHOSPHOR);
                            ui.label(egui::RichText::new("default voice").font(eg_mono(9.0)).color(EG_ASH));
                        });
                        ui.add(egui::Label::new(egui::RichText::new("drag a synth here from the library to swap it.")
                            .font(eg_ui(11.0)).color(EG_ASH)).truncate());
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
        let midi = self.project.tracks.iter().find(|track| track.id == track_id)
            .and_then(Track::live_instrument_index) == Some(index);
        let editing = self.plugin_graph_editable();
        let failed = self.live_plugin_runtimes.values().any(|runtime| {
            runtime.track == track_id && runtime.slot == index && runtime.failure.get().is_some()
        });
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
                .help("POWER", "bypass or enable the plug-in. its settings are kept.")
                .clicked()
                {
                    action = Some("toggle");
                }
                let name = saved.bundle.file_stem().unwrap_or_default().to_string_lossy();
                let name_width = (ui.available_width() - 100.0).max(0.0);
                let name_label = ui
                    .add_sized(
                        Vec2::new(name_width, 22.0),
                        egui::Label::new(
                            egui::RichText::new(name.to_uppercase())
                                .font(eg_display(13.0))
                                .color(if saved.enabled { EG_PHOSPHOR } else { EG_SMOKE }),
                        )
                        .halign(egui::Align::Min).truncate().sense(Sense::click()),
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
                ui.label(egui::RichText::new(live_plugin_format(&saved.bundle).unwrap_or("PLUG-IN"))
                    .font(eg_mono(9.0)).color(EG_ASH));
                if ui
                    .button("remove")
                    .help("REMOVE", "remove the plug-in from this track.")
                    .clicked()
                {
                    action = Some("remove");
                }
            });
            let target = PresetTarget::Plugin { track: track_id, index };
            if let Some(info) = self.preset_info(target, editing)
                && let Some(preset_action) = preset_strip_ui(ui, &info)
            {
                self.apply_preset_action(preset_action);
            }
            ui.horizontal_wrapped(|ui| {
                if midi {
                    ui.label(egui::RichText::new("INSTRUMENT").font(eg_mono(9.0)).color(EG_ASH));
                }
                self.live_insert_status(ui, track_id, index, &saved, midi);
                if failed && can_run && ui.button("reload")
                    .help("RELOAD", "restart this isolated worker with its last saved state.").clicked()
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
                key_changed |= Studio::draw_plugin_key_row(
                    ui,
                    &key_choices,
                    track_id,
                    index,
                    &mut sidechain,
                );
            }
            self.plugin_param_section(ui, track_id, index, saved.enabled);
        });
        if key_changed {
            if let Some(insert) = self
                .project
                .track_mut(track_id)
                .and_then(|t| t.live_inserts.get_mut(index))
            {
                insert.sidechain = sidechain;
            }
            self.dirty = true;
            self.restart_for_edit();
        }
        match action {
            Some("editor") => self.toggle_plugin_editor(track_id, index),
            Some("reload") => self.reload_plugin_bundle(&saved.bundle),
            Some("toggle") => {
                if saved.enabled {
                    self.capture_live_plugin_states(Some(track_id));
                }
                if let Some(insert) = self
                    .project
                    .track_mut(track_id)
                    .and_then(|t| t.live_inserts.get_mut(index))
                {
                    insert.enabled = !insert.enabled;
                    self.dirty = true;
                    self.restart_for_edit();
                }
            }
            Some("remove") => {
                self.capture_live_plugin_states(Some(track_id));
                if let Some(track) = self.project.track_mut(track_id) {
                    track.remove_live_insert(index);
                    self.live_plugin_errors.retain(|(track, _), _| *track != track_id);
                    self.dirty = true;
                    self.status = "plug-in removed".into();
                    self.restart_for_edit();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod channel_tests {
    use super::*;

    fn with_effects(kind: TrackKind, effects: usize, plugin: bool) -> Track {
        let mut track = Track::new(7, "T", kind);
        for _ in 0..effects {
            track.effects.push(BuiltinEffect::new(BuiltinEffectKind::Eq8));
        }
        if plugin {
            track.live_inserts.push(ClapLiveInsert {
                uid: 0,
                bundle: PathBuf::from("/usr/lib/clap/X.clap"),
                class_id: "x".into(),
                enabled: true,
                state: None,
                last_touched: None,
                            sidechain: None,
});
        }
        track
    }

    #[test]
    fn channel_shows_only_what_is_on_the_track() {
        assert_eq!(channel_device_count(&with_effects(TrackKind::Audio, 0, false)), 0);
        assert_eq!(channel_device_count(&with_effects(TrackKind::Audio, 1, false)), 1);
        assert_eq!(channel_device_count(&with_effects(TrackKind::Midi, 3, true)), 4);
        assert_eq!(
            channel_cards(&with_effects(TrackKind::Midi, 2, true)),
            [
                ChannelCard::PluginInstrument(0),
                ChannelCard::Effect(0),
                ChannelCard::Effect(1),
            ],
            "signal order"
        );
        assert_eq!(channel_cards(&with_effects(TrackKind::Audio, 0, false)), [ChannelCard::Input]);
        assert_eq!(channel_cards(&with_effects(TrackKind::Group, 1, false)), [ChannelCard::Effect(0)]);
    }

    #[test]
    fn channel_tab_renders_headless_for_0_1_and_4_devices() {
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut studio = Studio::new(&creation, None);
        studio.project.tracks.clear();
        studio.detail = Detail::Channel;
        for (kind, effects, plugin) in [
            (TrackKind::Audio, 0, false),
            (TrackKind::Audio, 1, false),
            (TrackKind::Audio, 3, true),
        ] {
            let mut track = with_effects(kind, effects, plugin);
            track.id = studio.next_id;
            studio.next_id += 1;
            studio.selected_track = Some(track.id);
            studio.project.tracks.push(track);
            let mut frame = |width, events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 940.0))),
                        events,
                        ..Default::default()
                    },
                    |ctx| studio.detail_panel(ctx),
                )
            };
            for width in [1280.0, 1920.0] {
                frame(width, Vec::new());
                let output = frame(width, Vec::new());
                let titles = |title| output.shapes.iter().filter_map(move |clipped| {
                    if let egui::Shape::Text(text) = &clipped.shape
                        && text.galley.text() == title
                    {
                        Some(text.visual_bounding_rect().center())
                    } else {
                        None
                    }
                });
                let input = titles("INPUT").next().unwrap();
                if effects > 0 {
                    let eq = titles("EQ8").next().unwrap();
                    assert!(input.x < eq.x, "input then effect at width {width}: {input:?} → {eq:?}");
                    assert!((input.y - eq.y).abs() < 16.0, "input and effect must share a row at width {width}: {input:?} → {eq:?}");
                }
            }
            if effects == 3 {
                let compact = frame(1280.0, Vec::new());
                let input = compact.shapes.iter().find_map(|clipped| {
                    if let egui::Shape::Text(text) = &clipped.shape
                        && text.galley.text() == "INPUT"
                    {
                        Some(text.visual_bounding_rect().center())
                    } else {
                        None
                    }
                }).unwrap();
                // Exercise the chain strip rather than the independently scrolling face.
                let viewport = Pos2::new(750.0, input.y - 35.0);
                let wheel = |delta| vec![
                    egui::Event::PointerMoved(viewport),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: Vec2::new(delta, 0.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ];
                for _ in 0..4 {
                    frame(1280.0, wheel(-800.0));
                }
                let at_end = frame(1280.0, Vec::new());
                assert!(at_end.shapes.iter().any(|clipped| {
                    matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text() == "X"
                        && clipped.clip_rect.contains(text.visual_bounding_rect().center()))
                }), "the last plug-in should be visible after horizontal trackpad input");
                for _ in 0..4 {
                    frame(1280.0, wheel(800.0));
                }
                let at_start = frame(1280.0, Vec::new());
                assert!(at_start.shapes.iter().any(|clipped| {
                    matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text() == "INPUT"
                        && clipped.clip_rect.contains(text.visual_bounding_rect().center()))
                }), "the first card should be reachable again");
            }
            let shown = studio
                .project
                .tracks
                .iter()
                .find(|t| Some(t.id) == studio.selected_track)
                .map(channel_device_count)
                .unwrap();
            assert_eq!(shown, effects + usize::from(plugin));
        }
    }

    #[test]
    fn focused_device_grip_reorders_without_moving_an_arrangement_clip_or_switching_views() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        studio.view = View::Arrangement;
        studio.add_midi_track();
        let track = studio.selected_track.unwrap();
        let clip = studio.selected_clip.unwrap();
        studio.add_midi_track();
        studio.select_arrangement_clip(track, clip, false, false);
        let first = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        let second = BuiltinEffect::new(BuiltinEffectKind::Utility);
        let expected = [TrackEffectRef::Builtin(second.uid), TrackEffectRef::Builtin(first.uid)];
        studio.project.track_mut(track).unwrap().effects.extend([first, second]);
        studio.select_detail_tab(Detail::Channel, true);

        let frame = |studio: &mut Studio, events| {
            ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1490.0, 900.0))),
                events,
                ..Default::default()
            }, |ctx| {
                studio.editor_shortcuts(ctx);
                studio.detail_panel(ctx);
            })
        };
        frame(&mut studio, Vec::new());
        let output = frame(&mut studio, Vec::new());
        let grip = output.shapes.iter().find_map(|clipped| {
            if let egui::Shape::Text(text) = &clipped.shape
                && text.galley.text() == "↔"
            {
                Some(text.visual_bounding_rect().center())
            } else {
                None
            }
        }).unwrap();
        let button = |pressed| egui::Event::PointerButton {
            pos: grip, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        };
        frame(&mut studio, vec![egui::Event::PointerMoved(grip), button(true)]);
        frame(&mut studio, vec![button(false)]);
        assert!(ctx.wants_keyboard_input());
        let key = |key| egui::Event::Key {
            key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
        };
        frame(&mut studio, vec![key(egui::Key::ArrowDown)]);
        assert_eq!(studio.selected_clip_pair().map(|(track, clip)| (track.id, clip.id)), Some((track, clip)));
        frame(&mut studio, vec![key(egui::Key::ArrowRight)]);
        assert_eq!(studio.project.track_mut(track).unwrap().resolved_device_chain().effects, expected);
        frame(&mut studio, Vec::new());
        assert!(ctx.wants_keyboard_input(), "reordering should retain the same grip's focus");
        frame(&mut studio, vec![key(egui::Key::ArrowLeft)]);
        assert_eq!(studio.project.track_mut(track).unwrap().resolved_device_chain().effects, [expected[1], expected[0]]);
        frame(&mut studio, Vec::new());
        frame(&mut studio, vec![key(egui::Key::Tab)]);
        assert!(studio.view == View::Arrangement);
    }

    #[test]
    fn effect_gap_rejects_instruments_and_preserves_track_drops() {
        let ctx = eg_test_context();
        let gap = Rect::from_min_size(Pos2::new(60.0, 40.0), Vec2::new(20.0, 200.0));
        let drop_at = |position, kind, item: LibraryItem| {
            let mut drop = None;
            let mut draw = |events| {
                let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        drop = library_effect_drop_on(ui, gap)
                            .or_else(|| library_drop_on(ui, ui.max_rect(), Some(kind)).map(Ok));
                    });
                });
            };
            let button = |pressed| egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            draw(vec![egui::Event::PointerMoved(position), button(true)]);
            egui::DragAndDrop::set_payload(&ctx, item.clone());
            draw(vec![button(false)]);
            drop
        };
        let instrument = LibraryItem::Native(DRUM_RACK_BANK);
        assert_eq!(drop_at(gap.center(), TrackKind::Midi, instrument.clone()),
            Some(Err("drop an audio effect in the gap")));
        assert_eq!(drop_at(Pos2::new(125.0, 100.0), TrackKind::Midi, instrument.clone()), Some(Ok(instrument)));

        for (kind, item) in [
            (TrackKind::Midi, LibraryItem::MidiEffect(MidiEffectKind::Pitch)),
            (TrackKind::Midi, LibraryItem::Midi("notes.mid".into())),
            (TrackKind::Audio, LibraryItem::Sample("kick.wav".into())),
        ] {
            assert_eq!(drop_at(gap.center(), kind, item.clone()), Some(Ok(item)));
        }
    }

    #[test]
    fn the_add_device_rack_and_plugin_section_are_gone_from_the_bottom_panel() {
        let devices = include_str!("studio_devices.rs");
        let detail = include_str!("studio.rs");
        assert!(!devices.contains(concat!("\"ADD ", "DEVICE\"")));
        assert!(!detail.contains(concat!("PLUG-IN INSERT ", "(CLAP / VST3)")));
        assert!(!detail.contains(concat!("Detail::", "Fx")));
    }
}

#[cfg(test)]
mod ordered_channel_tests {
    use super::*;

    #[test]
    fn library_drop_before_a_native_card_round_trips_and_undoes_in_signal_order() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        let mut track = Track::new(1, "Channel", TrackKind::Audio);
        let eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        let limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        let before = TrackEffectRef::Builtin(limiter.uid);
        track.effects.extend([eq, limiter]);
        let installed = super::plugin_param_tests::fixture_insert(PathBuf::from("fixture.clap"));
        track.live_inserts.push(installed);
        studio.project.tracks.push(track);
        studio.project.ensure_insert_uids();
        let plugin_uid = studio.project.tracks[0].live_inserts[0].uid;
        let selection = EditorSelection::default();
        studio.history = ProjectHistory::new(&studio.project);
        studio.history.observe(&mut studio.project, selection.clone(), false);
        // First move the delayed plug-in before the limiter through the same
        // Library class-selection path as an actual asynchronous drop.
        studio.selected_track = Some(1);
        let bundle = PathBuf::from("second.clap");
        studio.plugin_selected = Some(bundle.clone());
        studio.plugin_classes = vec![PluginClass::parse("format=clap\tid=fx\tname=FX\tfeatures=audio-effect").unwrap()];
        studio.apply_library_drop_at(Some(1), LibraryItem::Plugin(bundle), DeviceInsertPosition::Effect(Some(before)));
        let inserted_uid = studio.project.tracks[0].live_inserts[1].uid;
        studio.history.observe(&mut studio.project, selection.clone(), false);
        // Now insert a built-in FILTER between the new plug-in and limiter.
        studio.apply_library_drop_at(Some(1), LibraryItem::Effect(BuiltinEffectKind::Filter), DeviceInsertPosition::Effect(Some(before)));
        studio.history.observe(&mut studio.project, selection, false);
        let track = &studio.project.tracks[0];
        let sequence = [TrackEffectRef::Builtin(track.effects[0].uid), TrackEffectRef::Plugin(inserted_uid),
            TrackEffectRef::Builtin(track.effects[2].uid), before, TrackEffectRef::Plugin(plugin_uid)];
        assert_eq!(track.resolved_device_chain().effects, sequence);
        assert_eq!(channel_cards(track), [ChannelCard::Input, ChannelCard::Effect(0), ChannelCard::Plugin(1),
            ChannelCard::Effect(2), ChannelCard::Effect(1), ChannelCard::Plugin(0)]);
        let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
        let reopened = daw_core::load_project_bytes(&bytes).unwrap();
        assert_eq!(reopened.project.tracks[0].resolved_device_chain().effects, sequence);
        studio.history_step(false);
        assert_eq!(studio.project.tracks[0].resolved_device_chain().effects,
            [sequence[0], sequence[1], sequence[3], sequence[4]]);
        studio.history_step(true);
        assert_eq!(studio.project.tracks[0].resolved_device_chain().effects, sequence);
    }

    #[test]
    fn native_drop_on_end_gap_stays_after_a_legacy_external_effect() {
        let mut studio = Studio::with_sample_rate(48_000);
        let mut track = Track::new(1, "Channel", TrackKind::Audio);
        let mut clap = super::plugin_param_tests::fixture_insert("fixture.clap".into());
        clap.uid = 42;
        track.live_inserts.push(clap);
        studio.project.tracks = vec![track];
        studio.history = ProjectHistory::new(&studio.project);

        studio.apply_library_drop_at(Some(1), LibraryItem::Effect(BuiltinEffectKind::Utility), DeviceInsertPosition::Effect(None));
        let track = &studio.project.tracks[0];
        let expected = [TrackEffectRef::Plugin(42), TrackEffectRef::Builtin(track.effects[0].uid)];
        assert_eq!(track.resolved_device_chain().effects, expected);
        assert_eq!(channel_cards(track), [ChannelCard::Input, ChannelCard::Plugin(0), ChannelCard::Effect(0)]);

        let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
        let reopened = daw_core::load_project_bytes(&bytes).unwrap();
        assert_eq!(reopened.project.tracks[0].resolved_device_chain().effects, expected);
        studio.history.observe(&mut studio.project, EditorSelection::default(), false);
        studio.history_step(false);
        assert_eq!(studio.project.tracks[0].resolved_device_chain().effects, [TrackEffectRef::Plugin(42)]);
    }

    #[test]
    fn moving_mixed_chain_cards_preserves_identity_and_undoes_in_one_step() {
        let mut studio = Studio::with_sample_rate(48_000);
        let mut track = Track::new(1, "Channel", TrackKind::Audio);
        let effect = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        let native = TrackEffectRef::Builtin(effect.uid);
        track.effects.push(effect);
        let mut clap = super::plugin_param_tests::fixture_insert("fixture.clap".into());
        clap.uid = 42;
        let mut lv2 = super::plugin_param_tests::fixture_insert("fixture.lv2".into());
        lv2.uid = 43;
        lv2.enabled = false;
        track.live_inserts.extend([clap, lv2]);
        studio.project.tracks = vec![track];
        studio.history = ProjectHistory::new(&studio.project);
        let clap = TrackEffectRef::Plugin(42);
        let lv2 = TrackEffectRef::Plugin(43);
        assert!(studio.move_channel_effect(1, lv2, Some(native)));
        assert!(!studio.move_channel_effect(1, lv2, Some(native)));
        assert!(!studio.move_channel_effect(1, clap, Some(TrackEffectRef::Builtin(0))));
        studio.history.observe(&mut studio.project, EditorSelection::default(), false);

        let track = &studio.project.tracks[0];
        assert_eq!(track.resolved_device_chain().effects, [lv2, native, clap]);
        assert_eq!(channel_cards(track), [ChannelCard::Input, ChannelCard::Plugin(1), ChannelCard::Effect(0), ChannelCard::Plugin(0)]);
        assert!(!track.live_inserts[1].enabled);
        let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
        let reopened = daw_core::load_project_bytes(&bytes).unwrap();
        assert_eq!(reopened.project.tracks[0].resolved_device_chain().effects, [lv2, native, clap]);
        studio.history_step(false);
        assert_eq!(studio.project.tracks[0].resolved_device_chain().effects, [native, clap, lv2]);
    }

    #[test]
    fn picker_effect_preserves_a_native_instrument_and_external_instrument_removal_preserves_its_effect() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        let mut track = Track::new(1, "Native MIDI", TrackKind::Midi);
        track.instrument = Some(BuiltinInstrument::new(daw_core::SYN1_BANK, "Init"));
        studio.project.tracks.push(track);
        studio.selected_track = Some(1);
        let bundle = PathBuf::from("test.clap");
        studio.plugin_selected = Some(bundle.clone());
        studio.plugin_classes = vec![PluginClass::parse("format=clap\tid=effect\tname=FX\tfeatures=audio-effect").unwrap()];
        studio.request_plugin_insert(bundle.clone());
        let track = &studio.project.tracks[0];
        assert!(track.instrument.is_some());
        assert_eq!(track.live_instrument_index(), None);
        assert_eq!(channel_cards(track), [ChannelCard::Instrument, ChannelCard::Plugin(0)]);
        let effect_uid = track.live_inserts[0].uid;
        studio.plugin_classes = vec![PluginClass::parse("format=clap\tid=instrument\tname=Synth\tfeatures=instrument").unwrap()];
        studio.request_plugin_insert(bundle);
        let track = &mut studio.project.tracks[0];
        assert_eq!(track.live_instrument_index(), Some(1));
        assert_eq!(channel_cards(track), [ChannelCard::PluginInstrument(1), ChannelCard::Plugin(0)]);
        track.remove_live_insert(1);
        assert_eq!(track.live_instrument_index(), None);
        assert_eq!(track.live_inserts[0].uid, effect_uid);
        assert_eq!(channel_cards(track), [ChannelCard::Instrument, ChannelCard::Plugin(0)]);
    }

    #[test]
    #[ignore = "requires the isolated CLAP worker and fixture binaries from the workspace tests"]
    fn compiled_mixed_rack_orders_plugin_and_filter_in_playback_and_export() {
        super::plugin_param_tests::with_fixture(|bundle| {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project.tracks.clear();
            let mut track = Track::new(1, "High-pass DC", TrackKind::Audio);
            let mut filter = BuiltinEffect::new(BuiltinEffectKind::Filter);
            filter.beat.filter_mode = daw_core::FilterMode::HighPass;
            filter.beat.cutoff_hz = 1_000.0;
            let built_in = TrackEffectRef::Builtin(filter.uid);
            track.effects.push(filter);
            let mut plugin = super::plugin_param_tests::fixture_insert(bundle);
            plugin.uid = 42;
            let live = TrackEffectRef::Plugin(plugin.uid);
            track.live_inserts.push(plugin);
            studio.project.tracks.push(track);
            for mode in [PluginGraphMode::Offline, PluginGraphMode::Realtime] {
                for order in [[built_in, live], [live, built_in]] {
                    studio.project.tracks[0].device_chain = Some(daw_core::TrackDeviceChain {
                        instrument: None,
                        instrument_rack: None,
                        effects: order.into(),
                    });
                    let mut graph = studio.compiled_graph_with_plugins(mode, false).unwrap();
                    graph.plugin_param(Studio::live_audio_bus_node(1).unwrap(), 42, 7, 0.75, 0);
                    let mut peak = 0.0_f32;
                    for block in 0..64 {
                        for sample in 0..128 {
                            let frame = graph.render_frame(block * 128 + sample);
                            if block >= 48 { peak = peak.max(frame.left.abs()); }
                        }
                        if mode == PluginGraphMode::Realtime {
                            std::thread::sleep(Duration::from_micros(2_667));
                        }
                    }
                    let path = if mode == PluginGraphMode::Realtime { "Playback" } else { "Export" };
                    eprintln!("{path} order {order:?}: settled peak {peak}");
                    if order[0] == built_in {
                        assert!(peak > 0.05, "plug-in after high-pass produces DC");
                    } else {
                        assert!(peak < 1e-4, "high-pass after plug-in removes DC");
                    }
                }
            }

            // Keep the worker alive while moving its stage across the native
            // filter in a real graph swap. The adopted bridge must use the
            // new order as well as retain its PID and parameter state.
            studio.project.tracks[0].device_chain.as_mut().unwrap().effects = vec![built_in, live];
            let mut first = studio.compiled_graph_with_plugins(PluginGraphMode::Realtime, false).unwrap();
            let node = Studio::live_audio_bus_node(1).unwrap();
            first.plugin_param(node, 42, 7, 0.75, 0);
            let first_pid = studio.live_plugin_runtimes.values().next().unwrap().pid.load(Ordering::Relaxed);
            let (mut controller, mut engine) = daw_engine::create_engine(first);
            controller.immediate(EngineCommand::Play).unwrap();
            let mut settle = || {
                let mut peak = 0.0_f32;
                for block in 0..64 {
                    let mut output = [0.0_f32; 256];
                    engine.process_interleaved(&mut output, 2);
                    if block >= 48 {
                        peak = output.iter().fold(peak, |maximum, sample| maximum.max(sample.abs()));
                    }
                    std::thread::sleep(Duration::from_micros(2_667));
                }
                peak
            };
            assert!(settle() > 0.05, "the worker has a settled, nonzero output before the edit");
            studio.project.tracks[0].device_chain.as_mut().unwrap().effects = vec![live, built_in];
            let next = studio.compiled_graph_with_plugins(PluginGraphMode::Realtime, true).unwrap();
            assert!(controller.replace_graph_live(next, 1).is_ok());
            assert!(settle() < 1e-4, "the adopted worker was reordered before the filter");
            assert_eq!(studio.live_plugin_runtimes.values().next().unwrap().pid.load(Ordering::Relaxed), first_pid);
        });
    }
}
