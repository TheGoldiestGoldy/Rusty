// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[derive(Default)]
pub(super) struct MidiFxEditor {
    pub(super) selected: Option<(u64, u64)>,
    pub(super) bank: usize,
    dock_height: Option<f32>,
    pub(super) preview_started: Option<Instant>,
    pub(super) preview_visible: bool,
    pub(super) preview_step: usize,
}

impl MidiFxEditor {
    pub(super) fn select(&mut self, device: (u64, u64)) {
        if self.selected != Some(device) {
            self.selected = Some(device);
            self.bank = 0;
            self.preview_started = None;
            self.preview_step = 0;
        }
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

fn midi_fx_banks(kind: MidiEffectKind) -> &'static [(&'static str, &'static [u16])] {
    use MidiEffectKind::*;
    match kind {
        Arp => &[
            ("pattern", &[0, 1, 2, 3, 4, 6]),
            ("timing", &[10, 11, 12, 7, 8]),
            ("expression", &[5, 15, 9, 13, 14]),
        ],
        Chord => &[
            ("voicing", &[0, 1, 2, 3, 4, 5]),
            ("velocities", &[8, 9, 10, 11, 12, 13]),
            ("options", &[6, 7]),
        ],
        Scale => &[("scale", &[0, 1, 2, 3])],
        NoteLength => &[("timing", &[4, 0, 3, 1, 2])],
        Random => &[("variation", &[0, 1, 2, 3, 4])],
        Velocity => &[("dynamics", &[0, 1, 5, 2, 3, 4])],
        Pitch => &[("transpose", &[0, 1, 2])],
    }
}

fn midi_fx_title(kind: MidiEffectKind) -> &'static str {
    match kind {
        MidiEffectKind::Arp => "arpeggiator",
        MidiEffectKind::Chord => "chord",
        MidiEffectKind::Scale => "scale",
        MidiEffectKind::NoteLength => "note length",
        MidiEffectKind::Random => "random",
        MidiEffectKind::Velocity => "velocity",
        MidiEffectKind::Pitch => "pitch",
    }
}

#[derive(Clone, Copy)]
pub(super) enum MidiFxEdit {
    Set(u16, f32),
    Bypass,
    Earlier,
    Later,
    Remove,
}

impl Studio {
    pub(super) fn draw_midi_fx_chain(&mut self, ui: &mut egui::Ui, visible_height: f32) {
        let Some(track_id) = self.selected_track else {
            return;
        };
        let editing = !self.audio_take_present() && !self.midi_take_present();
        let midi_uids: Vec<u64> = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .map(|track| track.midi_effects.iter().map(|effect| effect.uid).collect())
            .unwrap_or_default();
        if midi_uids.is_empty() {
            return;
        }
        let chosen = self
            .midi_fx_editor
            .selected
            .filter(|&(owner, _)| owner == track_id)
            .map(|(_, uid)| uid)
            .filter(|uid| midi_uids.contains(uid))
            .unwrap_or(midi_uids[0]);
        let preset_info = self.preset_info(
            PresetTarget::Midi {
                track: track_id,
                uid: chosen,
            },
            editing,
        );
        let mut preset_action = None;
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            return;
        };
        let effects = &track.midi_effects;
        if effects.is_empty() {
            return;
        }

        let editor = &mut self.midi_fx_editor;
        let mut position = editor
            .selected
            .filter(|&(owner, _)| owner == track_id)
            .and_then(|(_, uid)| effects.iter().position(|effect| effect.uid == uid))
            .unwrap_or(0);
        editor.select((track_id, effects[position].uid));
        let compact = editor.dock_height.is_none() && visible_height < 355.0;
        let wide = !compact && ui.available_width() >= 875.0;
        let clock = MidiFxPreviewClock::from_project(&self.project);
        let mut edits = Vec::new();
        let mut lane = None;

