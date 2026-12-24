// SPDX-License-Identifier: GPL-3.0-or-later
use daw_core::device_rack::{
    DeviceRack, MACRO_COUNT, MacroTarget, RackDevice, RackInstrument, RackKind, SELECTOR_PARAM,
};

impl Studio {
    fn rack_audio_input(owner: u32) -> u32 {
        // Track and device slots occupy separate ID ranges.
        0x4000_0000 | owner
    }

    fn instrument_rack(track: &Track) -> Option<&DeviceRack> {
        let uid = track.device_chain.as_ref()?.instrument_rack?;
        track.racks.iter().find(|rack| rack.uid == uid)
    }

    fn rack_midi_fader_node(track: &Track, source: u32) -> u32 {
        if Self::instrument_rack(track).is_some() {
            Self::rack_audio_input(source)
        } else {
            source
        }
    }

    fn rack_control_owner(&self, uid: u64) -> Option<&Track> {
        self.project
            .tracks
            .iter()
            .find(|track| track.racks.iter().any(|rack| rack.rack(uid).is_some()))
    }

    fn rack_control_value(track: &Track, uid: u64, param: u16) -> Option<f32> {
        track
            .racks
            .iter()
            .find_map(|rack| rack.rack(uid))?
            .control_value(param)
    }

