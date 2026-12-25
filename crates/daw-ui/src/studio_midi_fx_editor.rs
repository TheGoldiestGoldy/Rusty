// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

/// Wide enough for a preview beside two columns of controls.
pub(super) const MIDI_FX_BOX_WIDTH: f32 = 640.0;
const PREVIEW_WIDTH: f32 = 260.0;

/// What one MIDI effect's box shows. Never saved.
#[derive(Default)]
pub(super) struct MidiFxFace {
    bank: usize,
    pub(super) preview_started: Option<Instant>,
    pub(super) preview_visible: bool,
    pub(super) preview_step: usize,
}

#[derive(Default)]
pub(super) struct MidiFxEditor {
    faces: HashMap<u64, MidiFxFace>,
    /// The effect that was just added, until its box has scrolled into view.
    pub(super) reveal: Option<(u64, u64)>,
}

impl MidiFxEditor {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn begin_frame(&mut self, project: &Project) {
        self.faces.retain(|uid, _| {
            let mut effects = project.tracks.iter().flat_map(|track| &track.midi_effects);
            effects.any(|effect| effect.uid == *uid)
        });
        for face in self.faces.values_mut() {
            face.preview_visible = false;
        }
    }

    /// A preview nobody can see must not keep the window repainting.
    pub(super) fn stop_hidden_previews(&mut self) {
        for face in self.faces.values_mut() {
            if !face.preview_visible {
                face.preview_started = None;
            }
        }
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
    /// Whether this is the effect that was just added. Answers once.
    pub(super) fn take_midi_fx_reveal(&mut self, track_id: u64, index: usize) -> bool {
        let uid = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.midi_effects.get(index))
            .map(|effect| effect.uid);
        let reveal = self.midi_fx_editor.reveal;
        let found = reveal.is_some() && reveal == uid.map(|uid| (track_id, uid));
        if found {
            self.midi_fx_editor.reveal = None;
        }
        found
    }

    /// One MIDI effect: what it does to a few notes, and its controls.
    pub(super) fn draw_midi_fx_box(&mut self, ui: &mut egui::Ui, track_id: u64, index: usize) {
        let editing = !self.audio_take_present() && !self.midi_take_present();
        let Some((effect, count)) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| {
                let effect = track.midi_effects.get(index)?.clone();
                Some((effect, track.midi_effects.len()))
            })
        else {
            return;
        };
        let uid = effect.uid;
        let target = PresetTarget::Midi {
            track: track_id,
            uid,
        };
        let presets = self.preset_info(target, editing);
        let clock = MidiFxPreviewClock::from_project(&self.project);
        let mut edits = Vec::new();
        let mut lane = None;
        let mut preset_action = None;
        device_header(ui, false, |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(editing, |ui| {
                    let label = if effect.enabled { "on" } else { "bypass" };
                    if eg_key(
                        ui,
                        ("midi-fx-power", uid),
                        Vec2::new(56.0, 22.0),
                        label,
                        effect.enabled,
                        EgKeyStyle::Toggle,
                    )
                    .help("POWER", "turn this midi effect on, or bypass it.")
                    .clicked()
                    {
                        edits.push(MidiFxEdit::Bypass);
                    }
                    if ui
                        .button("remove")
                        .help("REMOVE", "remove this device. undo restores it.")
                        .clicked()
                    {
                        edits.push(MidiFxEdit::Remove);
                    }
                    for (allowed, label, hint, edit) in [
                        (
                            index + 1 < count,
                            "▶",
                            "move later in the chain.",
                            MidiFxEdit::Later,
                        ),
                        (
                            index > 0,
                            "◀",
                            "move earlier in the chain.",
                            MidiFxEdit::Earlier,
                        ),
                    ] {
                        if ui
                            .add_enabled(allowed, egui::Button::new(label))
                            .help("DEVICE ORDER", hint)
                            .clicked()
                        {
                            edits.push(edit);
                        }
                    }
                });
                if let Some(info) = &presets {
                    ui.menu_button("presets", |ui| {
                        ui.set_width(280.0);
                        preset_action = preset_strip_ui(ui, info);
                    })
                    .response
                    .help(
                        "PRESETS",
                        "browse, save, favourite or compare two settings.",
                    );
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!("{:02}", index + 1))
                            .font(eg_mono(11.0))
                            .color(EG_ASH),
                    );
                    let title = device_title(midi_fx_title(effect.kind));
                    ui.add(egui::Label::new(title).truncate());
                });
            });
        });
        let face = self.midi_fx_editor.faces.entry(uid).or_default();
        ui.push_id(("midi-fx", uid), |ui| {
            let room = ui.available_size();
            let controls = room.x - PREVIEW_WIDTH - BOX_PAD;
            ui.spacing_mut().item_spacing.x = BOX_PAD;
            ui.horizontal_top(|ui| {
                midi_fx_column(ui, Vec2::new(PREVIEW_WIDTH, room.y), |ui| {
                    midi_fx_preview(ui, face, &effect, clock);
                });
                midi_fx_column(ui, Vec2::new(controls, room.y), |ui| {
                    midi_fx_controls(ui, face, &effect, editing, &mut edits, &mut lane);
                });
            });
        });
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
                if let Some(face) = self.midi_fx_editor.faces.get_mut(&uid) {
                    face.preview_started = None;
                }
            }
            MidiFxEdit::Earlier if position > 0 => effects.swap(position, position - 1),
            MidiFxEdit::Later if position + 1 < effects.len() => {
                effects.swap(position, position + 1)
            }
            MidiFxEdit::Remove => {
                effects.remove(position);
                self.midi_fx_editor.faces.remove(&uid);
            }
            MidiFxEdit::Earlier | MidiFxEdit::Later => return,
        }
        self.dirty = true;
        self.fx_rebuild_pending = true;
    }
}

