// SPDX-License-Identifier: GPL-3.0-or-later
// The bottom panel's CHANNEL tab (maturity 6, item 2): only what is on the
// selected track, in signal order. The instrument (MIDI) or input (audio)
// comes first, then each built-in effect, then the plug-in insert. Nothing is
// added here; devices come from the Library (click or drag).

/// One device card in the CHANNEL tab, in signal order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChannelCard {
    /// The audio track's input: drop-down and meter.
    Input,
    /// The MIDI track's instrument (native device, SoundFont or the default sine).
    Instrument,
    /// A MIDI processor, by index in the MIDI-FX chain.
    MidiEffect(usize),
    /// A built-in effect, by index in the track's chain.
    Effect(usize),
    /// A live CLAP/VST3 insert, by index in the track's `live_inserts`.
    Plugin(usize),
}

/// The cards the CHANNEL tab shows for a track. Group buses have neither an
/// instrument nor an input; their chain starts with the first effect.
fn channel_cards(track: &Track) -> Vec<ChannelCard> {
    let mut cards = Vec::new();
    match track.kind {
        TrackKind::Audio => cards.push(ChannelCard::Input),
        TrackKind::Midi => {
            cards.extend((0..track.midi_effects.len()).map(ChannelCard::MidiEffect));
            cards.push(ChannelCard::Instrument);
        }
        _ => {}
    }
    cards.extend((0..track.effects.len()).map(ChannelCard::Effect));
    cards.extend((0..track.live_inserts.len()).map(ChannelCard::Plugin));
    cards
}

/// Devices the user put on the channel (effects and plug-ins). The input and
/// the default instrument are part of every track and do not count.
fn channel_device_count(track: &Track) -> usize {
    channel_cards(track)
        .into_iter()
        .filter(|card| matches!(card, ChannelCard::MidiEffect(_) | ChannelCard::Effect(_) | ChannelCard::Plugin(_)))
        .count()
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
                    channel_cards(track),
                    track.instrument.is_some(),
                    channel_device_count(track),
                )
            })
        else {
            ui.centered_and_justified(|ui| {
                ui.weak("Select a track to see its channel.");
            });
            return;
        };
        if self.view == View::Arrangement && self.project.tracks.iter().any(|track| track.id == track_id && track.frozen.is_some()) {
            ui.label("Frozen Arrangement devices");
            if ui.button("Unfreeze").help("UNFREEZE", "Restore the original devices for Arrangement playback.").clicked()
                && let Err(error) = self.change_frozen_track(track_id, false)
            {
                self.error = Some(error);
            }
            return;
        }
        // The whole tab is a drop zone for Library devices.
        let zone = ui.available_rect_before_wrap();
        if let Some(item) = library_drop_on(ui, zone, Some(kind)) {
            self.apply_library_drop(Some(track_id), item);
        }
        let has_chain = devices > 0;
        if cards.iter().any(|card| matches!(card, ChannelCard::MidiEffect(_))) {
            self.draw_midi_fx_chain(ui);
            ui.label(egui::RichText::new("↓").font(eg_mono(12.0)).color(EG_ASH));
        }
        if cards.contains(&ChannelCard::Input) {
            self.channel_input_card(ui, track_id);
            ui.add_space(4.0);
        }
        if cards.contains(&ChannelCard::Instrument) {
            // The instrument gets most of the height; effects follow below.
            let height = if has_chain {
                (ui.available_height() * 0.58).max(120.0)
            } else {
                ui.available_height() - 22.0
            };
            ui.allocate_ui(Vec2::new(ui.available_width(), height.max(60.0)), |ui| {
                self.channel_instrument_card(ui, track_id, has_instrument);
            });
        }
        if cards.iter().any(|card| matches!(card, ChannelCard::Effect(_))) {
            if cards.contains(&ChannelCard::Instrument) || cards.contains(&ChannelCard::Input) {
                ui.label(egui::RichText::new("↓").font(eg_mono(12.0)).color(EG_ASH));
            }
            self.draw_effect_chain(ui);
        }
        for card in &cards {
            if let ChannelCard::Plugin(index) = *card {
                ui.label(egui::RichText::new("↓").font(eg_mono(12.0)).color(EG_ASH));
                self.channel_plugin_card(ui, track_id, index);
            }
        }
        if !has_chain {
            ui.add_space(6.0);
            ui.weak("Drop an effect or instrument from the Library");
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
                    egui::RichText::new(if armed { "● ARMED · MONITORING" } else { "arm ● to hear it" })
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
            eg_panel_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("SINE").font(eg_display(13.0)).color(EG_BONE));
                    ui.label(
                        egui::RichText::new("DEFAULT INSTRUMENT")
                            .font(eg_mono(9.0))
                            .color(EG_ASH),
                    );
                });
                ui.weak("Pick an instrument in the Library to replace it.");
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
        // On a MIDI track the first insert is the instrument.
        let midi = index == 0
            && self
                .project
                .tracks
                .iter()
                .any(|track| track.id == track_id && track.kind == TrackKind::Midi);
        let editing = self.recorder.is_none() && self.midi_take.is_none();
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
                .help("POWER", "Bypass or enable the plug-in. Its settings are kept.")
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
                            "{}. Double-click to open or close its window.",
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
                    .button("Remove")
                    .help("REMOVE", "Remove the plug-in from this track.")
                    .clicked()
                {
                    action = Some("remove");
                }
            });
            ui.horizontal_wrapped(|ui| {
                self.live_insert_status(ui, track_id, &saved, midi);
                ui.small(if saved.state.is_some() {
                    "Saved state in project"
                } else {
                    "No saved state"
                });
            });
            self.plugin_editor_row(ui, track_id, index, saved.enabled);
            self.plugin_param_section(ui, track_id, index, saved.enabled);
        });
        match action {
            Some("editor") => self.toggle_plugin_editor(track_id, index),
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
                if let Some(track) = self.project.track_mut(track_id) {
                    if index < track.live_inserts.len() {
                        track.live_inserts.remove(index);
                    }
                    self.live_plugin_errors.remove(&track_id);
                    self.dirty = true;
                    self.status = "Plug-in removed".into();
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
                ChannelCard::Instrument,
                ChannelCard::Effect(0),
                ChannelCard::Effect(1),
                ChannelCard::Plugin(0),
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
