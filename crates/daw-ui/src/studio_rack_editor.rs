// SPDX-License-Identifier: GPL-3.0-or-later
use daw_core::device_rack::{MAX_RACK_CHAINS, MacroMapping, RackChain};

enum RackEdit {
    AddChain,
    ChoosePlugin {
        chain: u64,
        instrument: bool,
    },
    LoadPluginParameters,
    PluginValue {
        uid: u64,
        param: u32,
        value: Option<f64>,
        commit: bool,
    },
    SetInstrument {
        chain: u64,
        instrument: Box<BuiltinInstrument>,
    },
    AddEffect {
        chain: u64,
        kind: BuiltinEffectKind,
    },
    Mix {
        chain: u64,
        level: f32,
        pan: f32,
        mute: bool,
        solo: bool,
    },
    Zones {
        chain: u64,
        selector: Option<[u8; 2]>,
        key: Option<[u8; 2]>,
        velocity: Option<[u8; 2]>,
    },
    Assign {
        control: usize,
        target: MacroTarget,
    },
    Range {
        control: usize,
        mapping: MacroMapping,
    },
    Remove {
        control: usize,
        target: MacroTarget,
    },
    EffectValue {
        uid: u64,
        param: u16,
        value: f32,
    },
    EffectStructural {
        uid: u64,
        param: u16,
        value: f32,
    },
}

fn rack_chain_mut(rack: &mut DeviceRack, uid: u64) -> Result<&mut RackChain, &'static str> {
    rack.chains
        .iter_mut()
        .find(|chain| chain.uid == uid)
        .ok_or("rack chain not found")
}

impl Studio {
    fn create_channel_instrument_rack(&mut self, track_id: u64) -> Result<(), &'static str> {
        if self.recorder.is_some() || self.midi_take.is_some() {
            return Err("finish the take before changing the rack");
        }
        let track = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .ok_or("track not found")?;
        if !track_can_create_instrument_rack(track) {
            return Err("an instrument rack needs an empty MIDI instrument slot");
        }
        self.project.create_instrument_rack(track_id)?;
        self.dirty = true;
        self.fx_rebuild_pending = true;
        Ok(())
    }

    fn apply_rack_edit(
        &mut self,
        track_id: u64,
        rack_uid: u64,
        edit: RackEdit,
    ) -> Result<(), &'static str> {
        if self.recorder.is_some() || self.midi_take.is_some() {
            return Err("finish the take before changing the rack");
        }
        let live_parameter = matches!(&edit, RackEdit::EffectValue { .. });
        match edit {
            RackEdit::ChoosePlugin { chain, instrument } => {
                self.plugin_windows.picker = true;
                self.plugin_windows.picker_rack = Some(PluginInsertTarget {
                    track_id,
                    position: DeviceInsertPosition::Auto,
                    rack: Some(RackPluginPlacement {
                        rack_uid,
                        chain_uid: chain,
                        instrument,
                    }),
                });
                return Ok(());
            }
            RackEdit::LoadPluginParameters => {
                self.start_monitor_driver();
                return Ok(());
            }
            RackEdit::PluginValue {
                uid,
                param,
                value,
                commit,
            } => {
                let control = self
                    .rack_plugin_control(track_id, uid)
                    .ok_or("the plug-in worker is unavailable")?;
                if value.is_some_and(|value| !control.set_param(param, value)) {
                    return Err("the plug-in could not take the parameter value");
                }
                self.dirty = true;
                self.presets.current.remove(
                    &PresetTarget::Rack {
                        track: track_id,
                        uid: rack_uid,
                    }
                    .key(),
                );
                if commit {
                    self.capture_live_plugin_state(track_id);
                }
                return Ok(());
            }
            RackEdit::AddChain => self.project.add_rack_chain(track_id, rack_uid)?,
            RackEdit::Assign { control, target } => {
                self.project
                    .map_rack_parameter(track_id, rack_uid, control, target)?;
            }
            edit => self.project.edit_rack(track_id, rack_uid, |rack| {
                match edit {
                    RackEdit::SetInstrument { chain, instrument } => {
                        let chain = rack_chain_mut(rack, chain)?;
                        if !matches!(chain.instrument, Some(RackInstrument::Sine)) {
                            return Err("the branch already has an instrument");
                        }
                        chain.instrument = Some(RackInstrument::Native(instrument));
                    }
                    RackEdit::AddEffect { chain, kind } => {
                        rack_chain_mut(rack, chain)?
                            .devices
                            .push(RackDevice::Builtin(Box::new(BuiltinEffect::new(kind))));
                    }
                    RackEdit::Mix {
                        chain,
                        level,
                        pan,
                        mute,
                        solo,
                    } => {
                        let chain = rack_chain_mut(rack, chain)?;
                        (chain.volume, chain.pan, chain.mute, chain.solo) =
                            (level, pan, mute, solo);
                    }
                    RackEdit::Zones {
                        chain,
                        selector,
                        key,
                        velocity,
                    } => {
                        let chain = rack_chain_mut(rack, chain)?;
                        (chain.selector_zone, chain.key_zone, chain.velocity_zone) =
                            (selector, key, velocity);
                    }
                    RackEdit::Range { control, mapping } => {
                        let existing = rack.macros[control]
                            .mappings
                            .iter_mut()
                            .find(|existing| existing.target == mapping.target)
                            .ok_or("macro mapping not found")?;
                        *existing = mapping;
                    }
                    RackEdit::Remove { control, target } => rack.macros[control]
                        .mappings
                        .retain(|mapping| mapping.target != target),
                    RackEdit::EffectValue { uid, param, value } => {
                        if rack.has_mapping(MacroTarget::Native { uid, param }) {
                            return Err("the macro owns this parameter");
                        }
                        rack.visit_audio_effects_mut(&mut |effect| {
                            if effect.uid == uid {
                                effect.set_param_value(param, value);
                            }
                        });
                    }
                    RackEdit::EffectStructural { uid, param, value } => {
                        let target = MacroTarget::Native { uid, param };
                        // Legacy mappings to structural parameters remain saved
                        // and validated, but never compile into active macro
                        // destinations. Only an active assignable mapping owns
                        // the value; keep legacy mappings intact and allow the
                        // direct structural edit.
                        if rack.has_mapping(target) && rack.has_assignable_target(target) {
                            return Err("the macro owns this parameter");
                        }
                        let mut found = false;
                        rack.visit_audio_effects_mut(&mut |effect| {
                            if effect.uid == uid {
                                found = effect.set_param_value(param, value);
                            }
                        });
                        if !found {
                            return Err("the structural effect parameter is unavailable");
                        }
                    }
                    RackEdit::AddChain
                    | RackEdit::Assign { .. }
                    | RackEdit::ChoosePlugin { .. }
                    | RackEdit::LoadPluginParameters
                    | RackEdit::PluginValue { .. } => unreachable!("handled above"),
                }
                Ok(())
            })?,
        }
        self.dirty = true;
        self.presets.current.remove(
            &PresetTarget::Rack {
                track: track_id,
                uid: rack_uid,
            }
            .key(),
        );
        if live_parameter {
            self.push_effect_params(track_id);
        } else {
            self.fx_rebuild_pending = true;
        }
        Ok(())
    }
}