fn midi_fx_column(ui: &mut egui::Ui, size: Vec2, draw: impl FnOnce(&mut egui::Ui)) {
    let layout = egui::Layout::top_down(egui::Align::Min);
    ui.allocate_ui_with_layout(size, layout, |ui| {
        ui.set_width(size.x);
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
        draw(ui);
    });
}

fn midi_fx_controls(
    ui: &mut egui::Ui,
    face: &mut MidiFxFace,
    effect: &MidiEffect,
    editing: bool,
    edits: &mut Vec<MidiFxEdit>,
    lane: &mut Option<u16>,
) {
    let banks = midi_fx_banks(effect.kind);
    face.bank = face.bank.min(banks.len() - 1);
    ui.horizontal(|ui| {
        for (index, (bank, _)) in banks.iter().enumerate() {
            ui.selectable_value(&mut face.bank, index, *bank);
        }
    });
    let values = effect.param_values();
    for row in banks[face.bank].1.chunks(2) {
        ui.columns(2, |areas| {
            for (area, &param) in areas.iter_mut().zip(row) {
                area.add_enabled_ui(editing, |ui| {
                    let value = values[usize::from(param)];
                    if let Some(value) = midi_fx_control(ui, effect.kind, param, value, lane) {
                        edits.push(MidiFxEdit::Set(param, value));
                    }
                });
            }
        });
    }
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
        let discrete = info.unit == ParamUnit::Boolean
            || (info.taper == ParamTaper::Stepped && info.max - info.min <= 24.0);
        let frame = eg_panel_frame().fill(EG_CARBON);
        frame
            .inner_margin(egui::Margin::symmetric(8, 3))
            .show(ui, |ui| {
                ui.set_min_height(56.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("A")
                            .on_hover_text(format!("show {} automation in arrangement", info.name))
                            .clicked()
                        {
                            *lane = Some(param);
                        }
                        if discrete
                            && ui
                                .small_button("reset")
                                .on_hover_text(format!("reset {} to default", info.name))
                                .clicked()
                        {
                            value = info.default;
                            changed = true;
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let name = egui::RichText::new(info.name)
                                .font(eg_ui(12.0))
                                .color(EG_BONE);
                            ui.add(egui::Label::new(name).truncate());
                        });
                    });
                });
                ui.horizontal(|ui| {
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
                        let response = eg_knob_wired(ui, &mut normalized, 28.0, false, color);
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
        studio.apply_midi_fx_edit(1, second, MidiFxEdit::Bypass);
        assert!(studio.project.tracks[0].midi_effects[0].enabled);
        studio.apply_midi_fx_edit(1, first, MidiFxEdit::Remove);
        assert!(studio.project.tracks[0].midi_effects.is_empty());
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
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.draw_midi_fx_box(ui, 1, 0));
        });
        assert!(!output.shapes.is_empty());
        assert_eq!(studio.project, before);
        assert!(!studio.dirty && !studio.fx_rebuild_pending);
    }
}