    fn rack_control_node(track: &Track, uid: u64, param: u16, session: bool) -> Option<u32> {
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

    fn set_rack_control(&mut self, track_id: u64, uid: u64, param: u16, value: f32) {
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

    fn rack_native_automation_nodes(track: &Track, uid: u64, param: u16) -> Vec<u32> {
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

fn rack_uses_expanded_graph(track: &Track) -> bool {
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
fn flatten_native_rack_chain(track: &Track) -> Vec<BuiltinEffect> {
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
fn compile_native_rack_bus(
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
fn compile_native_rack_chain(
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

fn track_rack_graph_supported(track: &Track, external_effects: bool) -> bool {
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

fn native_rack_supported(rack: &DeviceRack) -> bool {
    rack_graph_supported(rack, false)
}

fn rack_graph_supported(rack: &DeviceRack, external_devices: bool) -> bool {
    let mut supported = true;
    rack.visit_plugins(&mut |insert, instrument| {
        supported &= external_devices && (!instrument || insert.sidechain.is_none());
    });
    rack.visit_audio_effects(&mut |effect| {
        supported &= effect.sidechain.is_none()
            || (external_devices && matches!(effect.kind,BuiltinEffectKind::Compressor | BuiltinEffectKind::Gate));
    });
    supported
}

fn track_accepts_rack_preset(track: &Track, rack: &DeviceRack) -> bool {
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
struct RackCardSelection {
    anchor: Option<TrackEffectRef>,
    devices: Vec<TrackEffectRef>,
}

impl RackCardSelection {
    fn select(&mut self, device: TrackEffectRef, order: &[TrackEffectRef], extend: bool) {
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

    fn key(track: u64) -> egui::Id {
        egui::Id::new(("group_devices", track))
    }

    fn read(ctx: &egui::Context, track: u64) -> Self {
        ctx.data(|data| data.get_temp(Self::key(track)))
            .unwrap_or_default()
    }

    fn write(self, ctx: &egui::Context, track: u64) {
        ctx.data_mut(|data| data.insert_temp(Self::key(track), self));
    }
}

fn track_accepts_native_rack_groups(track: &Track) -> bool {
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
    fn group_selected_native_devices(&mut self, ctx: &egui::Context, track_id: u64) {
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            return;
        };
        if !track_accepts_native_rack_groups(track)
            || self.recorder.is_some()
            || self.midi_take.is_some()
        {
            return;
        }
        let selection = RackCardSelection::read(ctx, track_id);
        match self.project.group_effects(track_id, &selection.devices) {
            Ok(_) => {
                RackCardSelection::default().write(ctx, track_id);
                self.dirty = true;
                self.fx_rebuild_pending = true;
            }
            Err(error) => self.error = Some(error.into()),
        }
    }

    fn draw_native_rack_card(&mut self, ui: &mut egui::Ui, track_id: u64, rack_uid: u64) {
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
        let editing = self.recorder.is_none() && self.midi_take.is_none();
        let controls_enabled = editing && track.frozen.is_none();
        let can_ungroup = editing && rack.transparent_audio_chain().is_some();
        let mut ungroup = false;
        let mut save = false;
        let mut edited = None;
        let mut automate = None;
        let mut learn = None;
        let mut structural = None;
        eg_panel_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                let title = if rack.kind == RackKind::Instrument {
                    "instrument rack"
                } else {
                    "rack"
                };
                eg_heading(ui, title, eg_display(13.0), EG_PHOSPHOR);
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
            let control_enabled = |param| {
                controls_enabled
                    && !track.racks.iter().any(|rack| {
                        rack.has_mapping(MacroTarget::Native {
                            uid: rack_uid,
                            param,
                        })
                    })
            };
            let mut draw_control_menu = |param, response: egui::Response| {
                response.context_menu(|ui| { eg_menu_body(ui);
                    if ui.button("show automation").clicked() {
                        automate = Some(param);
                        ui.close();
                    }
                    if ui.button("midi learn").clicked() {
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
                                .add_enabled_ui(enabled, |ui| eg_knob_wired(ui, &mut value, 30.0, false, eg_control_color(usize::from(param))))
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
                                draw_control_menu(param, response);
                            }
                        },
                    );
                }
            });
            let mut selector = rack.selector;
            let selector_enabled = control_enabled(SELECTOR_PARAM);
            let response = ui
                .add_enabled_ui(selector_enabled, |ui| {
                    eg_param_knob_u8(ui, "chain-selector", &mut selector, 0..=127, 0, "selector", "")
                })
                .inner
                .on_hover_text("chain selector: picks which chains play, 0 to 127.");
            if response.changed() {
                edited = Some((SELECTOR_PARAM, f32::from(selector) / 127.0));
            }
            if selector_enabled {
                draw_control_menu(SELECTOR_PARAM, response);
            }
            structural = rack_editor(ui, rack, controls_enabled, |uid| {
                self.rack_plugin_control(track_id, uid)
            });
        });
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
            self.midi_learn = Some(MidiLearnArm {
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
mod device_rack_studio_tests {
    use super::*;
    use daw_core::device_rack::{MacroMapping, RackChain};
    use daw_core::params::{EffectParam, effect_param_info};

    fn audio_fixture(label: &str) -> (Studio, Track, std::path::PathBuf) {
        let path =
            std::env::temp_dir().join(format!("rusty-rack-{label}-{}.wav", std::process::id()));
        let mut writer = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for _ in 0..512 {
            writer.write_sample(0.125_f32).unwrap();
        }
        writer.finalize().unwrap();

        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("Parallel rack", Tempo::default());
        let mut track = Track::new(1, "Audio", TrackKind::Audio);
        track.clips.push(Clip {
            id: 2,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(daw_core::time::PPQ),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            groove: None,
            take_id: None,
            color: None,
            kind: ClipKind::Audio(AudioClip {
                source: path.clone(),
                warped: false,
                warp: None,
                reversed: false,
                placement_offset_ns: 0,
                source_offset_frames: 0,
                pitch_semitones: 0.0,
                fine_cents: 0.0,
                gain: 1.0,
                fade_in_ms: 0,
                fade_out_ms: 0,
                crossfade_in_ms: None,
                crossfade_curve: daw_core::CrossfadeCurve::EqualPower,
            }),
        });
        (studio, track, path)
    }

    #[test]
    fn native_channel_groups_a_selected_range_as_one_undo_step() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Grouping", Tempo::default());
        let mut track = Track::new(1, "Audio", TrackKind::Audio);
        for (uid, kind) in [
            (3, BuiltinEffectKind::Utility),
            (4, BuiltinEffectKind::VocalReverb),
            (5, BuiltinEffectKind::Filter),
        ] {
            let mut effect = BuiltinEffect::new(kind);
            effect.uid = uid;
            track.effects.push(effect);
        }
        let order = track.resolved_device_chain().effects;
        studio.project.tracks.push(track);
        studio.selected_track = Some(1);
        studio.history = ProjectHistory::new(&studio.project);
        let before = studio.project.clone();

        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut selection = RackCardSelection::default();
        selection.select(order[0], &order, false);
        selection.select(order[2], &order, true);
        assert_eq!(selection.devices, order);
        selection.write(&ctx, 1);
        let modifiers = egui::Modifiers {
            ctrl: true,
            command: true,
            ..Default::default()
        };
        let input = egui::RawInput {
            modifiers,
            events: vec![egui::Event::Key {
                key: egui::Key::G,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.channel_panel(ui));
        });
        let mut cards = channel_cards(&studio.project.tracks[0]).into_iter();
        assert_eq!(cards.next(), Some(ChannelCard::Input));
        assert_eq!(cards.next(), Some(ChannelCard::Rack(0)));
        assert_eq!(cards.next(), None);
        assert!(studio.fx_rebuild_pending);

        let selection = EditorSelection::default();
        studio
            .history
            .observe(&mut studio.project, selection.clone(), false);
        assert_eq!(studio.history.undo_len(), 1);
        assert!(
            studio
                .history
                .undo(&mut studio.project, selection)
                .is_some()
        );
        assert_eq!(studio.project, before);
    }

    #[test]
    fn transparent_group_preserves_node_ids_order_and_the_playing_effect_tail() {
        let (mut studio, mut track, path) = audio_fixture("serial");
        for (uid, kind) in [
            (3, BuiltinEffectKind::Utility),
            (4, BuiltinEffectKind::VocalReverb),
            (5, BuiltinEffectKind::Filter),
        ] {
            let mut effect = BuiltinEffect::new(kind);
            effect.uid = uid;
            track.effects.push(effect);
        }
        studio.project.tracks.push(track);
        let reference = studio.compiled_graph_with_live(false).unwrap();
        let original = studio.compiled_graph_with_live(false).unwrap();
        let original_nodes = original.node_ids().collect::<Vec<_>>();
        let (mut controller, mut engine) = daw_engine::create_engine(original);
        let (mut expected_control, mut expected_engine) = daw_engine::create_engine(reference);
        controller.immediate(EngineCommand::Play).unwrap();
        expected_control.immediate(EngineCommand::Play).unwrap();
        let mut warm = [0.0; 1024];
        let mut want = [0.0; 1024];
        engine.process_interleaved(&mut warm, 2);
        expected_engine.process_interleaved(&mut want, 2);
        assert_eq!(warm, want);

        let uid = studio
            .project
            .group_effects(1, &[TrackEffectRef::Builtin(3), TrackEffectRef::Builtin(4)])
            .unwrap();
        let grouped = studio.compiled_graph_with_live(false).unwrap();
        assert_eq!(grouped.node_ids().collect::<Vec<_>>(), original_nodes);
        assert!(controller.replace_graph_live(grouped, 1).is_ok());
        engine.process_interleaved(&mut warm, 2);
        expected_engine.process_interleaved(&mut want, 2);
        assert!(
            want.iter().any(|sample| sample.abs() > 0.00001),
            "the tail is active"
        );
        assert_eq!(warm, want);

        studio.project.ungroup_effect_rack(1, uid).unwrap();
        let flat = studio.compiled_graph_with_live(false).unwrap();
        assert_eq!(flat.node_ids().collect::<Vec<_>>(), original_nodes);
        assert!(controller.replace_graph_live(flat, 2).is_ok());
        engine.process_interleaved(&mut warm, 2);
        expected_engine.process_interleaved(&mut want, 2);
        assert_eq!(warm, want);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn convolution_keeps_serial_reservation_and_counts_once_in_expanded_graph() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("Convolution rack", Tempo::default());
        let mut track = Track::new(1, "Audio", TrackKind::Audio);
        let effect = BuiltinEffect::new(BuiltinEffectKind::Convolution);
        let effect_uid = effect.uid;
        track.effects.push(effect);
        studio.project.tracks.push(track);

        let flat = studio.compiled_graph_with_live(false).unwrap();
        let frames = flat.spatial_workload_frames();
        let reserved = flat.spatial_reservation();
        assert!(frames > 0 && reserved > 0);
        let rack_uid = studio
            .project
            .group_effects(1, &[TrackEffectRef::Builtin(effect_uid)])
            .unwrap();
        let serial = studio.compiled_graph_with_live(false).unwrap();
        assert_eq!(
            serial.node_ids().collect::<Vec<_>>(),
            flat.node_ids().collect::<Vec<_>>()
        );
        assert_eq!(serial.spatial_workload_frames(), frames);
        assert_eq!(serial.spatial_reservation(), reserved);
        assert_eq!(studio.arrangement_convolution_workload_bound(), frames);

        let rack = &mut studio.project.tracks[0].racks[0];
        rack.chains.push(RackChain::new(9));
        let expanded = studio.compiled_graph_with_live(false).unwrap();
        assert!(expanded.node_ids().any(|id| {
            id == GraphBuilder::rack_insert_node(
                Studio::live_audio_bus_node(1).unwrap(),
                effect_uid,
            )
        }));
        assert_eq!(expanded.spatial_workload_frames() * 2, frames);
        assert_eq!(expanded.spatial_reservation() * 2, reserved);
        assert_eq!(
            studio.arrangement_convolution_workload_bound(),
            expanded.spatial_workload_frames()
        );
        assert_eq!(studio.project.tracks[0].racks[0].uid, rack_uid);
    }

    #[test]
    fn saved_instrument_rack_plays_arrangement_session_and_monitor_notes() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Key split", Tempo::default());
        studio.project.session = Some(daw_core::Session {
            scenes: vec![30],
            ..Default::default()
        });
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        track.volume = 0.5;
        let mut low = RackChain::new(3);
        low.key_zone = Some([0, 60]);
        low.pan = -1.0;
        low.instrument = Some(RackInstrument::Sine);
        let mut high = RackChain::new(4);
        high.key_zone = Some([61, 127]);
        high.velocity_zone = Some([80, 127]);
        high.pan = 1.0;
        high.instrument = Some(RackInstrument::Sine);
        track.racks.push(DeviceRack {
            uid: 2,
            kind: RackKind::Instrument,
            selector: 0,
            chains: vec![low, high],
            macros: Default::default(),
        });
        track.device_chain = Some(daw_core::TrackDeviceChain {
            instrument_rack: Some(2),
            ..Default::default()
        });
        let clip = |id, pitch| Clip {
            id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(daw_core::MidiClip::new(vec![daw_core::MidiNote { expression: None,
                step: Default::default(),
                pitch,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
                velocity: 127,
                muted: false,
            }])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        };
        track.clips.push(clip(10, 55));
        track.session_slots.insert(30, clip(20, 72));
        studio.project.tracks.push(track);
        studio.project = daw_core::load_project_bytes(
            &daw_core::project_to_json(&studio.project, false).unwrap(),
        )
        .unwrap()
        .project;
        assert_eq!(
            channel_cards(&studio.project.tracks[0]),
            vec![ChannelCard::InstrumentRack(2)]
        );

        studio.view = View::Arrangement;
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        let fader = Studio::rack_midi_fader_node(
            &studio.project.tracks[0],
            Studio::track_midi_node(1).unwrap(),
        );
        assert_eq!(graph.gain_of(fader), Some(0.5));
        assert!(
            Studio::track_meter_nodes(&studio.project.tracks[0], View::Arrangement)
                .contains(&fader)
        );
        let schedule = studio.compiled_arrangement_schedule();
        graph.set_sequencer(daw_engine::ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut out = [0.0; 128];
        engine.process_interleaved(&mut out, 2);
        assert!(out.chunks_exact(2).any(|pair| pair[0] != 0.0));
        assert!(out.chunks_exact(2).all(|pair| pair[1] == 0.0));

        studio.view = View::Session;
        studio.session_active.insert(1, 20);
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        assert_eq!(graph.session_lanes().count(), 1);
        graph.render_block(0, &mut [daw_engine::StereoFrame::ZERO; 128]);
        let mut session = [daw_engine::StereoFrame::ZERO; 128];
        graph.render_block(128, &mut session);
        assert!(session.iter().all(|sample| sample.left == 0.0));
        assert!(session.iter().any(|sample| sample.right != 0.0));

        let (mut controller, mut engine) =
            daw_engine::create_engine(studio.compiled_graph_with_live(false).unwrap());
        controller
            .immediate(EngineCommand::SetMonitoring(true))
            .unwrap();
        controller
            .immediate(EngineCommand::NoteOn {
                node: Studio::track_midi_node(1).unwrap(),
                note: 55,
                velocity: 127,
            })
            .unwrap();
        engine.process_interleaved(&mut out, 2);
        assert!(out.chunks_exact(2).any(|pair| pair[0] != 0.0));
        assert!(out.chunks_exact(2).all(|pair| pair[1] == 0.0));
    }

    #[test]
    fn a_held_native_child_survives_an_unrelated_live_graph_swap() {
        let native = daw_engine::NativeKind::Poly;
        assert_held_rack_child_survives_swap(
            Studio::with_sample_rate(48_000),
            BuiltinInstrument::native(native.bank(), "Held", native.default_values()),
        );
    }

    #[test]
    fn a_held_soundfont_child_survives_an_unrelated_live_graph_swap() {
        let mut studio = Studio::with_sample_rate(48_000);
        let bank = "qa-two-programs.sf2";
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../daw-engine/tests/fixtures")
            .join(bank);
        let parsed = daw_engine::instruments::load_sound_font(&fixture).unwrap();
        studio.soundfonts.insert(bank.into(), parsed);
        assert_held_rack_child_survives_swap(
            studio,
            BuiltinInstrument::new(bank, "Acoustic Grand Piano"),
        );
    }

    #[test]
    fn rack_multisampler_loads_without_blocking_live_graph_compilation() {
        let (mut studio, _, wav) = audio_fixture("multisampler");
        let sfz = wav.with_extension("sfz");
        std::fs::write(
            &sfz,
            format!(
                "<region> key=60\nsample={}\n",
                wav.file_name().unwrap().to_string_lossy()
            ),
        )
        .unwrap();
        let reference = SampleRef::File { path: sfz.clone() };
        let instrument = BuiltinInstrument::multisampler(MultiSamplerState {
            sfz: Some(reference.clone()),
            ..Default::default()
        });
        let child = instrument.uid;
        let mut chain = RackChain::new(3);
        chain.instrument = Some(RackInstrument::Native(Box::new(instrument)));
        let rack = DeviceRack {
            uid: 2,
            kind: RackKind::Instrument,
            selector: 0,
            chains: vec![chain],
            macros: Default::default(),
        };
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.apply_preset_from_library(
            &daw_core::preset::rack_preset(&rack, "Keys"),
            "rack-preset".into(),
            None,
        );
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(
            project_multisamplers(&studio.project),
            std::slice::from_ref(&reference)
        );
        assert!(studio.multi_samples.slots.is_empty());
        let fallback = studio.compiled_graph_with_live(true).unwrap();
        assert!(studio.multi_samples.get(&reference, true).is_some());
        let prepared = studio.compiled_graph_with_live(true).unwrap();
        let key = |graph: &daw_engine::AudioGraph| graph.node_keys();
        assert_ne!(key(&prepared), key(&fallback));
        assert!(!studio.project.tracks[0].racks[0].contains_device(child));
        std::fs::remove_file(sfz).unwrap();
        std::fs::remove_file(wav).unwrap();
    }

    #[test]
    fn rack_midi_mapping_and_automation_share_the_saved_control_identity() {
        let (mut studio, mut track, path) = audio_fixture("macro-control");
        let mut rack = DeviceRack {
            uid: 3,
            kind: RackKind::Audio,
            selector: 0,
            chains: vec![RackChain::new(4), RackChain::new(5)],
            macros: Default::default(),
        };
        rack.macros[0].mappings.push(MacroMapping {
            target: MacroTarget::Native {
                uid: 3,
                param: SELECTOR_PARAM,
            },
            min: 0.0,
            max: 1.0,
        });
        track.racks.push(rack);
        track.device_chain = Some(daw_core::TrackDeviceChain {
            effects: vec![TrackEffectRef::Rack(3)],
            ..Default::default()
        });
        studio.project.tracks.push(track);
        studio.selected_track = None;
        let target = AutomationTarget::DeviceParam {
            device_uid: 3,
            param: 0,
        };
        studio.midi_apply_param(target, 0.6);
        assert_eq!(studio.midi_param_value(target), Some(0.6));
        assert!(!studio.fx_rebuild_pending);
        let info = studio.device_automation_info(1, target).unwrap();
        assert_eq!(info.name, "Macro 1");
        studio.add_automation_lane(1, target);
        let track = &studio.project.tracks[0];
        assert_eq!(track.automation[0].target, target);
        assert_eq!(track.automation[0].points[0].value, 0.6);
        let (node, param, value) = studio.session_envelope_target(track, target).unwrap();
        assert_eq!(node, Studio::live_audio_bus_node(1).unwrap());
        assert_eq!(
            param,
            AutomationParam::NativeEffect {
                device: 3,
                param: 0
            }
        );
        assert_eq!(value, 0.6);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn rack_editor_maps_two_grouped_devices_and_adds_a_parallel_branch() {
        let (mut studio, mut track, path) = audio_fixture("macro-editor");
        for (uid, kind) in [
            (3, BuiltinEffectKind::Saturator),
            (4, BuiltinEffectKind::Filter),
        ] {
            let mut effect = BuiltinEffect::new(kind);
            effect.uid = uid;
            track.effects.push(effect);
        }
        studio.project.tracks.push(track);
        let rack_uid = studio
            .project
            .group_effects(1, &[TrackEffectRef::Builtin(3), TrackEffectRef::Builtin(4)])
            .unwrap();
        let drive = MacroTarget::Native {
            uid: 3,
            param: EffectParam::SatDrive as u16,
        };
        let cutoff = MacroTarget::Native {
            uid: 4,
            param: EffectParam::Cutoff as u16,
        };
        for target in [drive, cutoff] {
            studio
                .apply_rack_edit(1, rack_uid, RackEdit::Assign { control: 0, target })
                .unwrap();
        }
        let endpoint = MacroMapping {
            target: cutoff,
            min: 0.8,
            max: 0.25,
        };
        studio
            .apply_rack_edit(
                1,
                rack_uid,
                RackEdit::Range {
                    control: 0,
                    mapping: endpoint,
                },
            )
            .unwrap();
        studio
            .apply_rack_edit(
                1,
                rack_uid,
                RackEdit::Assign {
                    control: 2,
                    target: cutoff,
                },
            )
            .unwrap();
        assert_eq!(
            studio.project.tracks[0].racks[0].macros[2].mappings,
            [endpoint]
        );
        studio
            .apply_rack_edit(
                1,
                rack_uid,
                RackEdit::Assign {
                    control: 0,
                    target: cutoff,
                },
            )
            .unwrap();

        studio
            .apply_rack_edit(1, rack_uid, RackEdit::AddChain)
            .unwrap();
        let parallel = studio.project.tracks[0].racks[0].chains[1].uid;
        studio
            .apply_rack_edit(
                1,
                rack_uid,
                RackEdit::AddEffect {
                    chain: parallel,
                    kind: BuiltinEffectKind::VocalReverb,
                },
            )
            .unwrap();
        studio
            .apply_rack_edit(
                1,
                rack_uid,
                RackEdit::Mix {
                    chain: parallel,
                    level: 0.4,
                    pan: 0.0,
                    mute: false,
                    solo: false,
                },
            )
            .unwrap();
        assert!(studio.fx_rebuild_pending);
        let project_json = daw_core::project_to_json(&studio.project, false).unwrap();
        let project = daw_core::load_project_bytes(&project_json).unwrap().project;
        let rack = &project.tracks[0].racks[0];
        assert_eq!(rack.macros[0].mappings.len(), 2);
        assert!(rack.macros[0].mappings.contains(&endpoint));
        assert_eq!(rack.chains[1].volume, 0.4);
        assert!(
            matches!(&rack.chains[1].devices[0], RackDevice::Builtin(effect) if effect.kind == BuiltinEffectKind::VocalReverb)
        );
        studio.project = project;
        studio.compiled_graph_with_live(false).unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn instrument_rack_creation_accepts_native_branches_and_protects_the_track_slot() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Instrument rack editor", Tempo::default());
        studio
            .project
            .tracks
            .push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        studio.create_channel_instrument_rack(1).unwrap();
        let rack = Studio::instrument_rack(&studio.project.tracks[0]).unwrap();
        let uid = rack.uid;
        let first = rack.chains[0].uid;
        let native = daw_engine::NativeKind::Poly;
        studio
            .apply_rack_edit(
                1,
                uid,
                RackEdit::SetInstrument {
                    chain: first,
                    instrument: Box::new(BuiltinInstrument::native(
                        native.bank(),
                        "Poly",
                        native.default_values(),
                    )),
                },
            )
            .unwrap();
        studio
            .apply_rack_edit(
                1,
                uid,
                RackEdit::Zones {
                    chain: first,
                    selector: None,
                    key: Some([0, 60]),
                    velocity: None,
                },
            )
            .unwrap();
        studio.apply_rack_edit(1, uid, RackEdit::AddChain).unwrap();
        let second = studio.project.tracks[0].racks[0].chains[1].uid;
        studio
            .apply_rack_edit(
                1,
                uid,
                RackEdit::Zones {
                    chain: second,
                    selector: None,
                    key: Some([61, 127]),
                    velocity: Some([80, 127]),
                },
            )
            .unwrap();
        let with_rack = studio.project.clone();
        studio.assign_native_device(daw_engine::NativeKind::Piano, 0);
        assert_eq!(studio.project, with_rack);
        assert!(studio.create_channel_instrument_rack(1).is_err());
        assert_eq!(studio.project, with_rack);
        assert!(studio.compiled_graph_with_live(false).is_ok());
    }

    fn assert_held_rack_child_survives_swap(mut studio: Studio, device: BuiltinInstrument) {
        studio.project = Project::new("Held rack voice", Tempo::default());
        let mut chain = RackChain::new(3);
        chain.instrument = Some(RackInstrument::Native(Box::new(device)));
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        track.racks.push(DeviceRack {
            uid: 2,
            kind: RackKind::Instrument,
            selector: 0,
            chains: vec![chain],
            macros: Default::default(),
        });
        track.device_chain = Some(daw_core::TrackDeviceChain {
            instrument_rack: Some(2),
            ..Default::default()
        });
        studio.project.tracks.push(track);
        let original = studio.compiled_graph_with_live(false).unwrap();
        let node = Studio::track_midi_node(1).unwrap();
        let keys = original.node_keys();
        let (mut control, mut engine) = daw_engine::create_engine(original);
        control
            .immediate(EngineCommand::SetMonitoring(true))
            .unwrap();
        control
            .immediate(EngineCommand::NoteOn {
                node,
                note: 60,
                velocity: 127,
            })
            .unwrap();
        let mut out = [0.0; 1024];
        engine.process_interleaved(&mut out, 2);
        assert!(out.iter().any(|sample| sample.abs() > 0.0001));

        studio.project.tracks[0].name = "Renamed".into();
        let replacement = studio.compiled_graph_with_live(false).unwrap();
        assert_eq!(replacement.node_keys(), keys);
        assert!(control.replace_graph_live(replacement, 1).is_ok());
        engine.process_interleaved(&mut out, 2);
        assert!(out[512..].iter().any(|sample| sample.abs() > 0.0001));
    }

    #[test]
    fn session_instrument_pre_fx_tap_matches_the_track_gate_during_a_tail() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Session;
        studio.project = Project::new("Tap a rack", Tempo::default());
        studio.project.session = Some(daw_core::Session {
            scenes: vec![30],
            ..Default::default()
        });
        let mut track = Track::new(1, "Instrument", TrackKind::Midi);
        let mut chain = RackChain::new(3);
        chain.instrument = Some(RackInstrument::Sine);
        chain
            .devices
            .push(RackDevice::Builtin(Box::new(BuiltinEffect::new(
                BuiltinEffectKind::VocalReverb,
            ))));
        track.racks.push(DeviceRack {
            uid: 2,
            kind: RackKind::Instrument,
            selector: 0,
            chains: vec![chain],
            macros: Default::default(),
        });
        track.device_chain = Some(daw_core::TrackDeviceChain {
            instrument_rack: Some(2),
            ..Default::default()
        });
        track.session_slots.insert(
            30,
            Clip {
                id: 20,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(PPQ),
                kind: ClipKind::Midi(daw_core::MidiClip::new(vec![daw_core::MidiNote { expression: None,
                    step: Default::default(),
                    pitch: 60,
                    start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(PPQ),
                    velocity: 127,
                    muted: false,
                }])),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            },
        );
        let mut listener = Track::new(4, "Tap", TrackKind::Audio);
        listener.armed = true;
        listener.input_tap = Some(AudioInputTap::Track {
            track_id: 1,
            stage: TrackTapStage::PreFx,
        });
        studio.project.tracks.extend([track, listener]);
        studio.session_active.insert(1, 20);
        studio.toggle_input_monitor(4); // Arming alone would keep the tap silent.
        assert!(studio.input_monitored(4), "{:?}", studio.error);
        let mut make_engine = |target| {
            let graph = studio
                .compiled_export_routing(PluginGraphMode::Disabled, false, Some(target))
                .unwrap();
            let (mut control, engine) = daw_engine::create_engine(graph);
            control.immediate(EngineCommand::Play).unwrap();
            (control, engine)
        };
        let (mut source_control, mut source) = make_engine(1);
        let (mut tap_control, mut tap) = make_engine(4);
        let (mut expected, mut actual) = ([0.0; 512], [0.0; 512]);
        for _ in 0..16 {
            source.process_interleaved(&mut expected, 2);
            tap.process_interleaved(&mut actual, 2);
            assert_eq!(expected, actual);
        }
        assert!(expected.iter().any(|sample| sample.abs() > 0.0001));
        let mut stop = daw_engine::session::SessionLaunch::new(0);
        stop.tracks[0] = daw_engine::session::TrackLaunch::Stop;
        source_control.launch_session(stop).unwrap();
        tap_control.launch_session(stop).unwrap();
        source.process_interleaved(&mut expected, 2);
        tap.process_interleaved(&mut actual, 2);
        assert_eq!(expected, actual);
        assert!(expected[..252].iter().any(|sample| sample.abs() > 0.0001));
        assert!(expected[256..].iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn saved_audio_rack_and_macro_use_the_normal_studio_compiler() {
        let (mut studio, mut track, path) = audio_fixture("parallel");
        let chain = |uid, name: &str, devices| RackChain {
            uid,
            name: name.into(),
            volume: 0.5,
            pan: 0.0,
            mute: false,
            solo: false,
            selector_zone: None,
            key_zone: None,
            velocity_zone: None,
            instrument: None,
            devices,
        };
        let mut utility = BuiltinEffect::new(BuiltinEffectKind::Utility);
        utility.uid = 6;
        let mut rack = DeviceRack {
            uid: 3,
            kind: RackKind::Audio,
            selector: 0,
            chains: vec![
                chain(4, "Dry", vec![]),
                chain(5, "Effect", vec![RackDevice::Builtin(Box::new(utility))]),
            ],
            macros: Default::default(),
        };
        let param = EffectParam::UtilityGain as u16;
        let info = effect_param_info(BuiltinEffectKind::Utility, param).unwrap();
        rack.macros[0].mappings.push(MacroMapping {
            target: MacroTarget::Native { uid: 6, param },
            min: info.normalize(0.0),
            max: info.normalize(-12.0),
        });
        track.device_chain = Some(daw_core::TrackDeviceChain {
            effects: vec![TrackEffectRef::Rack(3)],
            ..Default::default()
        });
        track.racks.push(rack);
        let mut lane = daw_core::AutomationLane::new(daw_core::AutomationTarget::DeviceParam {
            device_uid: 3,
            param: 0,
        });
        lane.set_point(MusicalTime::ZERO, 1.0);
        track.automation.push(lane);
        studio.project.tracks.push(track);
        let reopened = daw_core::load_project_bytes(
            &daw_core::project_to_json(&studio.project, true).unwrap(),
        )
        .unwrap();
        studio.project = reopened.project;

        let render = |studio: &mut Studio| {
            let mut graph = studio.compiled_graph_with_live(false).unwrap();
            let schedule = studio.compiled_arrangement_schedule();
            graph.set_sequencer(daw_engine::ArrangementSequencer::new(&schedule));
            let (mut controller, mut engine) = daw_engine::create_engine(graph);
            controller.seek_arrangement(0, 1).unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            let mut samples = [0.0; 128];
            engine.process_interleaved(&mut samples, 2);
            samples
        };
        let expected = 0.125 * (0.5 + 0.5 * 10_f32.powf(-12.0 / 20.0));
        assert!(
            render(&mut studio)
                .iter()
                .all(|sample| (*sample - expected).abs() < 1e-6)
        );

        studio.project.tracks[0].group_id = Some(7);
        studio.project.tracks[0].sends.push(daw_core::TrackSend {
            return_id: 8,
            level: 0.4,
            pre_fader: true,
        });
        for (track_id, kind, gain) in [(7, TrackKind::Group, 0.5), (8, TrackKind::Return, 0.25)] {
            let mut track = Track::new(track_id, "Route rack", kind);
            let mut branch = chain(track_id * 100 + 1, "Dry", Vec::new());
            branch.volume = gain;
            let uid = track_id * 100;
            track.racks.push(DeviceRack {
                uid,
                kind: RackKind::Audio,
                selector: 0,
                chains: vec![branch],
                macros: Default::default(),
            });
            track.device_chain = Some(daw_core::TrackDeviceChain {
                effects: vec![TrackEffectRef::Rack(uid)],
                ..Default::default()
            });
            studio.project.tracks.push(track);
        }
        let routed = render(&mut studio);
        let expected = expected * (0.5 + 0.4 * 0.25);
        assert!(
            routed
                .iter()
                .all(|sample| (*sample - expected).abs() < 1e-6),
            "{routed:?}"
        );
        std::fs::remove_file(path).unwrap();
    }
}