fn track_can_create_instrument_rack(track: &Track) -> bool {
    track.kind == TrackKind::Midi
        && track.frozen.is_none()
        && track.instrument.is_none()
        && track.live_inserts.is_empty()
        && Studio::instrument_rack(track).is_none()
        && track
            .effects
            .iter()
            .all(|effect| effect.sidechain.is_none())
        && track.racks.iter().all(native_rack_supported)
}

fn rack_editor(
    ui: &mut egui::Ui,
    rack: &DeviceRack,
    enabled: bool,
    plugin_control: impl Fn(u64) -> Option<LivePluginControl>,
) -> Option<RackEdit> {
    let mut edit = None;
    for chain in &rack.chains {
        egui::CollapsingHeader::new(&chain.name)
            .id_salt(chain.uid)
            .show(ui, |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    rack_chain_controls(ui, rack.kind, chain, &mut edit);
                    ui.menu_button("add effect", |ui| { eg_menu_body(ui);
                        if ui.button("plug-in…").clicked() {
                            edit = Some(RackEdit::ChoosePlugin {
                                chain: chain.uid,
                                instrument: false,
                            });
                            ui.close();
                        }
                        for kind in BUILTIN_EFFECTS {
                            if ui.button(kind.label()).clicked() {
                                edit = Some(RackEdit::AddEffect {
                                    chain: chain.uid,
                                    kind,
                                });
                                ui.close();
                            }
                        }
                    });
                });
                if let Some(instrument) = &chain.instrument {
                    ui.weak(match instrument {
                        RackInstrument::Sine => "sine",
                        RackInstrument::Native(device) => &device.preset,
                        RackInstrument::Plugin(device) => &device.class_id,
                        RackInstrument::Rack(_) => "instrument rack",
                    });
                    if matches!(instrument, RackInstrument::Sine) {
                        ui.add_enabled_ui(enabled, |ui| {
                            ui.menu_button("choose instrument", |ui| { eg_menu_body(ui);
                                if ui.button("plug-in…").clicked() {
                                    edit = Some(RackEdit::ChoosePlugin {
                                        chain: chain.uid,
                                        instrument: true,
                                    });
                                    ui.close();
                                }
                                let mut choose = |instrument| {
                                    edit = Some(RackEdit::SetInstrument {
                                        chain: chain.uid,
                                        instrument: Box::new(instrument),
                                    });
                                };
                                for kind in daw_engine::NativeKind::ALL {
                                    if ui.button(kind.code()).clicked() {
                                        let preset = &kind.presets()[0];
                                        choose(BuiltinInstrument::native(
                                            kind.bank(),
                                            preset.name,
                                            preset.values.to_vec(),
                                        ));
                                        ui.close();
                                    }
                                }
                                if ui.button("LNF-1").clicked() {
                                    choose(BuiltinInstrument::lnf1(
                                        *daw_engine::Lnf1Params::default().values(),
                                    ));
                                    ui.close();
                                }
                                if ui.button("Drum Rack").clicked() {
                                    choose(BuiltinInstrument::drum_rack(default_drum_rack()));
                                    ui.close();
                                }
                            });
                        });
                    }
                    if let RackInstrument::Plugin(plugin) = instrument {
                        rack_plugin_editor(
                            ui,
                            rack,
                            plugin,
                            enabled,
                            plugin_control(plugin.uid),
                            &mut edit,
                        );
                    }
                }
                for device in &chain.devices {
                    match device {
                        RackDevice::Builtin(effect) => {
                            rack_child_editor(ui, rack, effect, enabled, &mut edit)
                        }
                        RackDevice::Plugin(plugin) => rack_plugin_editor(
                            ui,
                            rack,
                            plugin,
                            enabled,
                            plugin_control(plugin.uid),
                            &mut edit,
                        ),
                        RackDevice::Rack(nested) => {
                            ui.weak(format!("rack · {} chains", nested.chains.len()));
                        }
                    }
                }
            });
    }
    if ui
        .add_enabled(
            enabled && rack.chains.len() < MAX_RACK_CHAINS,
            egui::Button::new("add chain"),
        )
        .clicked()
    {
        edit = Some(RackEdit::AddChain);
    }
    if rack
        .macros
        .iter()
        .any(|control| !control.mappings.is_empty())
    {
        egui::CollapsingHeader::new("macro mappings")
            .id_salt(("macro_mappings", rack.uid))
            .show(ui, |ui| {
                ui.add_enabled_ui(enabled, |ui| rack_mapping_editor(ui, rack, &mut edit));
            });
    }
    edit
}

