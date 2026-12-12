// SPDX-License-Identifier: GPL-3.0-or-later
use daw_core::device_rack::{MAX_RACK_CHAINS, MacroMapping, RackChain};

enum RackEdit {
    AddChain,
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
                    RackEdit::AddChain | RackEdit::Assign { .. } => unreachable!("handled above"),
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

fn rack_editor(ui: &mut egui::Ui, rack: &DeviceRack, enabled: bool) -> Option<RackEdit> {
    let mut edit = None;
    for chain in &rack.chains {
        egui::CollapsingHeader::new(&chain.name)
            .id_salt(chain.uid)
            .show(ui, |ui| {
                ui.add_enabled_ui(enabled, |ui| {
                    rack_chain_controls(ui, rack.kind, chain, &mut edit);
                    ui.menu_button("add effect", |ui| {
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
                            ui.menu_button("choose instrument", |ui| {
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
                }
                for device in &chain.devices {
                    match device {
                        RackDevice::Builtin(effect) => {
                            rack_child_editor(ui, rack, effect, enabled, &mut edit)
                        }
                        RackDevice::Plugin(plugin) => {
                            ui.weak(&plugin.class_id);
                        }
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

fn rack_chain_controls(
    ui: &mut egui::Ui,
    kind: RackKind,
    chain: &RackChain,
    edit: &mut Option<RackEdit>,
) {
    let (mut level, mut pan, mut mute, mut solo) =
        (chain.volume, chain.pan, chain.mute, chain.solo);
    ui.horizontal_wrapped(|ui| {
        let mut changed = ui
            .add(egui::Slider::new(&mut level, 0.0..=2.0).text("level"))
            .changed();
        changed |= ui
            .add(egui::Slider::new(&mut pan, -1.0..=1.0).text("pan"))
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
                                response.context_menu(|ui| {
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