        // Reserve the header before the selector, display, and controls. At
        // minimum dock height the selected device and Expand stay together.
        let title = midi_fx_title(effects[position].kind);
        ui.horizontal_wrapped(|ui| {
            eg_heading(ui, title, eg_display(18.0), EG_PHOSPHOR);
            if let Some(previous) = editor.dock_height {
                if ui.button("dock editor").clicked() {
                    self.detail_height = previous;
                    editor.dock_height = None;
                }
            } else if compact && ui.button("expand editor").clicked() {
                editor.dock_height = Some(self.detail_height);
                // detail_panel applies its existing clamp on the next frame.
                self.detail_height = f32::MAX;
            }
        });
        if let Some(info) = &preset_info
            && let Some(action) = preset_strip_ui(ui, info)
        {
            preset_action = Some(action);
        }
        ui.add_space(4.0);
        ui.push_id(("midi-fx", track_id), |ui| {
            if wide {
                let inner = ui.available_width() - 2.0 * ui.spacing().item_spacing.x;
                let rail = (inner * 0.18).clamp(145.0, 205.0);
                let scope = (inner - rail) * 0.46;
                let controls = inner - rail - scope;
                ui.horizontal_top(|ui| {
                    midi_fx_column(ui, rail, |ui| {
                        midi_fx_selector(ui, effects, &mut position, false);
                    });
                    let effect = &effects[position];
                    editor.select((track_id, effect.uid));
                    midi_fx_column(ui, scope, |ui| midi_fx_preview(ui, editor, effect, clock));
                    midi_fx_column(ui, controls, |ui| {
                        midi_fx_controls(
                            ui, editor, effects, position, false, editing, &mut edits, &mut lane,
                        );
                    });
                });
            } else {
                midi_fx_selector(ui, effects, &mut position, true);
                let effect = &effects[position];
                editor.select((track_id, effect.uid));
                if compact && visible_height >= 205.0 && ui.available_width() >= 700.0 {
                    let inner = ui.available_width() - ui.spacing().item_spacing.x;
                    let controls_width = inner * 0.60;
                    ui.horizontal_top(|ui| {
                        midi_fx_column(ui, controls_width, |ui| {
                            midi_fx_controls(
                                ui, editor, effects, position, true, editing, &mut edits, &mut lane,
                            );
                        });
                        midi_fx_column(ui, inner - controls_width, |ui| {
                            midi_fx_preview(ui, editor, effect, clock);
                        });
                    });
                } else {
                    if !compact {
                        midi_fx_preview(ui, editor, effect, clock);
                    }
                    midi_fx_controls(
                        ui, editor, effects, position, compact, editing, &mut edits, &mut lane,
                    );
                }
            }
        });
        let uid = effects[position].uid;
        for edit in edits {
            self.apply_midi_fx_edit(track_id, uid, edit);
        }
        if let Some(action) = preset_action {
            self.apply_preset_action(action);
        }
        if let Some(param) = lane {
            self.show_midi_effect_lane(ui.ctx(), track_id, uid, param);
        }
    }

    fn apply_midi_fx_edit(&mut self, track_id: u64, uid: u64, edit: MidiFxEdit) {
        if self.audio_take_present() || self.midi_take_present() {
            return;
        }
        self.presets.current.remove(&(track_id, uid));
        let Some(track) = self
            .project
            .track_mut(track_id)
            .filter(|track| track.kind == TrackKind::Midi)
        else {
            return;
        };
        let effects = &mut track.midi_effects;
        let Some(position) = effects.iter().position(|effect| effect.uid == uid) else {
            return;
        };
        match edit {
            MidiFxEdit::Set(param, value) => {
                let effect = &mut effects[position];
                let Some(info) = daw_core::params::midi_effect_param_info(effect.kind, param)
                else {
                    return;
                };
                let slot = usize::from(param);
                let values = effect.param_values();
                let canonical = info.normalize(value);
                if canonical == info.normalize(values[slot]) {
                    return;
                }
                if effect.params.len() < values.len() {
                    effect.params = values;
                }
                effect.params[slot] = info.denormalize(canonical);
            }
            MidiFxEdit::Bypass => {
                effects[position].enabled = !effects[position].enabled;
                self.midi_fx_editor.preview_started = None;
            }
            MidiFxEdit::Earlier if position > 0 => effects.swap(position, position - 1),
            MidiFxEdit::Later if position + 1 < effects.len() => {
                effects.swap(position, position + 1)
            }
            MidiFxEdit::Remove => {
                effects.remove(position);
                if self.midi_fx_editor.selected == Some((track_id, uid)) {
                    if let Some(neighbor) = effects.get(position).or_else(|| effects.last()) {
                        self.midi_fx_editor.select((track_id, neighbor.uid));
                    } else {
                        self.midi_fx_editor.selected = None;
                        self.midi_fx_editor.preview_started = None;
                    }
                }
            }
            MidiFxEdit::Earlier | MidiFxEdit::Later => return,
        }
        self.dirty = true;
        self.fx_rebuild_pending = true;
    }
}