fn rack_plugin_editor(
    ui: &mut egui::Ui,
    rack: &DeviceRack,
    plugin: &ClapLiveInsert,
    enabled: bool,
    control: Option<LivePluginControl>,
    edit: &mut Option<RackEdit>,
) {
    egui::CollapsingHeader::new(&plugin.class_id)
        .id_salt(plugin.uid)
        .show(ui, |ui| {
            let Some(control) = control else {
                if ui
                    .add_enabled(
                        enabled && plugin.enabled,
                        egui::Button::new("load parameters"),
                    )
                    .clicked()
                {
                    *edit = Some(RackEdit::LoadPluginParameters);
                }
                return;
            };
            let Some((loaded, params)) =
                control.with_params(|table| (table.loaded, table.params.clone()))
            else {
                return;
            };
            if !loaded {
                ui.weak("loading parameters…");
                return;
            }
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for param in params.iter().filter(|param| !param.info.hidden()) {
                            let target = MacroTarget::Plugin {
                                uid: plugin.uid,
                                param: param.info.id,
                            };
                            let writable =
                                enabled && !param.info.read_only() && !rack.has_mapping(target);
                            let mut value = param.value as f32;
                            ui.allocate_ui_with_layout(
                                Vec2::new(73.0, 60.0),
                                egui::Layout::top_down(egui::Align::Center),
                                |ui| {
                                    ui.set_width(73.0);
                                    let response = ui
                                        .add_enabled_ui(writable, |ui| {
                                            eg_knob(ui, &mut value, 30.0, false)
                                        })
                                        .inner;
                                    ui.label(eg_legend(&param.info.name))
                                        .on_hover_text(&param.text);
                                    if writable
                                        && (response.changed()
                                            || response.drag_stopped()
                                            || response.double_clicked())
                                    {
                                        let value = if response.double_clicked() {
                                            Some(param.info.default_normalized())
                                        } else {
                                            response.changed().then_some(f64::from(value))
                                        };
                                        *edit = Some(RackEdit::PluginValue {
                                            uid: plugin.uid,
                                            param: param.info.id,
                                            value,
                                            commit: response.drag_stopped() || !response.dragged(),
                                        });
                                    }
                                    if enabled && param.info.automatable() {
                                        // Label stays available when a macro owns the knob.
                                        ui.interact(
                                            response.rect,
                                            response.id.with("macro"),
                                            egui::Sense::click(),
                                        )
                                        .context_menu(
                                            |ui| { eg_menu_body(ui);
                                                for control in 0..MACRO_COUNT {
                                                    if ui
                                                        .button(format!(
                                                            "map to macro {}",
                                                            control + 1
                                                        ))
                                                        .clicked()
                                                    {
                                                        *edit = Some(RackEdit::Assign {
                                                            control,
                                                            target,
                                                        });
                                                        ui.close();
                                                    }
                                                }
                                            },
                                        );
                                    }
                                },
                            );
                        }
                    });
                });
        });
}

