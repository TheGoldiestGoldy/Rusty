// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

impl Studio {
    pub(super) fn rack_audio_input(owner: u32) -> u32 {
        // Track and device slots occupy separate ID ranges.
        0x4000_0000 | owner
    }

    pub(super) fn instrument_rack(track: &Track) -> Option<&DeviceRack> {
        let uid = track.device_chain.as_ref()?.instrument_rack?;
        track.racks.iter().find(|rack| rack.uid == uid)
    }

    pub(super) fn rack_midi_fader_node(track: &Track, source: u32) -> u32 {
        if Self::instrument_rack(track).is_some() {
            Self::rack_audio_input(source)
        } else {
            source
        }
    }

    pub(super) fn rack_control_owner(&self, uid: u64) -> Option<&Track> {
        self.project
            .tracks
            .iter()
            .find(|track| track.racks.iter().any(|rack| rack.rack(uid).is_some()))
    }

    pub(super) fn rack_control_value(track: &Track, uid: u64, param: u16) -> Option<f32> {
        track
            .racks
            .iter()
            .find_map(|rack| rack.rack(uid))?
            .control_value(param)
    }

    pub(super) fn rack_control_node(
        track: &Track,
        uid: u64,
        param: u16,
        session: bool,
    ) -> Option<u32> {
        if session && track.kind == TrackKind::Midi {
            return Self::session_midi_node(track.id).ok().filter(|_| {
                Self::rack_control_value(track, uid, param).is_some()
                    && !track
                        .racks
                        .iter()
                        .any(|rack| rack.has_mapping(MacroTarget::Native { uid, param }))
            });
        }
        Self::rack_native_automation_nodes(track, uid, param)
            .first()
            .copied()
    }

    pub(super) fn set_rack_control(&mut self, track_id: u64, uid: u64, param: u16, value: f32) {
        let Some(track) = self.project.track_mut(track_id) else {
            return;
        };
        if track.frozen.is_some()
            || track
                .racks
                .iter()
                .any(|rack| rack.has_mapping(MacroTarget::Native { uid, param }))
        {
            return;
        }
        let Some(rack) = track.racks.iter_mut().find_map(|rack| rack.rack_mut(uid)) else {
            return;
        };
        if !rack.set_control_value(param, value) {
            return;
        }
        let value = rack.control_value(param).expect("updated rack control");
        self.dirty = true;
        self.presets.current.remove(
            &PresetTarget::Rack {
                track: track_id,
                uid,
            }
            .key(),
        );
        let include_session = self.playback_view == View::Session
            && track.kind == TrackKind::Midi
            && !track.session_slots.is_empty();
        let nodes = [
            Self::rack_control_node(track, uid, param, false),
            include_session
                .then(|| Self::rack_control_node(track, uid, param, true))
                .flatten(),
        ];
        if let Some(driver) = &mut self.driver {
            for node in nodes.into_iter().flatten() {
                if driver
                    .controller()
                    .immediate(EngineCommand::SetRackControl {
                        node,
                        device: uid,
                        param,
                        value,
                    })
                    .is_err()
                {
                    self.fx_rebuild_pending = true;
                }
            }
        }
    }

    pub(super) fn rack_native_automation_nodes(track: &Track, uid: u64, param: u16) -> Vec<u32> {
        let owner = match track.kind {
            TrackKind::Audio => Self::live_audio_bus_node(track.id),
            TrackKind::Group => Self::group_node(track.id),
            TrackKind::Return => Self::return_node(track.id),
            TrackKind::Midi if Self::instrument_rack(track).is_some() => {
                Self::track_midi_node(track.id)
            }
            _ => return Vec::new(),
        };
        let Ok(owner) = owner else {
            return Vec::new();
        };
        let target = MacroTarget::Native { uid, param };
        if track.racks.iter().any(|rack| rack.has_mapping(target)) {
            return Vec::new();
        }
        let expanded = rack_uses_expanded_graph(track);
        if track.racks.iter().any(|rack| rack.rack(uid).is_some()) {
            return if expanded && param <= SELECTOR_PARAM {
                vec![owner]
            } else {
                Vec::new()
            };
        }
        if track.kind == TrackKind::Midi {
            if track.midi_effects.iter().any(|effect| {
                effect.uid == uid
                    && effect.enabled
                    && daw_core::params::midi_effect_param_info(effect.kind, param).is_some()
            }) {
                return vec![owner];
            }
            if track.racks.iter().any(|rack| rack.has_target(target))
                || track.effects.iter().any(|effect| {
                    effect.uid == uid
                        && effect.enabled
                        && daw_core::params::effect_param_info(effect.kind, param).is_some()
                })
            {
                return vec![GraphBuilder::rack_insert_node(owner, uid)];
            }
            return Vec::new();
        }
        let effect = track
            .effects
            .iter()
            .find(|effect| effect.uid == uid)
            .or_else(|| track.racks.iter().find_map(|rack| rack.audio_effect(uid)));
        if !effect.is_some_and(|effect| {
            effect.enabled && daw_core::params::effect_param_info(effect.kind, param).is_some()
        }) {
            return Vec::new();
        }
        if expanded {
            vec![GraphBuilder::rack_insert_node(owner, uid)]
        } else if track.kind == TrackKind::Audio {
            [
                Self::track_audio_node(track.id),
                Self::monitor_node(track.id),
            ]
            .into_iter()
            .flatten()
            .collect()
        } else {
            vec![owner]
        }
    }
}