fn midi_fx_column(ui: &mut egui::Ui, width: f32, draw: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, 0.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(width);
            draw(ui);
        },
    );
}

fn midi_fx_selector(ui: &mut egui::Ui, effects: &[MidiEffect], position: &mut usize, row: bool) {
    let mut list = |ui: &mut egui::Ui| {
        for (index, effect) in effects.iter().enumerate() {
            ui.push_id(effect.uid, |ui| {
                let label = format!(
                    "{:02}  {}{}",
                    index + 1,
                    effect.kind.label(),
                    if effect.enabled { "" } else { "  (bypassed)" },
                );
                let active = index == *position;
                let label = egui::RichText::new(label)
                    .font(eg_mono(11.0))
                    .color(if active { EG_EMBER } else { EG_BONE });
                let control = egui::Button::selectable(active, label);
                let width = if row { 0.0 } else { ui.available_width() };
                if ui.add_sized(Vec2::new(width, 25.0), control).clicked() {
                    *position = index;
                }
            });
        }
    };
    if row {
        egui::ScrollArea::horizontal()
            .id_salt("midi-fx-chain")
            .show(ui, |ui| {
                ui.horizontal(list);
            });
    } else {
        ui.label(
            egui::RichText::new("SIGNAL CHAIN")
                .font(eg_mono(11.0))
                .color(EG_ASH),
        );
        list(ui);
    }
}

#[allow(clippy::too_many_arguments)]
fn midi_fx_controls(
    ui: &mut egui::Ui,
    editor: &mut MidiFxEditor,
    effects: &[MidiEffect],
    position: usize,
    compact: bool,
    editing: bool,
    edits: &mut Vec<MidiFxEdit>,
    lane: &mut Option<u16>,
) {
    let effect = &effects[position];
    ui.push_id(effect.uid, |ui| {
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    editing,
                    egui::Button::new(if effect.enabled {
                        egui::RichText::new("enabled").color(EG_EMBER)
                    } else {
                        egui::RichText::new("bypassed").color(EG_BONE)
                    }),
                )
                .on_hover_text("toggle midi effect bypass")
                .clicked()
            {
                edits.push(MidiFxEdit::Bypass);
            }
            ui.add_enabled_ui(editing, |ui| {
                ui.menu_button("chain actions", |ui| {
                    eg_menu_body(ui);
                    for (allowed, label, action) in [
                        (position > 0, "move earlier", MidiFxEdit::Earlier),
                        (
                            position + 1 < effects.len(),
                            "move later",
                            MidiFxEdit::Later,
                        ),
                        (true, "remove", MidiFxEdit::Remove),
                    ] {
                        if ui.add_enabled(allowed, egui::Button::new(label)).clicked() {
                            edits.push(action);
                            ui.close();
                        }
                    }
                });
            });
        });

        let banks = midi_fx_banks(effect.kind);
        if !compact && banks.len() > 1 {
            ui.horizontal_wrapped(|ui| {
                for (index, (bank, _)) in banks.iter().enumerate() {
                    ui.selectable_value(&mut editor.bank, index, *bank);
                }
            });
        }
        let values = effect.param_values();
        let mut compact_ids = [0; 3];
        let params = if compact {
            compact_ids.copy_from_slice(&banks[0].1[..3]);
            if effect.kind == MidiEffectKind::Arp && values[10] >= 0.5 {
                compact_ids[0] = 11;
            }
            if effect.kind == MidiEffectKind::NoteLength && values[4] >= 0.5 {
                compact_ids[1] = 1;
            }
            &compact_ids
        } else {
            banks[editor.bank.min(banks.len() - 1)].1
        };
        let columns = if compact && ui.available_width() >= 558.0 {
            3
        } else if ui.available_width() >= 396.0 {
            2
        } else {
            1
        };
        for row in params.chunks(columns) {
            ui.columns(columns, |areas| {
                for (area, &param) in areas.iter_mut().zip(row) {
                    area.add_enabled_ui(editing, |ui| {
                        if let Some(value) = midi_fx_control(
                            ui,
                            effect.kind,
                            param,
                            values[usize::from(param)],
                            lane,
                        ) {
                            edits.push(MidiFxEdit::Set(param, value));
                        }
                    });
                }
            });
        }
    });
}