fn rack_chain_controls(
    ui: &mut egui::Ui,
    kind: RackKind,
    chain: &RackChain,
    edit: &mut Option<RackEdit>,
) {
    let (mut level, mut pan, mut mute, mut solo) =
        (chain.volume, chain.pan, chain.mute, chain.solo);
    ui.horizontal_wrapped(|ui| {
        let level_text = format!("{:.0}%", level * 100.0);
        let mut changed = eg_param_knob(ui, "chain-level", &mut level, 0.0..=2.0, 1.0, "level", &level_text, false)
            .changed();
        let pan_text = if pan.abs() < 0.02 { "C".to_owned() } else if pan < 0.0 {
            format!("L{:.0}", -pan * 100.0) } else { format!("R{:.0}", pan * 100.0) };
        changed |= eg_param_knob(ui, "chain-pan", &mut pan, -1.0..=1.0, 0.0, "pan", &pan_text, false)
            .changed();
        changed |= ui.toggle_value(&mut mute, "mute").changed();
        changed |= ui.toggle_value(&mut solo, "solo").changed();
        if changed {
            *edit = Some(RackEdit::Mix {
                chain: chain.uid,
                level,
                pan,
                mute,
                solo,
            });
        }
    });
    let selector = rack_zone(ui, "selector range", chain.selector_zone);
    let (key, velocity) = if kind == RackKind::Instrument {
        (
            rack_zone(ui, "key range", chain.key_zone),
            rack_zone(ui, "velocity range", chain.velocity_zone),
        )
    } else {
        (None, None)
    };
    if (selector, key, velocity) != (chain.selector_zone, chain.key_zone, chain.velocity_zone) {
        *edit = Some(RackEdit::Zones {
            chain: chain.uid,
            selector,
            key,
            velocity,
        });
    }
}

fn rack_zone(ui: &mut egui::Ui, label: &str, zone: Option<[u8; 2]>) -> Option<[u8; 2]> {
    let mut active = zone.is_some();
    let [mut start, mut end] = zone.unwrap_or([0, 127]);
    ui.horizontal(|ui| {
        ui.checkbox(&mut active, label);
        if active {
            ui.add(egui::DragValue::new(&mut start).range(0..=end));
            ui.add(egui::DragValue::new(&mut end).range(start..=127));
        }
    });
    active.then_some([start, end])
}

fn rack_child_editor(
    ui: &mut egui::Ui,
    rack: &DeviceRack,
    effect: &BuiltinEffect,
    enabled: bool,
    edit: &mut Option<RackEdit>,
) {
    egui::CollapsingHeader::new(effect.kind.label())
        .id_salt(effect.uid)
        .show(ui, |ui| {
            let values = effect.param_values();
            ui.horizontal_wrapped(|ui| {
                for info in daw_core::params::effect_param_infos(effect.kind) {
                    if !daw_engine::effects::supports_native_effect_automation(
                        effect.kind,
                        info.index,
                    ) {
                        continue;
                    }
                    let target = MacroTarget::Native {
                        uid: effect.uid,
                        param: info.index,
                    };
                    let mut value = info.normalize(values[usize::from(info.index)]);
                    let owner = rack.macros.iter().find_map(|control| {
                        control
                            .mappings
                            .iter()
                            .find(|mapping| mapping.target == target)
                            .map(|mapping| mapping.map(control.value))
                    });
                    if let Some(mapped) = owner {
                        value = mapped;
                    }
                    ui.allocate_ui_with_layout(
                        Vec2::new(56.0, 62.0),
                        egui::Layout::top_down(egui::Align::Center),
                        |ui| {
                            ui.set_width(56.0);
                            let response = ui
                                .add_enabled_ui(enabled && owner.is_none(), |ui| {
                                    eg_knob(ui, &mut value, 30.0, false)
                                })
                                .inner;
                            let label = ui.add(
                                egui::Label::new(eg_legend(info.name))
                                    .truncate()
                                    .sense(egui::Sense::click()),
                            );
                            let response = (response | label)
                                .on_hover_text(automation_device_value_text(info, value));
                            if response.changed() {
                                *edit = Some(RackEdit::EffectValue {
                                    uid: effect.uid,
                                    param: info.index,
                                    value: info.denormalize(value),
                                });
                            }
                            if enabled {
                                response.context_menu(|ui| { eg_menu_body(ui);
                                    for control in 0..MACRO_COUNT {
                                        if ui
                                            .button(format!("map to macro {}", control + 1))
                                            .clicked()
                                        {
                                            *edit = Some(RackEdit::Assign { control, target });
                                            ui.close();
                                        }
                                    }
                                });
                            }
                        },
                    );
                }
            });
            // Structural device parameters (for example the flanger's
            // through-zero reference delay) are not macro destinations and
            // cannot be glided in the live bank; expose them as direct controls
            // that request the normal structural rebuild.
            ui.horizontal_wrapped(|ui| {
                for info in daw_core::params::effect_param_infos(effect.kind) {
                    if daw_engine::effects::supports_native_effect_automation(effect.kind, info.index) {
                        continue;
                    }
                    let value = values[usize::from(info.index)];
                    if info.unit == daw_core::params::ParamUnit::Boolean {
                        let label = info.name.to_lowercase();
                        let width = (14.0 + 7.0 * label.chars().count() as f32).max(64.0);
                        let response = ui
                            .add_enabled_ui(enabled, |ui| {
                                eg_key(
                                    ui,
                                    ("rack-structural", effect.uid, info.index),
                                    Vec2::new(width, 22.0),
                                    &label,
                                    value >= 0.5,
                                    EgKeyStyle::Toggle,
                                )
                            })
                            .inner
                            .help(
                                &info.name.to_uppercase(),
                                "structural: changes the reported latency and rebuilds the graph.",
                            );
                        if enabled && response.clicked() {
                            *edit = Some(RackEdit::EffectStructural {
                                uid: effect.uid,
                                param: info.index,
                                value: if value >= 0.5 { 0.0 } else { 1.0 },
                            });
                        }
                    } else {
                        let mut structural_value = value;
                        let label = info.name.to_lowercase();
                        let readout = automation_device_value_text(info, info.normalize(value));
                        let response = ui
                            .add_enabled_ui(enabled, |ui| {
                                eg_param_knob(
                                    ui,
                                    ("rack-structural", effect.uid, info.index),
                                    &mut structural_value,
                                    info.min..=info.max,
                                    info.default,
                                    &label,
                                    &readout,
                                    info.taper == daw_core::params::ParamTaper::Logarithmic,
                                )
                            })
                            .inner;
                        if enabled && response.changed() {
                            let value = if info.taper == daw_core::params::ParamTaper::Stepped {
                                structural_value.round()
                            } else {
                                structural_value
                            };
                            *edit = Some(RackEdit::EffectStructural {
                                uid: effect.uid,
                                param: info.index,
                                value: value.clamp(info.min, info.max),
                            });
                        }
                    }
                }
            });
        });
}