pub(super) fn rack_uses_expanded_graph(track: &Track) -> bool {
    fn serial(rack: &daw_core::device_rack::DeviceRack) -> bool {
        rack.transparent_audio_chain().is_some_and(|devices| {
            devices.iter().all(|device| match device {
                RackDevice::Builtin(effect) => effect.sidechain.is_none(),
                RackDevice::Rack(nested) => serial(nested),
                RackDevice::Plugin(_) => false,
            })
        })
    }
    !track.racks.is_empty()
        && (!track.live_inserts.is_empty() || track.racks.iter().any(|rack| !serial(rack)))
}

/// Recreate the legacy effect bank in its resolved order, keeping the
/// original source/fader node IDs and the effect UIDs used for state adoption.
pub(super) fn flatten_native_rack_chain(track: &Track) -> Vec<BuiltinEffect> {
    fn push(rack: &daw_core::device_rack::DeviceRack, order: &mut Vec<BuiltinEffect>) {
        for device in rack.transparent_audio_chain().expect("checked serial rack") {
            match device {
                RackDevice::Builtin(effect) => order.push(effect.as_ref().clone()),
                RackDevice::Rack(nested) => push(nested, order),
                RackDevice::Plugin(_) => unreachable!("checked native rack"),
            }
        }
    }
    let mut effects = Vec::new();
    for slot in track.effect_slots() {
        match slot {
            daw_core::TrackEffectSlot::Builtin(index) => effects.push(track.effects[index].clone()),
            daw_core::TrackEffectSlot::Rack(index) => push(&track.racks[index], &mut effects),
            daw_core::TrackEffectSlot::Plugin(_) => unreachable!("checked native track"),
        }
    }
    effects
}

