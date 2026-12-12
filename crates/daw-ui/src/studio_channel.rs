// SPDX-License-Identifier: GPL-3.0-or-later
// The bottom panel's CHANNEL tab (maturity 6, item 2): only what is on the
// selected track, in signal order. The instrument (MIDI) or input (audio)
// comes first, followed by the effects. Library drops can target any gap.

/// One device card in the CHANNEL tab, in signal order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

fn channel_instrument_card_height(
    zone_height: f32,
    has_instrument: bool,
    devices: usize,
) -> Option<f32> {
    has_instrument.then(|| {
        if devices > 0 {
            (zone_height * 0.58).max(120.0)
        } else {
            (zone_height - 22.0).max(60.0)
        }
    })
}

impl Studio {
    fn channel_panel(&mut self, ui: &mut egui::Ui) {
        if self.master_selected() {
            self.master_channel_panel(ui);
            return;
        }
        let Some((track_id, kind, cards, has_instrument, devices)) = self
            .selected_track
            .and_then(|id| self.project.tracks.iter().find(|track| track.id == id))
            .map(|track| {
                (
                    track.id,
                    track.kind,
                    channel_cards(track).into_iter().map(|card| {
                        let before = match card {
                            ChannelCard::Effect(index) => Some(track.effect_ref(TrackEffectSlot::Builtin(index))),
                            ChannelCard::Plugin(index) => Some(track.effect_ref(TrackEffectSlot::Plugin(index))),
                            ChannelCard::Rack(index) => Some(track.effect_ref(TrackEffectSlot::Rack(index))),
                            _ => None,
                        };
                        (card, before)
                    }).collect::<Vec<_>>(),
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
        if self.view == View::Arrangement && self.project.tracks.iter().any(|track| track.id == track_id && track.frozen.is_some()) {
            ui.label("frozen arrangement devices");
            if ui.button("unfreeze").help("UNFREEZE", "restore the original devices for arrangement playback.").clicked()
                && let Err(error) = self.change_frozen_track(track_id, false)
            {
                self.error = Some(error);
            }
            return;
        }
        let can_group = self.project.tracks.iter().find(|track| track.id == track_id)
            .is_some_and(track_accepts_native_rack_groups)
            && !RackCardSelection::read(ui.ctx(), track_id).devices.is_empty()
            && self.recorder.is_none() && self.midi_take.is_none();
        let group_shortcut = can_group && !ui.ctx().wants_keyboard_input()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::G));
        let group_button = can_group && ui.button("group").on_hover_text("group the selected devices (ctrl+g)").clicked();
        if group_shortcut || group_button {
            self.group_selected_native_devices(ui.ctx(), track_id);
            return;
        }
        let can_create_rack = self.project.tracks.iter().find(|track| track.id == track_id)
            .is_some_and(track_can_create_instrument_rack)
            && self.recorder.is_none() && self.midi_take.is_none();
        if can_create_rack && ui.button("add instrument rack").clicked() {
            if let Err(error) = self.create_channel_instrument_rack(track_id) {
                self.error = Some(error.into());
            }
            return;
        }
        let zone = ui.available_rect_before_wrap();
        let mut drop = None;
        egui::ScrollArea::vertical().id_salt(("channel_chain", track_id)).show(ui, |ui| {
            let mut cards = cards.into_iter().peekable();
            while let Some((card, before)) = cards.next() {
                if let Some(before) = before {
                    let (gap, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 16.0), Sense::hover());
                    ui.painter().text(gap.left_center(), egui::Align2::LEFT_CENTER, "↓", eg_mono(12.0), EG_ASH);
                    if let Some(item) = library_effect_drop_on(ui, gap) {
                        drop = Some((before, item));
                    }
                }
                match card {
                    ChannelCard::Input => self.channel_input_card(ui, track_id),
                    ChannelCard::MidiEffect(_) => {
                        while matches!(cards.peek(), Some((ChannelCard::MidiEffect(_), _))) {
                            cards.next();
                        }
                        self.draw_midi_fx_chain(ui, zone.height());
                    }
                    ChannelCard::Instrument => {
                        if let Some(height) =
                            channel_instrument_card_height(zone.height(), has_instrument, devices)
                        {
                            ui.allocate_ui(Vec2::new(ui.available_width(), height), |ui| {
                                self.channel_instrument_card(ui, track_id, has_instrument);
                            });
                        } else {
                            self.channel_instrument_card(ui, track_id, has_instrument);
                        }
                    }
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
                        if let Some(TrackEffectRef::Rack(uid)) = before {
                            self.draw_native_rack_card(ui, track_id, uid);
                        }
                    }
                    ChannelCard::Effect(index) => {
                        let mut section = vec![index];
                        while let Some((ChannelCard::Effect(index), _)) = cards.peek().copied() {
                            section.push(index);
                            cards.next();
                        }
                        if let Some(ordered) = self.draw_effect_cards(ui, track_id, &section, true) {
                            drop = Some(ordered);
                        }
                    }
                }
            }
            if devices == 0 {
                ui.add_space(6.0);
                eg_drop_slot(ui, "drop an effect or synth here");
            }
        });
        if let Some((before, item)) = drop {
            self.apply_library_drop_before(Some(track_id), item, Some(before));
        } else if let Some(item) = library_drop_on(ui, zone, Some(kind)) {
            self.apply_library_drop(Some(track_id), item);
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
                ui.label(egui::RichText::new("INPUT").font(eg_display(13.0)).color(EG_BONE));
                self.track_input_dropdown(ui, track_id);
                let armed = self
                    .project
                    .tracks
                    .iter()
                    .any(|track| track.id == track_id && track.armed);
                ui.label(
                    egui::RichText::new(if armed { "ARMED · MONITORING" } else { "arm the track to hear it" })
                        .font(eg_mono(9.0))
                        .color(if armed { RECORDING_RED } else { EG_ASH }),
                );
                let (meter_rect, _) =
                    ui.allocate_exact_size(Vec2::new(180.0, 18.0), Sense::hover());
                paint_input_meter(ui, meter_rect, track_id, input_meter.as_ref(), elapsed.as_deref());
            });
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
                            ui.label(egui::RichText::new("SINE").font(eg_display(13.0)).color(EG_BONE));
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
                let name_label = ui
                    .add(
                        egui::Label::new(
                            egui::RichText::new(name.to_uppercase())
                                .font(eg_display(13.0))
                                .color(if saved.enabled { EG_BONE } else { EG_SMOKE }),
                        )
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
                    egui::RichText::new(if midi { "INSTRUMENT" } else { "PLUG-IN" })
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
            let target = PresetTarget::Plugin { track: track_id, index };
            if let Some(info) = self.preset_info(target, editing)
                && let Some(preset_action) = preset_strip_ui(ui, &info)
            {
                self.apply_preset_action(preset_action);
            }
            ui.horizontal_wrapped(|ui| {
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
        assert_eq!(channel_instrument_card_height(400.0, false, 1), None);
        assert_eq!(channel_instrument_card_height(400.0, true, 1), Some(232.0));
        assert_eq!(channel_instrument_card_height(400.0, true, 0), Some(378.0));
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
            (TrackKind::Midi, 3, true),
        ] {
            let mut track = with_effects(kind, effects, plugin);
            track.id = studio.next_id;
            studio.next_id += 1;
            studio.selected_track = Some(track.id);
            studio.project.tracks.push(track);
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 940.0))),
                        ..Default::default()
                    },
                    |ctx| studio.detail_panel(ctx),
                );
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
        studio.apply_library_drop_before(Some(1), LibraryItem::Plugin(bundle), Some(before));
        let inserted_uid = studio.project.tracks[0].live_inserts[1].uid;
        studio.history.observe(&mut studio.project, selection.clone(), false);
        // Now insert a built-in FILTER between the new plug-in and limiter.
        studio.apply_library_drop_before(Some(1), LibraryItem::Effect(BuiltinEffectKind::Filter), Some(before));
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