fn rack_mapping_editor(ui: &mut egui::Ui, rack: &DeviceRack, edit: &mut Option<RackEdit>) {
    for (control, data) in rack.macros.iter().enumerate() {
        for &mapping in &data.mappings {
            let label = match mapping.target {
                MacroTarget::Native { uid, param } => rack
                    .audio_effect(uid)
                    .and_then(|effect| {
                        daw_core::params::effect_param_info(effect.kind, param)
                            .map(|info| format!("{} · {}", effect.kind.label(), info.name))
                    })
                    .or_else(|| {
                        rack.rack(uid)
                            .and_then(|_| daw_core::params::rack_control_info(param))
                            .map(|info| info.name.into())
                    })
                    .unwrap_or_else(|| format!("parameter {param}")),
                MacroTarget::Plugin { param, .. } => format!("plug-in parameter {param}"),
            };
            ui.push_id((control, mapping.target), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("macro {} · {label}", control + 1));
                    let mut next = mapping;
                    let first = ui
                        .add(
                            egui::DragValue::new(&mut next.min)
                                .range(0.0..=1.0)
                                .speed(0.01),
                        )
                        .on_hover_text("value at the start of the macro");
                    let last = ui
                        .add(
                            egui::DragValue::new(&mut next.max)
                                .range(0.0..=1.0)
                                .speed(0.01),
                        )
                        .on_hover_text("value at the end of the macro");
                    if first.changed() || last.changed() {
                        *edit = Some(RackEdit::Range {
                            control,
                            mapping: next,
                        });
                    }
                    if ui.button("remove").clicked() {
                        *edit = Some(RackEdit::Remove {
                            control,
                            target: mapping.target,
                        });
                    }
                })
            });
        }
    }
}


#[cfg(test)]
mod rack_structural_editor_tests {
    use super::*;
    use daw_core::device_rack::{DeviceRack, RackChain, RackDevice, RackKind};

    trait RackDeviceBuiltin {
        fn builtin(&self) -> Option<&BuiltinEffect>;
    }
    impl RackDeviceBuiltin for RackDevice {
        fn builtin(&self) -> Option<&BuiltinEffect> {
            match self {
                RackDevice::Builtin(effect) => Some(effect),
                _ => None,
            }
        }
    }

    fn text_center(output: &egui::FullOutput, label: &str) -> Pos2 {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing rack text {label:?}"))
    }

