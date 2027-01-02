// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

pub(super) enum RackEdit {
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
    pub(super) fn create_channel_instrument_rack(
        &mut self,
        track_id: u64,
    ) -> Result<(), &'static str> {
        if self.audio_take_present() || self.midi_take_present() {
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

    pub(super) fn apply_rack_edit(
        &mut self,
        track_id: u64,
        rack_uid: u64,
        edit: RackEdit,
    ) -> Result<(), &'static str> {
        if self.audio_take_present() || self.midi_take_present() {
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
                self.go_on_after_engine_loss();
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
                self.hold_plugin_knob(&control, (!commit).then_some(param));
                self.plugin_starts.set_by_hand((track_id, uid));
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

pub(super) fn track_can_create_instrument_rack(track: &Track) -> bool {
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

/// What the parts of a rack card are told and tell back.
#[derive(Default)]
pub(super) struct RackRows {
    /// The part that Delete removes. It is lit like a selected box.
    pub(super) lit: Option<RackPart>,
    /// The innermost part the pointer went for in this frame.
    pub(super) pointed: Option<RackPart>,
    /// The part whose X or menu asked to remove it.
    pub(super) remove: Option<RackPart>,
}

/// One part of a rack: a chain, its instrument or a device in it, with what
/// its menu calls it. `draw` returns the row with its name. That row has the
/// X and the right-click menu of a box. The lit part wears what a selected
/// box wears, a band behind its name and an edge around all of it.
fn rack_block(
    ui: &mut egui::Ui,
    (part, kind, name): (RackPart, &str, &str),
    enabled: bool,
    rows: &mut RackRows,
    draw: impl FnOnce(&mut egui::Ui, &mut RackRows) -> egui::Response,
) {
    let band = ui.painter().add(egui::Shape::Noop);
    let right = ui.max_rect().right();
    let block = ui.scope(|ui| draw(ui, rows));
    let (row, rect) = (block.inner, block.response.rect.with_max_x(right));
    let help = if enabled {
        "remove this from the rack. undo restores it. or click it and press delete."
    } else {
        "finish the take or unfreeze the track before changing the rack."
    };
    let x = Rect::from_center_size(
        Pos2::new(right - 16.0, row.rect.center().y),
        Vec2::splat(20.0),
    );
    let mut remove = close_at(ui, ("rack part", part), x, help, !enabled);
    eg_context_menu(&row, kind, name, |ui| {
        ui.add_enabled_ui(enabled, |ui| {
            let item = EgMenuItem::new("remove").keys("del");
            if ui.add(item).help("REMOVE", help).clicked() {
                remove = true;
                ui.close();
            }
        });
    });
    if remove {
        rows.remove = Some(part);
    }
    // A right-click highlights what its menu is about. Otherwise a part
    // drawn inside this one was asked first.
    if row.secondary_clicked() || rows.pointed.is_none() && pointed_in(ui, rect) {
        rows.pointed = Some(part);
    }
    if rows.lit == Some(part) {
        let name = rect.with_max_y(row.rect.bottom());
        let ground = egui::Shape::rect_filled(name, 4.0, EG_EMBER_LO);
        ui.painter().set(band, ground);
        let edge = Stroke::new(2.0_f32, EG_EMBER);
        ui.painter()
            .rect_stroke(rect, 4.0, edge, egui::StrokeKind::Inside);
    }
}

pub(super) fn rack_editor(
    ui: &mut egui::Ui,
    rack: &DeviceRack,
    enabled: bool,
    rows: &mut RackRows,
    plugin_control: impl Fn(u64) -> Option<LivePluginControl>,
) -> Option<RackEdit> {
    let mut edit = None;
    for chain in &rack.chains {
        let part = (RackPart::Chain(chain.uid), "chain", chain.name.as_str());
        rack_block(ui, part, enabled, rows, |ui, rows| {
            let chain_rows = egui::CollapsingHeader::new(&chain.name)
                .id_salt(chain.uid)
                .show(ui, |ui| {
                    ui.add_enabled_ui(enabled, |ui| {
                        rack_chain_controls(ui, rack.kind, chain, &mut edit);
                        ui.menu_button("add effect", |ui| {
                            eg_menu_body(ui);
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
                        let called = match instrument {
                            RackInstrument::Sine => "sine",
                            RackInstrument::Native(device) => device.preset.as_str(),
                            RackInstrument::Plugin(device) => device.class_id.as_str(),
                            RackInstrument::Rack(_) => "instrument rack",
                        };
                        if matches!(instrument, RackInstrument::Sine) {
                            ui.weak(called);
                            ui.add_enabled_ui(enabled, |ui| {
                                ui.menu_button("choose instrument", |ui| {
                                    eg_menu_body(ui);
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
                        } else {
                            // The sine is what a chain plays without an
                            // instrument, so only another one can be removed.
                            let part = (RackPart::Instrument(chain.uid), "instrument", called);
                            rack_block(ui, part, enabled, rows, |ui, _| {
                                let name = ui.weak(called).interact(Sense::click());
                                if let RackInstrument::Plugin(plugin) = instrument {
                                    let control = plugin_control(plugin.uid);
                                    rack_plugin_editor(
                                        ui, rack, plugin, enabled, control, &mut edit,
                                    );
                                }
                                name
                            });
                        }
                    }
                    for device in &chain.devices {
                        let (kind, name) = match device {
                            RackDevice::Builtin(effect) => ("effect", effect.kind.label()),
                            RackDevice::Plugin(plugin) => ("plug-in", plugin.class_id.as_str()),
                            RackDevice::Rack(_) => ("rack", ""),
                        };
                        let part = (RackPart::Device(device.uid()), kind, name);
                        rack_block(ui, part, enabled, rows, |ui, _| match device {
                            RackDevice::Builtin(effect) => {
                                rack_child_editor(ui, rack, effect, enabled, &mut edit)
                            }
                            RackDevice::Plugin(plugin) => {
                                let control = plugin_control(plugin.uid);
                                rack_plugin_editor(ui, rack, plugin, enabled, control, &mut edit)
                            }
                            RackDevice::Rack(nested) => {
                                let name = format!("rack · {} chains", nested.chains.len());
                                ui.weak(name).interact(Sense::click())
                            }
                        });
                    }
                });
            chain_rows.header_response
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

/// The knobs of a plug-in in a rack. Returns the row with its name.
fn rack_plugin_editor(
    ui: &mut egui::Ui,
    rack: &DeviceRack,
    plugin: &ClapLiveInsert,
    enabled: bool,
    control: Option<LivePluginControl>,
    edit: &mut Option<RackEdit>,
) -> egui::Response {
    let rows = egui::CollapsingHeader::new(&plugin.class_id)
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
                                        let label = ui.interact(
                                            response.rect,
                                            response.id.with("macro"),
                                            egui::Sense::click(),
                                        );
                                        eg_context_menu(
                                            &label,
                                            "parameter",
                                            &param.info.name,
                                            |ui| {
                                                for control in 0..MACRO_COUNT {
                                                    let row =
                                                        format!("map to macro {}", control + 1);
                                                    if ui.add(EgMenuItem::new(row)).clicked() {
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
    rows.header_response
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
        let mut changed = eg_param_knob(
            ui,
            "chain-level",
            &mut level,
            0.0..=2.0,
            1.0,
            "level",
            &level_text,
            false,
        )
        .changed();
        let pan_text = if pan.abs() < 0.02 {
            "C".to_owned()
        } else if pan < 0.0 {
            format!("L{:.0}", -pan * 100.0)
        } else {
            format!("R{:.0}", pan * 100.0)
        };
        changed |= eg_param_knob(
            ui,
            "chain-pan",
            &mut pan,
            -1.0..=1.0,
            0.0,
            "pan",
            &pan_text,
            false,
        )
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

/// The knobs of an effect in a rack. Returns the row with its name.
fn rack_child_editor(
    ui: &mut egui::Ui,
    rack: &DeviceRack,
    effect: &BuiltinEffect,
    enabled: bool,
    edit: &mut Option<RackEdit>,
) -> egui::Response {
    let rows = egui::CollapsingHeader::new(effect.kind.label())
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
                                eg_context_menu(&response, "parameter", info.name, |ui| {
                                    for control in 0..MACRO_COUNT {
                                        if ui
                                            .add(EgMenuItem::new(format!(
                                                "map to macro {}",
                                                control + 1
                                            )))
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
                    if daw_engine::effects::supports_native_effect_automation(
                        effect.kind,
                        info.index,
                    ) {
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
    rows.header_response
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
#[path = "studio_rack_structural_editor_tests.rs"]
mod rack_structural_editor_tests;