fn midi_fx_control(
    ui: &mut egui::Ui,
    kind: MidiEffectKind,
    param: u16,
    mut value: f32,
    lane: &mut Option<u16>,
) -> Option<f32> {
    use daw_core::params::{ParamTaper, ParamUnit, midi_effect_param_info};
    let info = midi_effect_param_info(kind, param)?;
    ui.push_id(param, |ui| {
        let mut changed = false;
        eg_panel_frame().fill(EG_CARBON).show(ui, |ui| {
            ui.set_min_height(57.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(info.name)
                        .font(eg_ui(12.0))
                        .color(EG_BONE),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button("A")
                        .on_hover_text(format!("show {} automation in arrangement", info.name))
                        .clicked()
                    {
                        *lane = Some(param);
                    }
                });
            });
            ui.horizontal_wrapped(|ui| {
                let format = |raw| midi_fx_display(kind, param, raw);
                if info.unit == ParamUnit::Boolean {
                    let mut enabled = value >= 0.5;
                    if ui.toggle_value(&mut enabled, format(value)).clicked() {
                        value = if enabled { 1.0 } else { 0.0 };
                        changed = true;
                    }
                } else if info.taper == ParamTaper::Stepped && info.max - info.min <= 24.0 {
                    egui::ComboBox::from_id_salt("choice")
                        .width(112.0_f32.min(ui.available_width()))
                        .selected_text(format(value))
                        .show_ui(ui, |ui| {
                            eg_menu_body(ui);
                            for choice in info.min as i32..=info.max as i32 {
                                changed |= ui
                                    .selectable_value(
                                        &mut value,
                                        choice as f32,
                                        format(choice as f32),
                                    )
                                    .changed();
                            }
                        });
                } else {
                    let mut normalized = info.normalize(value);
                    // Each parameter sits in its own panel, so wire by its index.
                    let color = eg_control_color(usize::from(param));
                    let response = eg_knob_wired(ui, &mut normalized, 36.0, false, color);
                    if response.double_clicked() {
                        value = info.default;
                        changed = true;
                    } else if response.changed() {
                        value = info.denormalize(normalized);
                        changed = true;
                    }
                    response.on_hover_text(info.name);
                    let percent = info.unit == ParamUnit::Percent;
                    let units = if percent { 100.0 } else { 1.0 };
                    let mut display_value = value * units;
                    let response = ui.add(
                        egui::DragValue::new(&mut display_value)
                            .speed(if info.taper == ParamTaper::Stepped {
                                1.0
                            } else {
                                ((info.max - info.min) * units / 200.0).max(0.002)
                            })
                            .range(f64::from(info.min * units)..=f64::from(info.max * units))
                            .custom_formatter(|n, _| format(n as f32 / units))
                            .custom_parser(|text| {
                                let trim = text.trim();
                                let numeric = trim
                                    .trim_end_matches('%')
                                    .trim_end_matches("ms")
                                    .trim_end_matches("st")
                                    .trim();
                                numeric.parse::<f64>().ok().filter(|n| n.is_finite())
                            }),
                    );
                    if response.double_clicked() {
                        value = info.default;
                        changed = true;
                    } else if response.changed() {
                        value = display_value / units;
                        changed = true;
                    }
                    response.on_hover_text(format!(
                        "{} · enter a value or double-click to reset",
                        info.name
                    ));
                }
                let discrete = info.unit == ParamUnit::Boolean
                    || (info.taper == ParamTaper::Stepped && info.max - info.min <= 24.0);
                if discrete
                    && ui
                        .small_button("reset")
                        .on_hover_text(format!("reset {} to default", info.name))
                        .clicked()
                {
                    value = info.default;
                    changed = true;
                }
            });
        });
        changed.then_some(value)
    })
    .inner
}