/// Native rack buses use the existing dry lane and monitor endpoints. The
/// rack's dry inlet is upstream of the original track fader and FX taps.
#[allow(clippy::too_many_arguments)]
pub(super) fn compile_native_rack_bus(
    builder: &mut GraphBuilder,
    track: &Track,
    banks: &mut HashMap<(u64, u64), Arc<daw_engine::EffectParams>>,
    sample_rate: u32,
    tempo: daw_engine::beat_effects::RackTempo,
    live: bool,
    destination: u32,
    spatial_budget: &mut SpatialBuildBudget,
    plugins: &mut RackPluginBuild<'_>,
) -> Result<u32, String> {
    let source = Studio::rack_audio_input(destination);
    builder.add_node(NodeSpec::returns(source));
    let output = compile_native_rack_chain(
        builder,
        track,
        banks,
        sample_rate,
        tempo,
        live,
        destination,
        source,
        spatial_budget,
        plugins,
    )?;
    builder.route(output, destination, 1.0);
    Ok(source)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compile_native_rack_chain(
    builder: &mut GraphBuilder,
    track: &Track,
    banks: &mut HashMap<(u64, u64), Arc<daw_engine::EffectParams>>,
    sample_rate: u32,
    tempo: daw_engine::beat_effects::RackTempo,
    live: bool,
    owner: u32,
    source: u32,
    spatial_budget: &mut SpatialBuildBudget,
    plugins: &mut RackPluginBuild<'_>,
) -> Result<u32, String> {
    let mut prepare_effect = |effect: &BuiltinEffect, id| -> Result<NodeSpec, String> {
        let mut node = NodeSpec::returns(id);
        node.effects = effect_rack(
            banks,
            live,
            track.id,
            std::slice::from_ref(effect),
            sample_rate,
            tempo,
            spatial_budget,
        )?;
        Ok(node)
    };
    let mut previous = source;
    for slot in track.effect_slots() {
        match slot {
            daw_core::TrackEffectSlot::Builtin(index) => {
                let effect = &track.effects[index];
                let node = GraphBuilder::rack_insert_node(owner, effect.uid);
                builder
                    .add_node(prepare_effect(effect, node)?)
                    .route(previous, node, 1.0);
                previous = node;
            }
            daw_core::TrackEffectSlot::Rack(index) => {
                let rack = &track.racks[index];
                let prepared = builder.add_audio_rack(
                    owner,
                    previous,
                    rack,
                    &mut |device, id| match device {
                        RackDevice::Builtin(effect) => prepare_effect(effect, id),
                        RackDevice::Plugin(insert) => plugins.prepare(track, insert, id, false),
                        RackDevice::Rack(_) => {
                            unreachable!("nested racks expand before insert preparation")
                        }
                    },
                )?;
                plugins.record_keys(track, rack, &prepared);
                previous = prepared.output;
            }
            daw_core::TrackEffectSlot::Plugin(_) => {
                unreachable!("checked before graph compilation")
            }
        }
    }
    Ok(previous)
}

fn native_track_racks_supported(track: &Track) -> bool {
    track_rack_graph_supported(track, false)
}

pub(super) fn track_rack_graph_supported(track: &Track, external_effects: bool) -> bool {
    if track.racks.is_empty() {
        return true;
    }
    let supports_rack_stage = matches!(
        track.kind,
        TrackKind::Audio | TrackKind::Group | TrackKind::Return
    ) || Studio::instrument_rack(track).is_some();
    if !supports_rack_stage || !track.live_inserts.is_empty() {
        return false;
    }
    track
        .effects
        .iter()
        .all(|effect| effect.sidechain.is_none())
        && track
            .racks
            .iter()
            .all(|rack| rack_graph_supported(rack, external_effects))
}

pub(super) fn native_rack_supported(rack: &DeviceRack) -> bool {
    rack_graph_supported(rack, false)
}

fn rack_graph_supported(rack: &DeviceRack, external_devices: bool) -> bool {
    let mut supported = true;
    rack.visit_plugins(&mut |insert, instrument| {
        supported &= external_devices && (!instrument || insert.sidechain.is_none());
    });
    rack.visit_audio_effects(&mut |effect| {
        supported &= effect.sidechain.is_none()
            || (external_devices
                && matches!(
                    effect.kind,
                    BuiltinEffectKind::Compressor | BuiltinEffectKind::Gate
                ));
    });
    supported
}

pub(super) fn track_accepts_rack_preset(track: &Track, rack: &DeviceRack) -> bool {
    let position = match rack.kind {
        RackKind::Audio => {
            matches!(
                track.kind,
                TrackKind::Audio | TrackKind::Group | TrackKind::Return
            ) || Studio::instrument_rack(track).is_some()
        }
        RackKind::Instrument => {
            track.kind == TrackKind::Midi
                && track.instrument.is_none()
                && Studio::instrument_rack(track).is_none()
        }
    };
    position
        && track.frozen.is_none()
        && track.live_inserts.is_empty()
        && track
            .effects
            .iter()
            .all(|effect| effect.sidechain.is_none())
        && track
            .racks
            .iter()
            .all(|rack| rack_graph_supported(rack, true))
        && rack_graph_supported(rack, true)
}

#[derive(Clone, Default)]
pub(super) struct RackCardSelection {
    pub(super) anchor: Option<TrackEffectRef>,
    pub(super) devices: Vec<TrackEffectRef>,
}

impl RackCardSelection {
    pub(super) fn select(
        &mut self,
        device: TrackEffectRef,
        order: &[TrackEffectRef],
        extend: bool,
    ) {
        let start = self
            .anchor
            .and_then(|anchor| order.iter().position(|key| *key == anchor));
        let end = order.iter().position(|key| *key == device);
        if extend && let (Some(a), Some(b)) = (start, end) {
            self.devices = order[a.min(b)..=a.max(b)].to_vec();
        } else {
            self.anchor = Some(device);
            self.devices = vec![device];
        }
    }

    pub(super) fn key(track: u64) -> egui::Id {
        egui::Id::new(("group_devices", track))
    }

    pub(super) fn read(ctx: &egui::Context, track: u64) -> Self {
        ctx.data(|data| data.get_temp(Self::key(track)))
            .unwrap_or_default()
    }

    pub(super) fn write(self, ctx: &egui::Context, track: u64) {
        ctx.data_mut(|data| data.insert_temp(Self::key(track), self));
    }
}

pub(super) fn track_accepts_native_rack_groups(track: &Track) -> bool {
    matches!(
        track.kind,
        TrackKind::Audio | TrackKind::Group | TrackKind::Return
    ) && track.live_inserts.is_empty()
        && track
            .effects
            .iter()
            .all(|effect| effect.sidechain.is_none())
        && native_track_racks_supported(track)
}

impl Studio {
    pub(super) fn group_selected_native_devices(&mut self, ctx: &egui::Context, track_id: u64) {
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            return;
        };
        if !track_accepts_native_rack_groups(track)
            || self.audio_take_present()
            || self.midi_take_present()
        {
            return;
        }
        // What is orange, which can be newer than the last range.
        let devices: Vec<_> = self
            .selected_devices(ctx)
            .1
            .into_iter()
            .filter_map(|device| match device {
                StripDevice::Insert(insert) => Some(insert),
                _ => None,
            })
            .collect();
        match self.project.group_effects(track_id, &devices) {
            Ok(_) => {
                RackCardSelection::default().write(ctx, track_id);
                self.dirty = true;
                self.fx_rebuild_pending = true;
            }
            Err(error) => self.error = Some(error.into()),
        }
    }

    pub(super) fn draw_native_rack_card(
        &mut self,
        ui: &mut egui::Ui,
        track_id: u64,
        rack_uid: u64,
    ) {
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            return;
        };
        let Some(rack) = track.racks.iter().find(|rack| rack.uid == rack_uid) else {
            return;
        };
        let editing = !self.audio_take_present() && !self.midi_take_present();
        let controls_enabled = editing && track.frozen.is_none();
        let can_ungroup = editing && rack.transparent_audio_chain().is_some();
        let mut ungroup = false;
        let mut save = false;
        let mut edited = None;
        let mut automate = None;
        let mut learn = None;
        let mut structural = None;
        device_header(ui, rack.kind == RackKind::Audio, true, |ui| {
            let title = if rack.kind == RackKind::Instrument {
                "instrument rack"
            } else {
                "rack"
            };
            ui.label(device_title(title));
            if rack.kind == RackKind::Audio {
                ungroup = ui
                    .add_enabled(can_ungroup, egui::Button::new("ungroup"))
                    .on_disabled_hover_text(
                        "ungroup requires one unity-gain chain with no mapped controls.",
                    )
                    .clicked();
            }
            save = ui
                .add_enabled(editing, egui::Button::new("save preset…"))
                .clicked();
        });
        let mut scope = None;
        let mut rows = RackRows {
            lit: self.lit_rack_part(track_id),
            ..RackRows::default()
        };
        device_scroll(ui, "controls", |ui| {
            let control_enabled = |param| {
                controls_enabled
                    && !track.racks.iter().any(|rack| {
                        rack.has_mapping(MacroTarget::Native {
                            uid: rack_uid,
                            param,
                        })
                    })
            };
            let mut draw_control_menu = |name: &str, param, response: egui::Response| {
                eg_context_menu(&response, "macro", name, |ui| {
                    if ui.add(EgMenuItem::new("show automation")).clicked() {
                        automate = Some(param);
                        ui.close();
                    }
                    if ui.add(EgMenuItem::new("midi learn")).clicked() {
                        learn = Some(param);
                        ui.close();
                    }
                });
            };
            ui.horizontal_wrapped(|ui| {
                for param in 0..MACRO_COUNT as u16 {
                    let mut value = rack.macros[usize::from(param)].value;
                    let enabled = control_enabled(param);
                    let info =
                        daw_core::params::rack_control_info(param).expect("valid macro index");
                    ui.allocate_ui_with_layout(
                        Vec2::new(56.0, 60.0),
                        egui::Layout::top_down(egui::Align::Center),
                        |ui| {
                            ui.set_width(56.0);
                            let response = ui
                                .add_enabled_ui(enabled, |ui| {
                                    eg_knob_wired(
                                        ui,
                                        &mut value,
                                        30.0,
                                        false,
                                        eg_control_color(usize::from(param)),
                                    )
                                })
                                .inner;
                            ui.label(eg_legend(info.name));
                            let response = response.on_hover_text(format!(
                                "{} · {:.0}%",
                                info.name,
                                value * 100.0
                            ));
                            if response.double_clicked() && enabled {
                                edited = Some((param, info.default));
                            } else if response.changed() {
                                edited = Some((param, value));
                            }
                            if enabled {
                                draw_control_menu(info.name, param, response);
                            }
                        },
                    );
                }
            });
            let mut selector = rack.selector;
            let selector_enabled = control_enabled(SELECTOR_PARAM);
            let response = ui
                .add_enabled_ui(selector_enabled, |ui| {
                    eg_param_knob_u8(
                        ui,
                        "chain-selector",
                        &mut selector,
                        0..=127,
                        0,
                        "selector",
                        "",
                    )
                })
                .inner
                .on_hover_text("chain selector: picks which chains play, 0 to 127.");
            if response.changed() {
                edited = Some((SELECTOR_PARAM, f32::from(selector) / 127.0));
            }
            if selector_enabled {
                draw_control_menu("chain selector", SELECTOR_PARAM, response);
            }
            if rack.kind == RackKind::Instrument {
                let id = ui.id().with(("rack source", track_id, rack_uid));
                let mut selected = ui.ctx().data(|data| data.get_temp::<u64>(id));
                let mut found = false;
                ui.horizontal_wrapped(|ui| {
                    let mut branch = 0;
                    rack.visit_native_instruments(&mut |device| {
                        let Some(kind @ (BuiltinKind::June | BuiltinKind::Ladder)) =
                            BuiltinKind::from_bank(&device.bank)
                        else {
                            return;
                        };
                        branch += 1;
                        if ui
                            .selectable_label(
                                selected == Some(device.uid),
                                format!("{branch} · {} · {}", kind.code(), device.preset),
                            )
                            .help(
                                "SOURCE",
                                "Show or hide this instrument's sound before effects.",
                            )
                            .clicked()
                        {
                            selected = (selected != Some(device.uid)).then_some(device.uid);
                        }
                        found |= selected == Some(device.uid);
                    });
                });
                if let Some(uid) = selected.filter(|_| found) {
                    ui.ctx().data_mut(|data| data.insert_temp(id, uid));
                    let (rect, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 80.), Sense::hover());
                    if ui.is_rect_visible(rect) {
                        scope = Some((ui.painter_at(rect), rect, uid));
                    }
                } else {
                    ui.ctx().data_mut(|data| data.remove::<u64>(id));
                }
            }
            structural = rack_editor(ui, rack, controls_enabled, &mut rows, |uid| {
                self.rack_plugin_control(track_id, uid)
            });
        });
        if let Some((painter, rect, uid)) = scope {
            self.paint_native_scope(&painter, rect, (track_id, uid));
        }
        if let Some(part) = rows.pointed {
            DevicePart::Rack(part).pressed(ui.ctx(), track_id);
        }
        if let Some(part) = rows.remove {
            self.remove_part(track_id, PartRef::Rack(part));
        }
        if let Some(edit) = structural
            && let Err(error) = self.apply_rack_edit(track_id, rack_uid, edit)
        {
            self.error = Some(error.into());
        }
        if let Some((param, value)) = edited {
            self.set_rack_control(track_id, rack_uid, param, value);
        }
        let target = |param| AutomationTarget::DeviceParam {
            device_uid: rack_uid,
            param,
        };
        if let Some(param) = automate {
            self.show_automation_target(ui.ctx(), track_id, target(param));
        }
        if let Some(param) = learn {
            self.midi_map.arm_keeping_conflict(MidiLearnArm {
                target: MidiTarget::Param(target(param)),
                edit: None,
                global: false,
            });
            self.status = "move a control on a remote port to map the rack control".into();
        }
        if save {
            self.ensure_presets_loaded();
            self.save_preset_dialog(PresetTarget::Rack {
                track: track_id,
                uid: rack_uid,
            });
        }
        if ungroup {
            match self.project.ungroup_effect_rack(track_id, rack_uid) {
                Ok(()) => {
                    self.dirty = true;
                    self.fx_rebuild_pending = true;
                }
                Err(error) => self.error = Some(error.into()),
            }
        }
    }
}

#[cfg(test)]
#[path = "studio_device_rack_studio_tests.rs"]
mod device_rack_studio_tests;