    fn has_text(output: &egui::FullOutput, label: &str) -> bool {
        output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::epaint::Shape::Text(text) if text.galley.text() == label)
        })
    }

    fn knob_center_above_label(output: &egui::FullOutput, label: &str) -> Pos2 {
        let label_pos = text_center(output, label);
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Circle(circle)
                    if (circle.center.x - label_pos.x).abs() < 2.0
                        && circle.center.y < label_pos.y =>
                {
                    Some(circle.center)
                }
                _ => None,
            })
            .min_by(|a, b| {
                (label_pos.y - a.y).total_cmp(&(label_pos.y - b.y))
            })
            .unwrap_or_else(|| panic!("missing knob above rack label {label:?}"))
    }

    #[test]
    fn rack_gate_child_exposes_a_structural_lookahead_control() {
        let ctx = eg_test_context();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut rack = DeviceRack {
            uid: 1,
            kind: RackKind::Audio,
            selector: 0,
            chains: vec![RackChain::new(2)],
            macros: Default::default(),
        };
        let mut gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
        gate.uid = 3;
        gate.dynamics.gate_lookahead = 1.0;
        rack.chains[0]
            .devices
            .push(RackDevice::Builtin(Box::new(gate)));
        let effect = rack.chains[0].devices[0].builtin().unwrap();
        let mut edit = None;
        let screen_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0));
        let header_output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen_rect),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, true, &mut edit);
                });
            },
        );
        let header_pos = text_center(&header_output, "gate");
        let header_button = |pressed| egui::Event::PointerButton {
            pos: header_pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen_rect),
                events: vec![egui::Event::PointerMoved(header_pos), header_button(true)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, true, &mut edit);
                });
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen_rect),
                events: vec![egui::Event::PointerMoved(header_pos), header_button(false)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, true, &mut edit);
                });
            },
        );
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen_rect),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, true, &mut edit);
                });
            },
        );
        assert!(has_text(&output, "lookahead"));
        // The painted knob centre is also the centre of its allocated response
        // rectangle. Use that geometry instead of estimating from font metrics.
        let knob_pos = knob_center_above_label(&output, "lookahead");
        assert!(screen_rect.contains(knob_pos));
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen_rect),
                events: vec![egui::Event::PointerMoved(knob_pos)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, true, &mut edit);
                });
            },
        );
        edit = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen_rect),
                events: vec![
                    egui::Event::PointerMoved(knob_pos),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta: Vec2::new(0.0, 3.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, true, &mut edit);
                });
            },
        );
        let (param, value) = match edit {
            Some(RackEdit::EffectStructural { uid, param, value }) => {
                assert_eq!(uid, 3);
                (param, value)
            }
            _ => panic!("changing gate lookahead must emit a structural edit"),
        };
        assert_eq!(param, daw_core::EffectParam::GateLookahead as u16);
        assert!(value > 1.0 && value <= 5.0);

        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        let mut track = Track::new(1, "Gate", TrackKind::Audio);
        track.racks.push(rack);
        track.device_chain = Some(daw_core::TrackDeviceChain {
            effects: vec![daw_core::TrackEffectRef::Rack(1)],
            ..Default::default()
        });
        studio.project.tracks.push(track);
        studio.selected_track = Some(1);
        studio
            .apply_rack_edit(
                1,
                1,
                RackEdit::EffectStructural {
                    uid: 3,
                    param,
                    value,
                },
            )
            .unwrap();
        assert!(studio.fx_rebuild_pending, "structural rack edit rebuilds");
        assert_eq!(
            studio.project.tracks[0].racks[0]
                .audio_effect(3)
                .expect("rack gate")
                .dynamics
                .gate_lookahead,
            value
        );
    }

    #[test]
    fn rack_flanger_child_exposes_a_structural_through_zero_control() {
        let ctx = eg_test_context();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut rack = DeviceRack {
            uid: 1,
            kind: RackKind::Audio,
            selector: 0,
            chains: vec![RackChain::new(2)],
            macros: Default::default(),
        };
        let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        flanger.uid = 3;
        rack.chains[0]
            .devices
            .push(RackDevice::Builtin(Box::new(flanger)));
        let chain = &rack.chains[0];
        let effect = chain.devices[0].builtin().unwrap();

        let mut edit = None;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, true, &mut edit);
                });
            },
        );
        let pos = text_center(&output, "FLANGER");
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
                events: vec![egui::Event::PointerMoved(pos), button(true)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, true, &mut edit);
                });
            },
        );
        let _ = output;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
                events: vec![egui::Event::PointerMoved(pos), button(false)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, true, &mut edit);
                });
            },
        );
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, true, &mut edit);
                });
            },
        );
        assert!(
            has_text(&output, "through zero"),
            "rack child must expose the structural through-zero control"
        );
        let key_pos = text_center(&output, "through zero");
        let button = |pressed| egui::Event::PointerButton {
            pos: key_pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
                events: vec![egui::Event::PointerMoved(key_pos), button(true)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, true, &mut edit);
                });
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
                events: vec![egui::Event::PointerMoved(key_pos), button(false)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, true, &mut edit);
                });
            },
        );
        match edit {
            Some(RackEdit::EffectStructural { uid, param, value }) => {
                assert_eq!(uid, 3);
                assert_eq!(param, daw_core::EffectParam::FlangerThroughZero as u16);
                assert_eq!(value, 1.0);
            }
            _ => panic!("clicking through zero must emit a structural edit"),
        }

        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        let mut track = Track::new(1, "Mod", TrackKind::Audio);
        track.racks.push(rack);
        track.device_chain = Some(daw_core::TrackDeviceChain {
            effects: vec![daw_core::TrackEffectRef::Rack(1)],
            ..Default::default()
        });
        studio.project.tracks.push(track);
        studio.selected_track = Some(1);
        studio
            .apply_rack_edit(
                1,
                1,
                RackEdit::EffectStructural {
                    uid: 3,
                    param: daw_core::EffectParam::FlangerThroughZero as u16,
                    value: 1.0,
                },
            )
            .unwrap();
        assert!(studio.fx_rebuild_pending, "structural rack edit rebuilds");
        let effect = studio.project.tracks[0].racks[0]
            .audio_effect(3)
            .expect("rack flanger");
        assert!(effect.beat.flanger.through_zero);
        studio.compiled_graph_with_live(false).unwrap();
    }

    #[test]
    fn disabled_rack_structural_key_does_not_emit_an_edit() {
        let ctx = eg_test_context();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut rack = DeviceRack {
            uid: 1,
            kind: RackKind::Audio,
            selector: 0,
            chains: vec![RackChain::new(2)],
            macros: Default::default(),
        };
        let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        flanger.uid = 3;
        rack.chains[0]
            .devices
            .push(RackDevice::Builtin(Box::new(flanger)));
        let chain = &rack.chains[0];
        let effect = chain.devices[0].builtin().unwrap();
        let mut edit = None;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, false, &mut edit);
                });
            },
        );
        let header = text_center(&output, "FLANGER");
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
                events: vec![egui::Event::PointerMoved(header), press(header, true)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, false, &mut edit);
                });
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
                events: vec![egui::Event::PointerMoved(header), press(header, false)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, false, &mut edit);
                });
            },
        );
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, false, &mut edit);
                });
            },
        );
        assert!(has_text(&output, "through zero"));
        let key = text_center(&output, "through zero");
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
                events: vec![egui::Event::PointerMoved(key), press(key, true)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, false, &mut edit);
                });
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
                events: vec![egui::Event::PointerMoved(key), press(key, false)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, false, &mut edit);
                });
            },
        );
        assert!(edit.is_none(), "disabled structural key must not emit an edit");
    }

    #[test]
    fn disabled_rack_numeric_structural_knob_does_not_emit_an_edit() {
        let ctx = eg_test_context();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut rack = DeviceRack {
            uid: 1,
            kind: RackKind::Audio,
            selector: 0,
            chains: vec![RackChain::new(2)],
            macros: Default::default(),
        };
        let mut gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
        gate.uid = 3;
        gate.dynamics.gate_lookahead = 1.0;
        rack.chains[0]
            .devices
            .push(RackDevice::Builtin(Box::new(gate)));
        let effect = rack.chains[0].devices[0].builtin().unwrap();
        let mut edit = None;
        let screen_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0));
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen_rect),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, false, &mut edit);
                });
            },
        );
        let header = text_center(&output, "gate");
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen_rect),
                events: vec![egui::Event::PointerMoved(header), press(header, true)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, false, &mut edit);
                });
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen_rect),
                events: vec![egui::Event::PointerMoved(header), press(header, false)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, false, &mut edit);
                });
            },
        );
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen_rect),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, false, &mut edit);
                });
            },
        );
        assert!(has_text(&output, "lookahead"));
        let knob_pos = knob_center_above_label(&output, "lookahead");
        assert!(screen_rect.contains(knob_pos));
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen_rect),
                events: vec![egui::Event::PointerMoved(knob_pos)],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, false, &mut edit);
                });
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen_rect),
                events: vec![
                    egui::Event::PointerMoved(knob_pos),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta: Vec2::new(0.0, 3.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rack_child_editor(ui, &rack, effect, false, &mut edit);
                });
            },
        );
        assert!(edit.is_none(), "disabled structural knob must not emit an edit");
    }

    fn legacy_structural_rack(
        kind: BuiltinEffectKind,
        param: u16,
        nested: bool,
    ) -> (DeviceRack, u64, MacroMapping) {
        let mut outer = DeviceRack {
            uid: 10,
            kind: RackKind::Audio,
            selector: 0,
            chains: vec![RackChain::new(11)],
            macros: Default::default(),
        };
        let mut effect = BuiltinEffect::new(kind);
        effect.uid = if nested { 15 } else { 12 };
        let mapping = MacroMapping {
            target: MacroTarget::Native {
                uid: effect.uid,
                param,
            },
            min: 0.25,
            max: 0.75,
        };
        if nested {
            let mut inner = DeviceRack {
                uid: 13,
                kind: RackKind::Audio,
                selector: 0,
                chains: vec![RackChain::new(14)],
                macros: Default::default(),
            };
            inner.chains[0]
                .devices
                .push(RackDevice::Builtin(Box::new(effect)));
            inner.macros[0].value = 0.4;
            inner.macros[0].mappings.push(mapping);
            outer.chains[0].devices.push(RackDevice::Rack(Box::new(inner)));
        } else {
            outer.chains[0]
                .devices
                .push(RackDevice::Builtin(Box::new(effect)));
            outer.macros[0].value = 0.4;
            outer.macros[0].mappings.push(mapping);
        }
        (outer, mapping.target.target_uid(), mapping)
    }

    trait MacroTargetUid {
        fn target_uid(self) -> u64;
    }
    impl MacroTargetUid for MacroTarget {
        fn target_uid(self) -> u64 {
            match self {
                MacroTarget::Native { uid, .. } | MacroTarget::Plugin { uid, .. } => uid,
            }
        }
    }

    fn assert_structural_edit_and_preserved_mapping(
        studio: &mut Studio,
        track_id: u64,
        rack_uid: u64,
        uid: u64,
        param: u16,
        value: f32,
        mapping: MacroMapping,
    ) {
        studio.fx_rebuild_pending = false;
        studio.dirty = false;
        studio
            .apply_rack_edit(
                track_id,
                rack_uid,
                RackEdit::EffectStructural { uid, param, value },
            )
            .expect("legacy inert structural mapping must not block a direct edit");
        assert!(studio.dirty, "direct structural edit marks the project dirty");
        assert!(
            studio.fx_rebuild_pending,
            "direct structural edit requests a graph rebuild"
        );
        let track = studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .expect("edited track");
        let rack = track
            .racks
            .iter()
            .find(|rack| rack.uid == rack_uid)
            .expect("edited rack");
        let (mapping_owner, stored) = if rack.macros[0].mappings.is_empty() {
            let nested = rack
                .nested_racks()
                .next()
                .expect("nested rack with legacy mapping");
            (nested, &nested.macros[0].mappings[0])
        } else {
            (rack, &rack.macros[0].mappings[0])
        };
        assert_eq!(*stored, mapping, "legacy mapping must be preserved");
        assert_eq!(mapping_owner.macros[0].value, 0.4);
        let effect = rack.audio_effect(uid).expect("edited effect");
        match param {
            60 => assert!(
                (effect.dynamics.gate_lookahead - value).abs() < 1e-6,
                "Gate lookahead applies"
            ),
            90 => assert!(effect.beat.flanger.through_zero, "Through Zero applies"),
            other => panic!("unexpected structural param {other}"),
        }
        assert!(
            mapping_owner.macro_destinations(0).is_empty(),
            "legacy structural mapping remains inert in compiled destinations"
        );
    }

    #[test]
    fn legacy_saved_project_structural_mapping_allows_direct_edit_and_rebuild() {
        for (kind, param, value, nested) in [
            (BuiltinEffectKind::Gate, 60_u16, 2.5_f32, false),
            (BuiltinEffectKind::Flanger, 90_u16, 1.0_f32, false),
            (BuiltinEffectKind::Gate, 60_u16, 3.0_f32, true),
        ] {
            let (rack, uid, mapping) = legacy_structural_rack(kind, param, nested);
            let mut project = Project::new("legacy structural", Tempo::default());
            let mut track = Track::new(1, "Audio", TrackKind::Audio);
            track.device_chain = Some(daw_core::TrackDeviceChain {
                effects: vec![daw_core::TrackEffectRef::Rack(10)],
                ..Default::default()
            });
            track.racks.push(rack);
            project.tracks.push(track);
            let saved = daw_core::project_to_json(&project, false).expect("legacy project saves");
            let loaded = load_project_bytes(&saved).expect("legacy project loads");
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = loaded.project;
            studio.selected_track = Some(1);
            assert_structural_edit_and_preserved_mapping(
                &mut studio, 1, 10, uid, param, value, mapping,
            );
        }
    }

    #[test]
    fn legacy_rack_preset_structural_mapping_round_trip_allows_direct_edit_and_rebuild() {
        for (kind, param, value) in [
            (BuiltinEffectKind::Gate, 60_u16, 2.25_f32),
            (BuiltinEffectKind::Flanger, 90_u16, 1.0_f32),
        ] {
            let (rack, _, mapping) = legacy_structural_rack(kind, param, false);
            let preset = daw_core::preset::rack_preset(&rack, "legacy structural rack");
            let bytes = serde_json::to_vec(&preset).expect("rack preset serializes");
            let loaded: daw_core::DevicePreset =
                serde_json::from_slice(&bytes).expect("rack preset loads");
            assert_eq!(
                loaded.validate().unwrap(),
                daw_core::preset::PresetFamily::Rack(RackKind::Audio)
            );
            let mut project = Project::new("preset structural", Tempo::default());
            let mut track = Track::new(1, "Audio", TrackKind::Audio);
            track.device_chain = Some(daw_core::TrackDeviceChain::default());
            project.tracks.push(track);
            let rack_uid = project
                .insert_rack_preset(1, loaded.rack.as_ref().expect("rack payload"))
                .expect("legacy rack preset inserts");
            let saved = daw_core::project_to_json(&project, false).expect("project resaves");
            let reloaded = load_project_bytes(&saved).expect("resaved project loads");
            let inserted = &reloaded.project.tracks[0].racks[0];
            let remapped = inserted.macros[0].mappings[0];
            let uid = remapped.target.target_uid();
            assert_ne!(uid, mapping.target.target_uid(), "preset target is remapped");
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = reloaded.project;
            studio.selected_track = Some(1);
            assert_structural_edit_and_preserved_mapping(
                &mut studio, 1, rack_uid, uid, param, value, remapped,
            );
        }
    }

    #[test]
    fn active_macro_mapping_still_owns_live_parameter_values() {
        let (rack, uid, _) = legacy_structural_rack(
            BuiltinEffectKind::Flanger,
            daw_core::EffectParam::FlangerDelay as u16,
            false,
        );
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        let mut track = Track::new(1, "Mapped", TrackKind::Audio);
        track.device_chain = Some(daw_core::TrackDeviceChain {
            effects: vec![daw_core::TrackEffectRef::Rack(10)],
            ..Default::default()
        });
        track.racks.push(rack);
        studio.project.tracks.push(track);
        studio.selected_track = Some(1);
        let before = studio.project.tracks[0].racks[0]
            .audio_effect(uid)
            .unwrap()
            .beat
            .flanger
            .delay_ms;
        let error = studio
            .apply_rack_edit(
                1,
                10,
                RackEdit::EffectValue {
                    uid,
                    param: daw_core::EffectParam::FlangerDelay as u16,
                    value: 0.5,
                },
            )
            .expect_err("active macro mapping remains protected");
        assert_eq!(error, "the macro owns this parameter");
        assert_eq!(
            studio.project.tracks[0].racks[0]
                .audio_effect(uid)
                .unwrap()
                .beat
                .flanger
                .delay_ms,
            before
        );
    }
}