#[cfg(test)]
mod midi_fx_editor_tests {
    use super::*;

    #[test]
    fn midi_fx_editor_banks_cover_metadata_once() {
        for kind in MIDI_FX_DEVICES {
            let mut ids: Vec<_> = midi_fx_banks(kind)
                .iter()
                .flat_map(|(_, params)| params.iter().copied())
                .collect();
            ids.sort_unstable();
            let canonical: Vec<_> = daw_core::params::midi_effect_params(kind)
                .iter()
                .map(|&(id, ..)| id)
                .collect();
            assert_eq!(ids, canonical, "{kind:?}");
        }
    }

    #[test]
    fn midi_fx_editor_binds_duplicates_and_lanes_by_uid() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks = vec![Track::new(1, "MIDI", TrackKind::Midi)];
        studio.selected_track = Some(1);
        studio.add_midi_effect(MidiEffectKind::Arp);
        studio.add_midi_effect(MidiEffectKind::Arp);
        let first = studio.project.tracks[0].midi_effects[0].uid;
        let second = studio.project.tracks[0].midi_effects[1].uid;
        studio.project.tracks[0].midi_effects[1].params.truncate(1);
        studio.history = ProjectHistory::new(&studio.project);
        studio.dirty = false;
        studio.fx_rebuild_pending = false;

        // A no-op on a fallback value must neither grow nor mark a legacy payload.
        studio.apply_midi_fx_edit(1, second, MidiFxEdit::Set(2, 0.8));
        assert_eq!(studio.project.tracks[0].midi_effects[1].params.len(), 1);
        assert!(!studio.dirty && !studio.fx_rebuild_pending);

        studio.apply_midi_fx_edit(1, second, MidiFxEdit::Set(2, 0.5));
        assert!(studio.dirty && studio.fx_rebuild_pending);
        let target = AutomationTarget::DeviceParam {
            device_uid: second,
            param: 2,
        };
        let ctx = egui::Context::default();
        studio.show_midi_effect_lane(&ctx, 1, second, 2);
        studio.show_midi_effect_lane(&ctx, 1, second, 2);
        let selection = studio.editor_selection();
        studio
            .history
            .observe(&mut studio.project, selection.clone(), false);
        studio.apply_midi_fx_edit(1, second, MidiFxEdit::Earlier);
        studio
            .history
            .observe(&mut studio.project, selection, false);
        assert_eq!(studio.project.tracks[0].midi_effects[0].uid, second);
        studio.history_step(false);
        assert_eq!(studio.project.tracks[0].midi_effects[0].uid, first);
        studio.history_step(true);
        assert_eq!(studio.project.tracks[0].midi_effects[0].uid, second);
        assert_eq!(studio.midi_fx_editor.selected, Some((1, second)));

        let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
        let reopened = daw_core::load_project_bytes(&bytes).unwrap().project;
        let track = &reopened.tracks[0];
        assert!((track.midi_effects[0].value(2) - 0.5).abs() < 1e-6);
        assert!((track.midi_effects[1].value(2) - 0.8).abs() < 1e-6);
        let lanes = studio.automation_lanes_mut(1).unwrap();
        assert_eq!(lanes.len(), 1);
        assert_eq!(lanes[0].target, target);
        assert_eq!(lanes[0].points.len(), 1);
        assert_eq!(reopened, studio.project);

        studio.apply_midi_fx_edit(1, second, MidiFxEdit::Remove);
        assert_eq!(studio.midi_fx_editor.selected, Some((1, first)));
        studio.apply_midi_fx_edit(1, second, MidiFxEdit::Bypass);
        assert!(studio.project.tracks[0].midi_effects[0].enabled);
        studio.apply_midi_fx_edit(1, first, MidiFxEdit::Remove);
        assert!(studio.project.tracks[0].midi_effects.is_empty());
        assert_eq!(studio.midi_fx_editor.selected, None);
        assert_eq!(studio.automation_lanes_mut(1).unwrap()[0].target, target);
    }

    #[test]
    fn midi_fx_editor_keeps_library_destinations_capacity_and_take_lock() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks = vec![
            Track::new(1, "MIDI", TrackKind::Midi),
            Track::new(2, "Audio", TrackKind::Audio),
        ];
        studio.apply_library_drop(Some(2), LibraryItem::MidiEffect(MidiEffectKind::Arp));
        assert!(studio.project.tracks[1].midi_effects.is_empty());
        for kind in MIDI_FX_DEVICES {
            studio.apply_library_drop(Some(1), LibraryItem::MidiEffect(kind));
        }
        studio.apply_library_drop(Some(1), LibraryItem::MidiEffect(MidiEffectKind::Arp));
        let effects = &studio.project.tracks[0].midi_effects;
        assert_eq!(effects.len(), MIDI_FX_DEVICES.len());
        let uid = effects[0].uid;
        studio.midi_take = Some(MidiTake::new(
            1,
            0,
            48_000,
            studio.project.tempo_map.clone(),
        ));
        let before = studio.project.clone();
        let ctx = egui::Context::default();
        for edit in [
            MidiFxEdit::Set(2, 0.1),
            MidiFxEdit::Bypass,
            MidiFxEdit::Later,
            MidiFxEdit::Remove,
        ] {
            studio.apply_midi_fx_edit(1, uid, edit);
        }
        studio.show_midi_effect_lane(&ctx, 1, uid, 2);
        assert_eq!(studio.project, before);
    }

    #[test]
    fn midi_fx_preview_has_twelve_dynamic_steps_without_editing_the_project() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks = vec![Track::new(1, "MIDI", TrackKind::Midi)];
        studio.selected_track = Some(1);
        studio.add_midi_effect(MidiEffectKind::Arp);
        studio.project.tracks[0].midi_effects[0].params.truncate(1);
        let before = studio.project.clone();
        let effect = &before.tracks[0].midi_effects[0];
        let clock = MidiFxPreviewClock::from_project(&before);
        let steps = midi_fx_arp_steps(effect, &effect.param_values(), clock);
        assert_eq!(steps[0].notes, [48]);
        assert_eq!(steps[1].notes, [52]);
        assert_eq!(steps[2].notes, [55]);
        assert_eq!(steps[11].start, steps[0].duration * 11);

        studio.dirty = false;
        studio.fx_rebuild_pending = false;
        let ctx = eg_test_context();
        for height in [110.0, 300.0, 580.0] {
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    studio.draw_midi_fx_chain(ui, height);
                });
            });
            assert!(!output.shapes.is_empty());
        }
        assert_eq!(studio.project, before);
        assert!(!studio.dirty && !studio.fx_rebuild_pending);
    }
}
