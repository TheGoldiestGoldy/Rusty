// SPDX-License-Identifier: GPL-3.0-or-later
// Device presets, the preset strip and live A/B comparison (brief 320).
//
// Factory presets are compiled in; user presets are .rustypreset documents
// in the owner's preset folder. A/B keeps the two snapshots in this session
// only, applies the chosen set through the same live parameter path as a
// knob (no graph rebuild), and stores just the active side in the project
// (schema 11). Undo clears the session snapshots because the restored
// project is then the truth.

/// Identifies one card that can carry a preset strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PresetTarget {
    Effect { track: u64, uid: u64 },
    Midi { track: u64, uid: u64 },
    Instrument { track: u64 },
    Plugin { track: u64, index: usize },
    Rack { track: u64, uid: u64 },
}

impl PresetTarget {
    /// Session-map key. Plug-ins use a private high bit so their slot index
    /// cannot collide with a device uid.
    fn key(self) -> (u64, u64) {
        const PLUGIN_KEY: u64 = 1 << 63;
        match self {
            Self::Effect { track, uid } | Self::Midi { track, uid } | Self::Rack { track, uid } => (track, uid),
            Self::Instrument { track } => (track, daw_core::INSTRUMENT_DEVICE),
            Self::Plugin { track, index } => (track, PLUGIN_KEY | index as u64),
        }
    }

    fn track(self) -> u64 {
        match self {
            Self::Effect { track, .. }
            | Self::Midi { track, .. }
            | Self::Instrument { track }
            | Self::Plugin { track, .. }
            | Self::Rack { track, .. } => track,
        }
    }
}

#[derive(Clone, Debug)]
struct CurrentPreset {
    name: String,
    id: String,
    path: Option<PathBuf>,
}

#[derive(Clone, Debug)]
struct PresetChoice {
    preset: daw_core::DevicePreset,
    id: String,
    path: Option<PathBuf>,
}

#[derive(Clone, Debug)]
struct AbSlots {
    a: daw_core::DevicePreset,
    b: daw_core::DevicePreset,
}

#[derive(Clone, Debug)]
struct PresetSaveDialog {
    target: PresetTarget,
    name: String,
}

#[derive(Default)]
struct PresetUi {
    store: Option<daw_core::PresetStore>,
    user: Vec<daw_core::StoredPreset>,
    errors: Vec<String>,
    favourites: daw_core::PresetFavourites,
    loaded: bool,
    /// Factory and user choices per device kind, built on demand.
    choices: HashMap<String, Vec<PresetChoice>>,
    /// The user/factory preset a card last loaded, for SAVE and ★.
    current: HashMap<(u64, u64), CurrentPreset>,
    /// Session-only A/B snapshots.
    ab: HashMap<(u64, u64), AbSlots>,
    browse: HashMap<(u64, u64), usize>,
    dialog: Option<PresetSaveDialog>,
}

impl PresetUi {
    fn reset_session_state(&mut self) {
        self.ab.clear();
        self.current.clear();
        self.browse.clear();
        self.dialog = None;
    }
}

#[derive(Clone, Debug)]
struct PresetStripInfo {
    target: PresetTarget,
    label: String,
    kind_label: String,
    favourite: bool,
    side: daw_core::AbSide,
    enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PresetAction {
    Browse(PresetTarget, i32),
    Save(PresetTarget),
    SaveAs(PresetTarget),
    Favourite(PresetTarget),
    Ab(PresetTarget, daw_core::AbSide),
    AbCopy(PresetTarget),
}

/// The card's compact preset and A/B row. Free function so a card may call
/// it while the project device is mutably borrowed.
fn preset_strip_ui(ui: &mut egui::Ui, info: &PresetStripInfo) -> Option<PresetAction> {
    let key = info.target.key();
    let mut action = None;
    if !info.enabled {
        ui.weak("finish the take to change presets or compare a/b.");
        return None;
    }
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("preset").font(eg_mono(8.5)).color(EG_ASH));
        if eg_key(ui, ("preset-prev", key), Vec2::new(18.0, 18.0), "‹", false, EgKeyStyle::Toggle)
            .help("PREVIOUS PRESET", "load the previous factory or user preset for this device.")
            .clicked()
        {
            action = Some(PresetAction::Browse(info.target, -1));
        }
        let width = (ui.available_width() - 118.0).max(64.0);
        ui.add_sized(
            Vec2::new(width, 18.0),
            egui::Label::new(
                egui::RichText::new(&info.label)
                    .font(eg_mono(10.0))
                    .color(EG_BONE),
            ),
        )
        .on_hover_text(format!("{} preset. {} means edited settings.", info.kind_label, "CUSTOM"));
        if eg_key(ui, ("preset-next", key), Vec2::new(18.0, 18.0), "›", false, EgKeyStyle::Toggle)
            .help("NEXT PRESET", "load the next factory or user preset for this device.")
            .clicked()
        {
            action = Some(PresetAction::Browse(info.target, 1));
        }
        if eg_key(
            ui,
            ("preset-fav", key),
            Vec2::new(22.0, 18.0),
            if info.favourite { "★" } else { "☆" },
            info.favourite,
            EgKeyStyle::Toggle,
        )
        .help("FAVOURITE", "mark this preset as a favourite. favourites list first.")
        .clicked()
        {
            action = Some(PresetAction::Favourite(info.target));
        }
    });
    ui.horizontal(|ui| {
        if eg_key(ui, ("preset-save", key), Vec2::new(44.0, 18.0), "SAVE", false, EgKeyStyle::Toggle)
            .help("SAVE", "save the current settings back to this user preset, or name a new one.")
            .clicked()
        {
            action = Some(PresetAction::Save(info.target));
        }
        if eg_key(ui, ("preset-save-as", key), Vec2::new(58.0, 18.0), "SAVE AS", false, EgKeyStyle::Toggle)
            .help("SAVE AS", "save the current settings as a new user preset.")
            .clicked()
        {
            action = Some(PresetAction::SaveAs(info.target));
        }
        ui.add_space(4.0);
        ui.label(egui::RichText::new("A/B").font(eg_mono(8.5)).color(EG_ASH));
        if eg_key(
            ui,
            ("preset-a", key),
            Vec2::new(22.0, 18.0),
            "A",
            info.side == daw_core::AbSide::A,
            EgKeyStyle::Toggle,
        )
        .help("SIDE A", "switch to comparison side a without rebuilding the graph.")
        .clicked()
        {
            action = Some(PresetAction::Ab(info.target, daw_core::AbSide::A));
        }
        if eg_key(
            ui,
            ("preset-b", key),
            Vec2::new(22.0, 18.0),
            "B",
            info.side == daw_core::AbSide::B,
            EgKeyStyle::Toggle,
        )
        .help("SIDE B", "switch to comparison side b without rebuilding the graph.")
        .clicked()
        {
            action = Some(PresetAction::Ab(info.target, daw_core::AbSide::B));
        }
        if eg_key(ui, ("preset-a-to-b", key), Vec2::new(42.0, 18.0), "A→B", false, EgKeyStyle::Toggle)
            .help("COPY A TO B", "copy side a's settings over side b.")
            .clicked()
        {
            action = Some(PresetAction::AbCopy(info.target));
        }
    });
    action
}

fn is_native_instrument_bank(bank: &str) -> bool {
    daw_engine::NativeKind::from_bank(bank).is_some()
}

/// True when applying the payload changes the graph's device structure
/// (sound source or samples) rather than only live parameter values.
fn instrument_structure_changes(
    before: &daw_core::BuiltinInstrument,
    after: &daw_core::BuiltinInstrument,
) -> bool {
    // Loading the same payload (an A/B side or a preset identical to the
    // current sound) cannot change the graph, even for a SoundFont whose
    // bank/preset normally has no live parameter path.
    if before == after {
        return false;
    }
    if before.bank != after.bank {
        return true;
    }
    let sampler_sample = |instrument: &daw_core::BuiltinInstrument| {
        instrument.sampler.as_ref().and_then(|state| state.sample.clone())
    };
    if sampler_sample(before) != sampler_sample(after) {
        return true;
    }
    let pad_samples = |instrument: &daw_core::BuiltinInstrument| {
        instrument.drum_rack.as_ref().map(|rack| {
            rack.all_pads()
                .map(|pad| (
                    pad.note, pad.sample.clone(), pad.layers.clone(), pad.region,
                    pad.fade_in_ms, pad.fade_out_ms, pad.reversed,
                ))
                .collect::<Vec<_>>()
        })
    };
    if pad_samples(before) != pad_samples(after) {
        return true;
    }
    let sfz = |instrument: &daw_core::BuiltinInstrument| {
        instrument
            .multisampler
            .as_ref()
            .and_then(|state| state.sfz.clone())
    };
    if sfz(before) != sfz(after) {
        return true;
    }
    // SoundFont assignments have no live parameter path: their bank/preset
    // must be compiled into the instrument node.
    let soundfont = |instrument: &daw_core::BuiltinInstrument| {
        !is_native_instrument_bank(&instrument.bank)
            && !matches!(
                instrument.bank.as_str(),
                daw_core::LNF1_BANK
                    | daw_core::SAMPLER_BANK
                    | daw_core::DRUM_RACK_BANK
                    | daw_core::MULTISAMPLER_BANK
            )
    };
    soundfont(after)
}

impl Studio {
    fn ensure_presets_loaded(&mut self) {
        if self.presets.loaded {
            return;
        }
        self.presets.loaded = true;
        self.refresh_presets();
    }

    fn refresh_presets(&mut self) {
        self.presets.choices.clear();
        let store = match self.presets.store.clone() {
            Some(store) => store,
            None => {
                let Some(store) = daw_core::PresetStore::user() else {
                    return;
                };
                store
            }
        };
        let (user, errors) = store.list();
        self.presets.favourites = store.favourites();
        self.presets.user = user;
        self.presets.errors = errors;
        self.presets.store = Some(store);
    }

    /// Factory and user presets for one exact `device_kind`, favourites
    /// first. Built once per kind; SAVE and refresh invalidate the cache.
    fn ensure_preset_choices(&mut self, device_kind: &str) {
        if self.presets.choices.contains_key(device_kind) {
            return;
        }
        let mut choices: Vec<PresetChoice> = Vec::new();
        if let Some(slug) = device_kind.strip_prefix("native_effect/")
            && let Some(kind) = daw_core::effect_kind_from_slug(slug)
        {
            for factory in daw_core::factory_effect_presets(kind) {
                let preset = daw_core::factory_effect_preset(kind, factory);
                choices.push(PresetChoice {
                    id: daw_core::factory_preset_id(device_kind, preset.name.as_str()),
                    preset,
                    path: None,
                });
            }
        }
        if let Some(bank) = device_kind.strip_prefix("native_instrument/")
            && let Some(native) = daw_engine::NativeKind::from_bank(bank)
        {
            for preset in native.presets() {
                let instrument = daw_core::BuiltinInstrument::native(
                    native.bank(),
                    preset.name,
                    preset.values.to_vec(),
                );
                let preset = daw_core::instrument_preset(&instrument, preset.name);
                choices.push(PresetChoice {
                    id: daw_core::factory_preset_id(device_kind, preset.name.as_str()),
                    preset,
                    path: None,
                });
            }
        }
        if let Some(store) = &self.presets.store {
            for stored in &self.presets.user {
                if stored.preset.device_kind != device_kind {
                    continue;
                }
                choices.push(PresetChoice {
                    id: store.id_for(&stored.path),
                    preset: stored.preset.clone(),
                    path: Some(stored.path.clone()),
                });
            }
        }
        let favourites = &self.presets.favourites.ids;
        choices.sort_by(|a, b| {
            favourites
                .contains(&b.id)
                .cmp(&favourites.contains(&a.id))
                .then_with(|| a.preset.name.to_lowercase().cmp(&b.preset.name.to_lowercase()))
        });
        self.presets.choices.insert(device_kind.to_owned(), choices);
    }

    /// `native_effect/eq3`-style identity of the target's current device.
    fn preset_kind(&self, target: PresetTarget) -> Option<String> {
        match target {
            PresetTarget::Effect { track, uid } => self
                .effect_chain(track)?
                .iter()
                .find(|effect| effect.uid == uid)
                .map(|effect| daw_core::effect_device_kind(effect.kind)),
            PresetTarget::Midi { track, uid } => self
                .project
                .tracks
                .iter()
                .find(|candidate| candidate.id == track)?
                .midi_effects
                .iter()
                .find(|effect| effect.uid == uid)
                .map(|effect| daw_core::midi_device_kind(effect.kind)),
            PresetTarget::Instrument { track } => self
                .project
                .tracks
                .iter()
                .find(|candidate| candidate.id == track)?
                .instrument
                .as_ref()
                .map(daw_core::instrument_device_kind),
            PresetTarget::Plugin { track, index } => self
                .project
                .tracks
                .iter()
                .find(|candidate| candidate.id == track)?
                .live_inserts
                .get(index)
                .map(daw_core::plugin_device_kind),
            PresetTarget::Rack { track, uid } => self.project.tracks.iter()
                .find(|candidate| candidate.id == track)?.racks.iter().find(|rack| rack.uid == uid)
                .map(|rack| match rack.kind {
                    RackKind::Audio => "rack/audio".into(),
                    RackKind::Instrument => "rack/instrument".into(),
                }),
        }
    }

    fn preset_info(&mut self, target: PresetTarget, enabled: bool) -> Option<PresetStripInfo> {
        self.ensure_presets_loaded();
        let kind = self.preset_kind(target)?;
        self.ensure_preset_choices(&kind);
        let key = target.key();
        let current = self.presets.current.get(&key).cloned();
        let default_label = match target {
            PresetTarget::Instrument { track } => self
                .project
                .tracks
                .iter()
                .find(|candidate| candidate.id == track)
                .and_then(|track| track.instrument.as_ref())
                .map(|instrument| instrument.preset.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let label = current
            .as_ref()
            .map(|current| current.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| {
                if default_label.is_empty() {
                    "CUSTOM".into()
                } else {
                    default_label
                }
            });
        let favourite = current
            .as_ref()
            .is_some_and(|current| self.presets.favourites.ids.contains(&current.id));
        let side = self.preset_ab_side(target)?;
        Some(PresetStripInfo {
            target,
            kind_label: kind,
            label,
            favourite,
            side,
            enabled,
        })
    }

    /// The uid the project persists for this device's A/B side.
    fn preset_ab_device(&self, target: PresetTarget) -> Option<u64> {
        match target {
            PresetTarget::Effect { uid, .. } | PresetTarget::Midi { uid, .. } => Some(uid),
            PresetTarget::Rack { .. } => None,
            PresetTarget::Instrument { .. } => Some(daw_core::INSTRUMENT_DEVICE),
            PresetTarget::Plugin { track, index } => self
                .project
                .tracks
                .iter()
                .find(|candidate| candidate.id == track)?
                .live_inserts
                .get(index)
                .map(|insert| insert.uid),
        }
    }

    fn preset_ab_side(&self, target: PresetTarget) -> Option<daw_core::AbSide> {
        let device = self.preset_ab_device(target)?;
        Some(self.project.ab_side(target.track(), device))
    }

    /// Capture the target as an in-memory snapshot or a savable preset.
    fn capture_device_preset(&mut self, target: PresetTarget) -> Option<daw_core::DevicePreset> {
        match target {
            PresetTarget::Effect { track, uid } => self
                .effect_chain(track)?
                .iter()
                .find(|effect| effect.uid == uid)
                .map(|effect| daw_core::effect_preset(effect, "snapshot")),
            PresetTarget::Midi { track, uid } => self
                .project
                .tracks
                .iter()
                .find(|candidate| candidate.id == track)?
                .midi_effects
                .iter()
                .find(|effect| effect.uid == uid)
                .map(|effect| daw_core::midi_effect_preset(effect, "snapshot")),
            PresetTarget::Instrument { track } => self
                .project
                .tracks
                .iter()
                .find(|candidate| candidate.id == track)?
                .instrument
                .as_ref()
                .map(|instrument| daw_core::instrument_preset(instrument, "snapshot")),
            PresetTarget::Rack { track, uid } => {
                self.capture_live_plugin_state(track);
                self.project.tracks.iter()
                    .find(|candidate| candidate.id == track)?.racks.iter().find(|rack| rack.uid == uid)
                    .map(|rack| daw_core::preset::rack_preset(rack, "snapshot"))
            }
            PresetTarget::Plugin { track, index } => {
                self.capture_live_plugin_state(track);
                let params = self
                    .plugin_control(track, index)
                    .and_then(|control| {
                        control.with_params(|table| {
                            table
                                .params
                                .iter()
                                .map(|param| (param.info.id, param.value))
                                .collect::<Vec<_>>()
                        })
                    })
                    .unwrap_or_default();
                let insert = self
                    .project
                    .tracks
                    .iter()
                    .find(|candidate| candidate.id == track)?
                    .live_inserts
                    .get(index)?
                    .clone();
                Some(daw_core::plugin_preset(&insert, &params, "snapshot"))
            }
        }
    }

    fn capture_live_plugin_state(&mut self, track: u64) {
        if self.driver.is_some() {
            self.capture_live_plugin_states(Some(track));
        }
    }

    /// Send every MIDI-FX value of a track to the running graph through the
    /// existing automation command. `automate_param` is allocation-free and
    /// updates the compiled chain in place, so A/B needs no rebuild.
    fn push_midi_fx_params(&mut self, track_id: u64) {
        let effects = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .map(|track| track.midi_effects.clone())
            .unwrap_or_default();
        let Some(driver) = self.driver.as_mut() else {
            return;
        };
        let session = self.playback_view == View::Session;
        let mut nodes = vec![Self::track_midi_node(track_id).ok()];
        if session {
            nodes.push(Self::session_midi_node(track_id).ok());
        }
        for effect in effects {
            for &(index, ..) in daw_core::midi_effect_params(effect.kind) {
                let Some(info) = daw_core::midi_effect_param_info(effect.kind, index) else {
                    continue;
                };
                let value = info.normalize(effect.value(usize::from(index)));
                for node in nodes.iter().flatten() {
                    let _ = driver.controller().immediate(
                        daw_engine::EngineCommand::AutomateNativeEffect {
                            node: *node,
                            device: effect.uid,
                            param: index,
                            value,
                            frames: 0,
                        },
                    );
                }
            }
        }
    }

    /// Push an instrument payload to the running device without a rebuild
    /// where that family has a live parameter store.
    fn push_instrument_values(&mut self, track_id: u64) {
        let Some(instrument) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .cloned()
        else {
            return;
        };
        if let Some(values) = &instrument.native_params {
            self.native_handles
                .entry((track_id, instrument.uid))
                .or_insert_with(|| daw_engine::NativeParamStore::new(values))
                .set_values(values);
        }
        if let Some(values) = instrument.lnf1_params
            && let Some(handle) = self.lnf1_handles.get(&(track_id, instrument.uid))
        {
            handle.set_params(daw_engine::Lnf1Params::from_values(values));
        }
        if let Some(state) = &instrument.multisampler
            && let Some(handle) = self.multi_handles.get(&(track_id, instrument.uid))
        {
            handle.set(state);
        }
        self.sync_native_handles();
    }

    /// Apply a validated preset to one card. Every family keeps the device's
    /// stable identity and bypass; live families update their running DSP.
    fn apply_device_preset(
        &mut self,
        target: PresetTarget,
        preset: &daw_core::DevicePreset,
    ) -> Result<(), String> {
        match target {
            PresetTarget::Effect { track, uid } => {
                let before = self
                    .effect_chain(track)
                    .map(|effects| effect_chain_structure(effects))
                    .ok_or("the effect is no longer in this track")?;
                let effect = self
                    .effect_chain_mut(track)
                    .and_then(|effects| effects.iter_mut().find(|effect| effect.uid == uid))
                    .ok_or("the effect is no longer in this track")?;
                daw_core::apply_effect_preset(effect, preset)?;
                // A preset that changes a structural parameter (for example
                // the flanger's through-zero mode) must rebuild and report its
                // new latency instead of only updating the live bank.
                self.effect_chain_edited(track, &before);
            }
            PresetTarget::Midi { track, uid } => {
                let effect = self
                    .project
                    .track_mut(track)
                    .ok_or("the track no longer exists")?
                    .midi_effects
                    .iter_mut()
                    .find(|effect| effect.uid == uid)
                    .ok_or("the midi effect is no longer in this track")?;
                daw_core::apply_midi_effect_preset(effect, preset)?;
                self.push_midi_fx_params(track);
            }
            PresetTarget::Instrument { track } => {
                let before = self
                    .project
                    .tracks
                    .iter()
                    .find(|candidate| candidate.id == track)
                    .and_then(|candidate| candidate.instrument.clone())
                    .ok_or("the track has no instrument")?;
                let after = self
                    .project
                    .track_mut(track)
                    .and_then(|candidate| candidate.instrument.as_mut())
                    .ok_or("the track has no instrument")?;
                daw_core::apply_instrument_preset(after, preset)?;
                let after = after.clone();
                let structural = instrument_structure_changes(&before, &after);
                self.push_instrument_values(track);
                if structural {
                    self.soundfont_rebuild_pending = true;
                    self.restart_for_edit();
                }
            }
            PresetTarget::Plugin { track, index } => {
                let insert = self
                    .project
                    .track_mut(track)
                    .and_then(|candidate| candidate.live_inserts.get_mut(index))
                    .ok_or("the plug-in is no longer in this track")?;
                let params = daw_core::apply_plugin_preset(insert, preset)?;
                if let Some(control) = self.plugin_control(track, index) {
                    for (id, value) in params {
                        let _ = control.set_param(id, value);
                    }
                }
            }
            PresetTarget::Rack { .. } => return Err("load rack presets from the Library".into()),
        }
        self.dirty = true;
        Ok(())
    }

    fn preset_choices(&mut self, target: PresetTarget) -> Option<(String, Vec<PresetChoice>)> {
        let kind = self.preset_kind(target)?;
        self.ensure_presets_loaded();
        self.ensure_preset_choices(&kind);
        let choices = self.presets.choices.get(&kind)?.clone();
        Some((kind, choices))
    }

    fn browse_preset(&mut self, target: PresetTarget, step: i32) {
        let Some((kind, choices)) = self.preset_choices(target) else {
            self.status = "this device has no preset browser".into();
            return;
        };
        if choices.is_empty() {
            self.status = format!("no {kind} presets yet. use save as on the card first.");
            return;
        }
        let key = target.key();
        let current = self.presets.current.get(&key).cloned();
        let base = current
            .as_ref()
            .and_then(|current| choices.iter().position(|choice| choice.id == current.id))
            .or_else(|| self.presets.browse.get(&key).copied())
            .unwrap_or(0);
        let index = (base as i64 + i64::from(step)).rem_euclid(choices.len() as i64) as usize;
        let choice = choices[index].clone();
        if let Err(error) = self.apply_device_preset(target, &choice.preset) {
            self.error = Some(error);
            return;
        }
        self.presets.browse.insert(key, index);
        self.presets.current.insert(
            key,
            CurrentPreset {
                name: choice.preset.name.clone(),
                id: choice.id,
                path: choice.path,
            },
        );
        self.status = format!("preset: {}", choice.preset.name);
    }

    fn save_preset_dialog(&mut self, target: PresetTarget) {
        let key = target.key();
        let name = self
            .presets
            .current
            .get(&key)
            .map(|current| current.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "new preset".into());
        self.presets.dialog = Some(PresetSaveDialog { target, name });
    }

    fn save_current_preset(&mut self, target: PresetTarget) {
        let key = target.key();
        let Some(current) = self.presets.current.get(&key).cloned() else {
            self.save_preset_dialog(target);
            return;
        };
        let Some(path) = current.path else {
            self.save_preset_dialog(target);
            return;
        };
        let Some(mut preset) = self.capture_device_preset(target) else {
            self.error = Some("the device disappeared before it could be saved".into());
            return;
        };
        preset.name = current.name;
        let Some(store) = &self.presets.store else {
            self.error = Some("no user preset folder is available".into());
            return;
        };
        match store.save_to(&path, &preset) {
            Ok(()) => {
                self.presets.current.insert(
                    key,
                    CurrentPreset {
                        name: preset.name.clone(),
                        id: store.id_for(&path),
                        path: Some(path),
                    },
                );
                self.refresh_presets();
                self.status = format!("preset saved: {}", preset.name);
            }
            Err(error) => self.error = Some(format!("could not save the preset: {error}")),
        }
    }

    fn save_preset_as(&mut self, target: PresetTarget, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            self.error = Some("give the preset a name".into());
            return;
        }
        let Some(mut preset) = self.capture_device_preset(target) else {
            self.error = Some("the device disappeared before it could be saved".into());
            return;
        };
        preset.name = name.to_string();
        let Some(store) = &self.presets.store else {
            self.error = Some("no user preset folder is available".into());
            return;
        };
        let path = store.path_for(&preset);
        let current_path = self
            .presets
            .current
            .get(&target.key())
            .and_then(|current| current.path.as_ref());
        if path.exists() && current_path != Some(&path) {
            self.error = Some(format!(
                "a preset named “{name}” already exists. choose another name."
            ));
            return;
        }
        match store.save(&preset) {
            Ok(saved) => {
                self.presets.current.insert(
                    target.key(),
                    CurrentPreset {
                        name: preset.name.clone(),
                        id: store.id_for(&saved),
                        path: Some(saved),
                    },
                );
                self.presets.dialog = None;
                self.refresh_presets();
                self.status = format!("preset saved: {}", preset.name);
            }
            Err(error) => self.error = Some(format!("could not save the preset: {error}")),
        }
    }

    fn toggle_preset_favourite(&mut self, target: PresetTarget) {
        let Some(current) = self.presets.current.get(&target.key()).cloned() else {
            self.status = "load or save a preset before marking a favourite".into();
            return;
        };
        let Some(store) = &self.presets.store else {
            self.error = Some("no user preset folder is available".into());
            return;
        };
        let favourite = !self.presets.favourites.ids.contains(&current.id);
        match store.set_favourite(&current.id, favourite) {
            Ok(()) => {
                if favourite {
                    self.presets.favourites.ids.insert(current.id.clone());
                } else {
                    self.presets.favourites.ids.remove(&current.id);
                }
                self.presets.choices.clear();
                self.status = if favourite {
                    format!("favourite: {}", current.name)
                } else {
                    format!("removed favourite: {}", current.name)
                };
            }
            Err(error) => self.error = Some(format!("could not update favourites: {error}")),
        }
    }

    fn ab_slots(&mut self, target: PresetTarget) -> Option<AbSlots> {
        let key = target.key();
        if let Some(slots) = self.presets.ab.get(&key) {
            return Some(slots.clone());
        }
        let now = self.capture_device_preset(target)?;
        let slots = AbSlots {
            a: now.clone(),
            b: now,
        };
        self.presets.ab.insert(key, slots.clone());
        Some(slots)
    }

    fn switch_ab(&mut self, target: PresetTarget, requested: daw_core::AbSide) {
        let Some(mut slots) = self.ab_slots(target) else {
            self.error = Some("the device disappeared before it could be compared".into());
            return;
        };
        let active = self.preset_ab_side(target).unwrap_or(daw_core::AbSide::A);
        let now = self
            .capture_device_preset(target)
            .unwrap_or_else(|| match active {
                daw_core::AbSide::A => slots.a.clone(),
                daw_core::AbSide::B => slots.b.clone(),
            });
        match active {
            daw_core::AbSide::A => slots.a = now,
            daw_core::AbSide::B => slots.b = now,
        }
        let preset = match requested {
            daw_core::AbSide::A => slots.a.clone(),
            daw_core::AbSide::B => slots.b.clone(),
        };
        if let Err(error) = self.apply_device_preset(target, &preset) {
            self.error = Some(error);
            return;
        }
        self.presets.ab.insert(target.key(), slots);
        let Some(device) = self.preset_ab_device(target) else {
            return;
        };
        if self
            .project
            .set_ab_side(target.track(), device, requested)
        {
            self.dirty = true;
        }
        self.status = format!("comparing side {}", requested.label());
    }

    fn copy_ab(&mut self, target: PresetTarget) {
        let Some(mut slots) = self.ab_slots(target) else {
            self.error = Some("the device disappeared before it could be compared".into());
            return;
        };
        // Keep edits made on the active side before copying.
        let active = self.preset_ab_side(target).unwrap_or(daw_core::AbSide::A);
        if active == daw_core::AbSide::A
            && let Some(now) = self.capture_device_preset(target)
        {
            slots.a = now;
        }
        slots.b = slots.a.clone();
        if active == daw_core::AbSide::B
            && let Err(error) = self.apply_device_preset(target, &slots.b)
        {
            self.error = Some(error);
            return;
        }
        self.presets.ab.insert(target.key(), slots);
        self.status = "copied a to b".into();
    }

    fn apply_preset_action(&mut self, action: PresetAction) {
        match action {
            PresetAction::Browse(target, step) => self.browse_preset(target, step),
            PresetAction::Save(target) => self.save_current_preset(target),
            PresetAction::SaveAs(target) => self.save_preset_dialog(target),
            PresetAction::Favourite(target) => self.toggle_preset_favourite(target),
            PresetAction::Ab(target, side) => {
                if self.preset_ab_side(target) != Some(side) {
                    self.switch_ab(target, side);
                }
            }
            PresetAction::AbCopy(target) => self.copy_ab(target),
        }
    }

    fn forget_preset_comparisons(&mut self) {
        self.presets.ab.clear();
        self.presets.current.clear();
        self.presets.browse.clear();
    }

    fn draw_preset_save_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.presets.dialog.clone() else {
            return;
        };
        let mut save = false;
        let mut close = false;
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        eg_window("save preset")
            .id(egui::Id::new("save_device_preset"))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.weak("writes a .rustypreset file into your user preset folder. factory presets are never changed.");
                ui.add_space(4.0);
                let response = ui.add(
                    egui::TextEdit::singleline(&mut dialog.name).text_color(EG_BONE)
                        .hint_text("preset name")
                        .desired_width(260.0),
                );
                response.on_hover_text("a short name shown in the card display and the library.");
                ui.horizontal(|ui| {
                    if ui.button("save").help("SAVE", "write this preset to the user preset folder.").clicked() {
                        save = true;
                    }
                    if ui.button("cancel").help("CANCEL", "close without saving.").clicked() {
                        close = true;
                    }
                });
            });
        if save {
            self.save_preset_as(dialog.target, &dialog.name);
            return;
        }
        if close {
            self.presets.dialog = None;
        } else {
            self.presets.dialog = Some(dialog);
        }
    }

    /// A Library row was chosen: apply it to the first matching device on the
    /// selected track (or the master chain when MASTER is focused).
    fn apply_preset_from_library(
        &mut self,
        preset: &daw_core::DevicePreset,
        id: String,
        path: Option<PathBuf>,
    ) {
        if matches!(preset.family(), Some(daw_core::preset::PresetFamily::Rack(_))) {
            if self.master_selected()
                && matches!(preset.family(), Some(daw_core::preset::PresetFamily::Rack(
                    daw_core::device_rack::RackKind::Audio)))
            {
                self.request_master_variation(preset.clone(), id, path);
                return;
            }
            if let Err(error) = self.insert_rack_from_library(preset, id, path) {
                self.error = Some(error);
            }
            return;
        }
        let master = self.master_selected();
        let target = if master {
            self.project
                .master
                .effects
                .iter()
                .find(|effect| daw_core::effect_device_kind(effect.kind) == preset.device_kind)
                .map(|effect| PresetTarget::Effect {
                    track: MASTER_CHANNEL_KEY,
                    uid: effect.uid,
                })
        } else {
            let Some(track_id) = self.selected_track else {
                self.status = "select a track with a matching device first".into();
                return;
            };
            self.find_preset_target(track_id, preset)
        };
        match target {
            Some(target) => match self.apply_device_preset(target, preset) {
                Ok(()) => {
                    self.presets.current.insert(
                        target.key(),
                        CurrentPreset {
                            name: preset.name.clone(),
                            id,
                            path,
                        },
                    );
                    self.status = format!("preset: {}", preset.name);
                }
                Err(error) => self.error = Some(error),
            },
            None => {
                self.status = if master {
                    format!(
                        "no {} effect on the master. select a track with one.",
                        preset.device_kind
                    )
                } else {
                    format!(
                        "no {} device on this track. select a track that has one.",
                        preset.device_kind
                    )
                };
            }
        }
    }

    fn insert_rack_from_library(
        &mut self, preset: &daw_core::DevicePreset, id: String, path: Option<PathBuf>,
    ) -> Result<(), String> {
        preset.validate()?;
        let payload = preset.rack.as_ref().ok_or("the preset needs a rack")?;
        if self.recorder.is_some() || self.midi_take.is_some() {
            return Err("finish the take before inserting a rack".into());
        }
        let track_id = self.selected_track.filter(|_| !self.master_selected())
            .ok_or("select a track for the rack preset")?;
        let track = self.project.tracks.iter().find(|track| track.id == track_id)
            .ok_or("the selected track is unavailable")?;
        if !track_accepts_rack_preset(track, payload) {
            return Err("the rack preset needs a compatible track and devices without sidechains".into());
        }
        let mut missing = None;
        let mut banks = std::collections::BTreeSet::new();
        payload.visit_native_instruments(&mut |device| {
            if device.native_device().is_none() {
                if self.soundfonts.contains_key(&device.bank) {
                    return;
                }
                if self.soundfont_path(&device.bank).is_some_and(|path| path.is_file()) {
                    banks.insert(device.bank.clone());
                } else {
                    missing.get_or_insert_with(|| format!("rack preset needs the SoundFont bank {}", device.bank));
                }
            } else if device.bank == daw_core::MULTISAMPLER_BANK
                && device.multisampler.as_ref().and_then(|state| state.sfz.as_ref())
                    .and_then(sfz_location).is_none_or(|(path, _)| !path.is_file())
            {
                missing.get_or_insert_with(|| format!("rack preset needs the MULTI-SAMPLER instrument file for {}", device.preset));
            }
        });
        payload.visit_plugins(&mut |insert, _instrument| {
            if !insert.enabled || missing.is_some() {
                return;
            }
            if !insert.bundle.exists()
                || !matches!(plugin_format(&insert.bundle), Some("CLAP" | "VST3" | "LV2"))
            {
                missing = Some(format!("rack preset needs the plug-in {}", insert.bundle.display()));
            } else if let Some(reason) = self.plugin_manager.blocked_reason(&insert.bundle) {
                missing = Some(format!("rack preset plug-in {} is unavailable ({reason})", insert.bundle.display()));
            }
        });
        if let Some(error) = missing {
            return Err(error);
        }
        let uid = self.project.insert_rack_preset(track_id, payload)?;
        for bank in banks {
            self.ensure_soundfont_loaded(&bank);
        }
        self.presets.current.insert(PresetTarget::Rack { track: track_id, uid }.key(), CurrentPreset {
            name: preset.name.clone(), id, path,
        });
        self.dirty = true;
        self.fx_rebuild_pending = true;
        self.detail = Detail::Channel;
        self.status = format!("preset: {}", preset.name);
        Ok(())
    }

    fn find_preset_target(
        &self,
        track_id: u64,
        preset: &daw_core::DevicePreset,
    ) -> Option<PresetTarget> {
        let track = self.project.tracks.iter().find(|track| track.id == track_id)?;
        if let Some(slug) = preset.device_kind.strip_prefix("native_effect/") {
            let kind = daw_core::effect_kind_from_slug(slug)?;
            return track
                .effects
                .iter()
                .find(|effect| effect.kind == kind)
                .map(|effect| PresetTarget::Effect {
                    track: track_id,
                    uid: effect.uid,
                });
        }
        if let Some(slug) = preset.device_kind.strip_prefix("midi_effect/") {
            let kind = daw_core::midi_kind_from_slug(slug)?;
            return track
                .midi_effects
                .iter()
                .find(|effect| effect.kind == kind)
                .map(|effect| PresetTarget::Midi {
                    track: track_id,
                    uid: effect.uid,
                });
        }
        if let Some(bank) = preset.device_kind.strip_prefix("native_instrument/") {
            let instrument = track.instrument.as_ref()?;
            return (instrument.bank == bank).then_some(PresetTarget::Instrument { track: track_id });
        }
        if preset.device_kind.starts_with("plugin/") {
            return track
                .live_inserts
                .iter()
                .position(|insert| daw_core::plugin_device_kind(insert) == preset.device_kind)
                .map(|index| PresetTarget::Plugin {
                    track: track_id,
                    index,
                });
        }
        None
    }

    /// Presets section of the Library: favourites first, then factory
    /// effects by device, then user presets.
    fn presets_browser(&mut self, ui: &mut egui::Ui, query: &str) {
        self.ensure_presets_loaded();
        let query = query.to_lowercase();
        let mut chosen: Option<(daw_core::DevicePreset, String, Option<PathBuf>)> = None;
        let favourite_ids = self.presets.favourites.ids.clone();
        let mut favourite_rows: Vec<(daw_core::DevicePreset, String, Option<PathBuf>)> = Vec::new();
        let effect_kinds = [
            daw_core::BuiltinEffectKind::Eq3,
            daw_core::BuiltinEffectKind::Eq8,
            daw_core::BuiltinEffectKind::Compressor,
            daw_core::BuiltinEffectKind::VocalReverb,
            daw_core::BuiltinEffectKind::GuitarReverb,
            daw_core::BuiltinEffectKind::Delay,
            daw_core::BuiltinEffectKind::Filter,
            daw_core::BuiltinEffectKind::Saturator,
            daw_core::BuiltinEffectKind::Limiter,
            daw_core::BuiltinEffectKind::Bitcrusher,
            daw_core::BuiltinEffectKind::Chorus,
            daw_core::BuiltinEffectKind::Flanger,
            daw_core::BuiltinEffectKind::Phaser,
            daw_core::BuiltinEffectKind::AutoPan,
        ];
        eg_group_row(
            ui,
            "favourites",
            Some(favourite_ids.len()),
        );
        if favourite_ids.is_empty() {
            ui.label(
                egui::RichText::new("star a preset on a device card to keep it here.")
                    .size(10.5)
                    .color(STUDIO_DIM),
            );
        }
        for kind in effect_kinds {
            let device_kind = daw_core::effect_device_kind(kind);
            for factory in daw_core::factory_effect_presets(kind) {
                let id = daw_core::factory_preset_id(&device_kind, factory.name);
                if favourite_ids.contains(&id)
                    && self.library_text_matches(&id, factory.name, &query)
                {
                    favourite_rows.push((
                        daw_core::factory_effect_preset(kind, factory),
                        id,
                        None,
                    ));
                }
            }
        }
        for stored in &self.presets.user {
            let Some(store) = &self.presets.store else { break };
            let id = store.id_for(&stored.path);
            if favourite_ids.contains(&id)
                && self.library_text_matches(&id, &stored.preset.name, &query)
            {
                favourite_rows.push((
                    stored.preset.clone(),
                    id,
                    Some(stored.path.clone()),
                ));
            }
        }
        for native in daw_engine::NativeKind::ALL {
            let device_kind = format!("native_instrument/{}", native.bank());
            for preset in native.presets() {
                let id = daw_core::factory_preset_id(&device_kind, preset.name);
                if favourite_ids.contains(&id)
                    && self.library_text_matches(&id, preset.name, &query)
                {
                    let instrument = daw_core::BuiltinInstrument::native(
                        native.bank(),
                        preset.name,
                        preset.values.to_vec(),
                    );
                    favourite_rows.push((
                        daw_core::instrument_preset(&instrument, preset.name),
                        id,
                        None,
                    ));
                }
            }
        }
        let mut mark: Option<MarkAction> = None;
        favourite_rows.retain(|(_, id, _)| self.library_shows_colour(id));
        for (preset, id, path) in favourite_rows {
            let row = eg_list_row(
                ui,
                EgGlyph::Circle,
                &format!("★ {}", preset.name),
                &preset.device_kind,
                false,
                true,
            );
            paint_row_marks(ui, &row, &self.library.marks, &id);
            row.context_menu(|ui| { eg_menu_body(ui); mark_menu(ui, &self.library.marks, &id, false, &mut mark); });
            if row.clicked() {
                chosen = Some((preset, id, path));
            }
        }
        ui.add_space(8.0);
        // ★ already lists every favourite preset above.
        if self.library.filter.favourites {
            if let Some((preset, id, path)) = chosen {
                self.apply_preset_from_library(&preset, id, path);
            }
            if let Some(action) = mark {
                self.apply_mark(action);
            }
            return;
        }

        eg_group_row(ui, "factory effect presets", Some(daw_core::factory_effect_preset_count()));
        for kind in effect_kinds {
            let device_kind = daw_core::effect_device_kind(kind);
            let presets: Vec<_> = daw_core::factory_effect_presets(kind)
                .iter()
                .filter(|factory| {
                    let id = daw_core::factory_preset_id(&device_kind, factory.name);
                    self.library_shows_colour(&id)
                        && self.library_text_matches(&id, &format!("{} {}", factory.name, kind.label()), &query)
                })
                .collect();
            if presets.is_empty() {
                continue;
            }
            egui::CollapsingHeader::new(
                egui::RichText::new(format!("{} · {} presets", kind.label(), presets.len()))
                    .font(eg_mono(10.0))
                    .color(EG_ASH),
            )
            .id_salt(("library_presets", device_kind.as_str()))
            .show(ui, |ui| {
                for factory in presets {
                    let preset = daw_core::factory_effect_preset(kind, factory);
                    let id = daw_core::factory_preset_id(&device_kind, factory.name);
                    let star = if favourite_ids.contains(&id) { "★ " } else { "" };
                    let row = eg_list_row(
                        ui,
                        EgGlyph::Circle,
                        &format!("{star}{}", factory.name),
                        "FACTORY",
                        false,
                        true,
                    );
                    paint_row_marks(ui, &row, &self.library.marks, &id);
                    row.context_menu(|ui| { eg_menu_body(ui); mark_menu(ui, &self.library.marks, &id, false, &mut mark); });
                    if row.clicked() {
                        chosen = Some((preset, id, None));
                    }
                }
            });
        }
        ui.add_space(8.0);

        eg_group_row(ui, "user presets", Some(self.presets.user.len()));
        let store = self.presets.store.clone();
        for stored in &self.presets.user {
            let id = store.as_ref().map(|store| store.id_for(&stored.path));
            let text = format!("{} {}", stored.preset.name, stored.preset.device_kind);
            if id.as_ref().is_some_and(|id| !self.library_shows_colour(id))
                || !self.library_text_matches(id.as_deref().unwrap_or_default(), &text, &query)
            {
                continue;
            }
            let star = if id.as_ref().is_some_and(|id| favourite_ids.contains(id)) {
                "★ "
            } else {
                ""
            };
            let tag = stored
                .preset
                .device_kind
                .split_once('/')
                .map(|(family, rest)| {
                    let family = family.replace("native_", "").replace('_', " ");
                    format!("{} {rest}", family.to_uppercase())
                })
                .unwrap_or_else(|| "USER".into());
            let row = eg_list_row(
                ui,
                EgGlyph::Stack,
                &format!("{star}{}", stored.preset.name),
                &tag,
                false,
                true,
            )
            .on_hover_text(format!(
                "{}\n{}\nclick to load it on the selected track.",
                stored.preset.device_kind,
                stored.path.display()
            ));
            if let Some(id) = &id {
                paint_row_marks(ui, &row, &self.library.marks, id);
                row.context_menu(|ui| { eg_menu_body(ui); mark_menu(ui, &self.library.marks, id, false, &mut mark); });
            }
            if row.clicked() {
                chosen = Some((
                    stored.preset.clone(),
                    id.unwrap_or_else(|| {
                        daw_core::factory_preset_id(
                            &stored.preset.device_kind,
                            &stored.preset.name,
                        )
                    }),
                    Some(stored.path.clone()),
                ));
            }
        }
        if self.presets.user.is_empty() {
            ui.label(
                egui::RichText::new("no user presets yet. use save as on a device card.")
                    .size(10.5)
                    .color(STUDIO_DIM),
            );
        }
        if !self.presets.errors.is_empty() {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(format!(
                    "{} preset file(s) could not be read; they were skipped.",
                    self.presets.errors.len()
                ))
                .size(10.0)
                .color(EG_EMBER_HI),
            )
            .on_hover_text(self.presets.errors.join("\n"));
        }
        if let Some(action) = mark {
            self.apply_mark(action);
        }
        if let Some((preset, id, path)) = chosen {
            self.apply_preset_from_library(&preset, id, path);
        }
    }
}

#[cfg(test)]
mod preset_ui_tests {
    use super::*;

    fn studio_with_effect(kind: daw_core::BuiltinEffectKind) -> (Studio, u64, u64) {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        let mut track = Track::new(1, "Presets", TrackKind::Audio);
        let effect = BuiltinEffect::new(kind);
        let uid = effect.uid;
        track.effects.push(effect);
        studio.project.tracks.push(track);
        studio.selected_track = Some(1);
        studio.history = ProjectHistory::new(&studio.project);
        (studio, 1, uid)
    }

    fn effect_values(studio: &Studio, track: u64, uid: u64) -> [f32; daw_core::EFFECT_PARAM_COUNT] {
        studio
            .effect_chain(track)
            .and_then(|effects| effects.iter().find(|effect| effect.uid == uid))
            .map(BuiltinEffect::param_values)
            .unwrap()
    }

    #[test]
    fn ab_scan_switches_the_live_bank_without_rebuilding_and_undo_restores() {
        let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Eq3);
        let target = PresetTarget::Effect { track, uid };
        let _ = studio.compiled_graph().expect("graph compiles");
        let compiles = studio.graph_compiles;
        let a_values = { let mut values = effect_values(&studio, track, uid); values[0] = 6.0; values };
        let values = studio
            .effect_chain_mut(track)
            .unwrap()
            .iter_mut()
            .find(|effect| effect.uid == uid)
            .unwrap();
        for (index, value) in a_values.iter().enumerate() {
            values.set_param_value(index as u16, *value);
        }
        // Establish side A, then edit B and switch.
        studio.switch_ab(target, daw_core::AbSide::B);
        assert_eq!(studio.preset_ab_side(target), Some(daw_core::AbSide::B));
        let mut b_values = effect_values(&studio, track, uid);
        b_values[0] = -9.0;
        let values = studio
            .effect_chain_mut(track)
            .unwrap()
            .iter_mut()
            .find(|effect| effect.uid == uid)
            .unwrap();
        for (index, value) in b_values.iter().enumerate() {
            values.set_param_value(index as u16, *value);
        }
        // Undo must restore this exactly; start history at the B state.
        studio.history = ProjectHistory::new(&studio.project);
        studio.switch_ab(target, daw_core::AbSide::A);
        assert_eq!(effect_values(&studio, track, uid)[0], 6.0);
        assert_eq!(studio.graph_compiles, compiles, "A/B never recompiles");
        assert_eq!(
            studio
                .effect_params
                .get(&(track, uid))
                .map(|bank| bank.get(0)),
            Some(6.0),
            "the running DSP bank took the switch"
        );
        // Undo restores the previous project values.
        let selection = EditorSelection::default();
        studio.history.observe(&mut studio.project, selection.clone(), false);
        studio.history_step(false);
        assert_eq!(effect_values(&studio, track, uid)[0], -9.0);
        assert!(studio.presets.ab.is_empty(), "undo drops stale comparison slots");
    }

    #[test]
    fn undo_of_a_knob_only_ab_switch_takes_the_live_path() {
        let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Eq3);
        let target = PresetTarget::Effect { track, uid };
        studio.compiled_graph().expect("graph compiles");
        let set_first = |studio: &mut Studio, value: f32| {
            let effect = studio
                .effect_chain_mut(track)
                .unwrap()
                .iter_mut()
                .find(|effect| effect.uid == uid)
                .unwrap();
            effect.set_param_value(0, value);
        };
        set_first(&mut studio, 6.0);
        studio.switch_ab(target, daw_core::AbSide::B);
        set_first(&mut studio, -9.0);
        // Start history on side B, then switch back to A. The switch changes
        // knob values and the persisted active side, but no graph structure.
        studio.history = ProjectHistory::new(&studio.project);
        studio.switch_ab(target, daw_core::AbSide::A);
        assert_eq!(effect_values(&studio, track, uid)[0], 6.0);
        assert_eq!(studio.project.ab_side(track, uid), daw_core::AbSide::A);
        let before_switch = studio.project.clone();
        let selection = EditorSelection::default();
        studio.history.observe(&mut studio.project, selection, false);
        let compiles = studio.graph_compiles;
        studio.history_step(false);
        assert_eq!(effect_values(&studio, track, uid)[0], -9.0);
        assert_eq!(studio.project.ab_side(track, uid), daw_core::AbSide::B);
        assert_eq!(
            studio.graph_compiles, compiles,
            "undo of a knob-only A/B switch must not rebuild the graph"
        );
        assert!(
            studio.only_effect_params_differ(&before_switch),
            "A/B bookkeeping is not graph structure"
        );
        assert_eq!(
            studio
                .effect_params
                .get(&(track, uid))
                .map(|bank| bank.get(0)),
            Some(-9.0),
            "undo pushed the restored value to the live bank"
        );
    }

    #[test]
    fn ab_side_survives_a_project_reopen() {
        let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Delay);
        let target = PresetTarget::Effect { track, uid };
        studio.switch_ab(target, daw_core::AbSide::B);
        let bytes = daw_core::project_to_json(&studio.project, true).unwrap();
        let reopened = daw_core::load_project_bytes(&bytes).unwrap();
        assert_eq!(reopened.project.ab_side(track, uid), daw_core::AbSide::B);
        assert_eq!(reopened.file_version, daw_core::CURRENT_SCHEMA_VERSION);
    }

    #[test]
    fn midi_ab_switch_updates_the_project_without_a_graph_rebuild() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        let mut track = Track::new(2, "MIDI", TrackKind::Midi);
        let effect = MidiEffect::new(daw_core::MidiEffectKind::Pitch);
        let uid = effect.uid;
        track.midi_effects.push(effect);
        studio.project.tracks.push(track);
        studio.selected_track = Some(2);
        let target = PresetTarget::Midi { track: 2, uid };
        studio.switch_ab(target, daw_core::AbSide::B);
        let values = studio.project.tracks[0].midi_effects[0].param_values();
        studio.project.tracks[0].midi_effects[0].params[0] = 12.0;
        studio.switch_ab(target, daw_core::AbSide::A);
        assert_eq!(
            studio.project.tracks[0].midi_effects[0].param_values()[0],
            values[0]
        );
        assert!(!studio.fx_rebuild_pending, "MIDI A/B needs no rebuild");
    }

    #[test]
    fn an_unchanged_soundfont_ab_switch_does_not_force_a_rebuild() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        let mut track = Track::new(3, "Strings", TrackKind::Midi);
        track.instrument = Some(BuiltinInstrument::new("Orchestra.sf2", "Strings"));
        studio.project.tracks.push(track);
        studio.selected_track = Some(3);
        let target = PresetTarget::Instrument { track: 3 };
        studio.soundfont_rebuild_pending = false;
        studio.switch_ab(target, daw_core::AbSide::B);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert_eq!(studio.preset_ab_side(target), Some(daw_core::AbSide::B));
        assert!(
            !studio.soundfont_rebuild_pending,
            "an unchanged SoundFont payload must not force restart_for_edit"
        );
    }

    #[test]
    fn browsing_factory_presets_applies_them_without_a_rebuild() {
        let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Delay);
        let target = PresetTarget::Effect { track, uid };
        let _ = studio.compiled_graph().expect("graph compiles");
        let compiles = studio.graph_compiles;
        let before = effect_values(&studio, track, uid);
        studio.browse_preset(target, 1);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let after_first = effect_values(&studio, track, uid);
        assert_ne!(after_first, before);
        assert!(studio.presets.current.contains_key(&target.key()));
        assert_eq!(studio.graph_compiles, compiles, "preset load never recompiles");
        studio.browse_preset(target, -1);
        assert_ne!(effect_values(&studio, track, uid), after_first);
    }

    #[test]
    fn through_zero_flanger_preset_rebuilds_with_declared_latency() {
        let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Flanger);
        let target = PresetTarget::Effect { track, uid };
        let _ = studio.compiled_graph().expect("graph compiles");
        let reference = daw_engine::beat_effects::flanger_reference_frames(48_000) as u64;
        let factory = |name: &str| {
            let listed = daw_core::factory_effect_presets(daw_core::BuiltinEffectKind::Flanger)
                .iter()
                .find(|preset| preset.name == name)
                .expect("flanger factory preset");
            daw_core::factory_effect_preset(daw_core::BuiltinEffectKind::Flanger, listed)
        };
        // Ordinary flanger presets stay on the live path.
        studio
            .apply_device_preset(target, &factory("Jet"))
            .expect("Jet preset applies");
        assert!(!studio.fx_rebuild_pending, "Jet only changes live knobs");
        // Through-zero changes the reported latency, so it must rebuild.
        studio
            .apply_device_preset(target, &factory("Through Zero"))
            .expect("Through Zero preset applies");
        let effect = studio
            .effect_chain(track)
            .unwrap()
            .iter()
            .find(|effect| effect.uid == uid)
            .unwrap();
        assert!(effect.beat.flanger.through_zero);
        assert!(studio.fx_rebuild_pending, "Through Zero preset changes graph latency");
        assert_eq!(
            studio.compiled_graph_with_live(true).unwrap().node_output_latency(MASTER_ID),
            Some(reference),
        );
        // Leaving through-zero must rebuild back to zero latency too.
        studio.fx_rebuild_pending = false;
        studio
            .apply_device_preset(target, &factory("Jet"))
            .expect("Jet preset applies again");
        assert!(studio.fx_rebuild_pending, "leaving through-zero changes graph latency");
        assert_eq!(
            studio.compiled_graph_with_live(true).unwrap().node_output_latency(MASTER_ID),
            Some(0),
        );
    }

    #[test]
    fn through_zero_ab_switch_rebuilds_reported_latency() {
        let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Flanger);
        let target = PresetTarget::Effect { track, uid };
        let _ = studio.compiled_graph().expect("graph compiles");
        let reference = daw_engine::beat_effects::flanger_reference_frames(48_000) as u64;
        studio.switch_ab(target, daw_core::AbSide::B);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        studio.effect_chain_mut(track).unwrap()[0].beat.flanger.through_zero = true;
        studio.switch_ab(target, daw_core::AbSide::A);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(
            !studio.effect_chain(track).unwrap()[0].beat.flanger.through_zero
        );
        assert!(studio.fx_rebuild_pending, "returning to A clears through-zero");
        assert_eq!(
            studio.compiled_graph_with_live(true).unwrap().node_output_latency(MASTER_ID),
            Some(0),
        );
        studio.fx_rebuild_pending = false;
        studio.switch_ab(target, daw_core::AbSide::B);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        assert!(studio.effect_chain(track).unwrap()[0].beat.flanger.through_zero);
        assert!(studio.fx_rebuild_pending, "returning to B restores through-zero");
        assert_eq!(
            studio.compiled_graph_with_live(true).unwrap().node_output_latency(MASTER_ID),
            Some(reference),
        );
    }

    #[test]
    fn a_wrong_family_preset_cannot_be_applied_to_a_card() {
        let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Eq3);
        let target = PresetTarget::Effect { track, uid };
        let before = effect_values(&studio, track, uid);
        let midi = daw_core::midi_effect_preset(&MidiEffect::new(daw_core::MidiEffectKind::Arp), "Arp");
        let error = studio.apply_device_preset(target, &midi).unwrap_err();
        assert!(error.contains("not for a native effect"), "{error}");
        assert_eq!(effect_values(&studio, track, uid), before);
    }

    #[test]
    fn preset_save_dialog_draws_without_editing_the_project() {
        let ctx = eg_test_context();
        let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Chorus);
        let before = studio.project.clone();
        studio.presets.dialog = Some(PresetSaveDialog {
            target: PresetTarget::Effect { track, uid },
            name: "Dialog Chorus".into(),
        });
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            studio.draw_preset_save_dialog(ctx);
        });
        assert!(!output.shapes.is_empty());
        assert_eq!(studio.project, before);
        assert!(studio.presets.dialog.is_some());
    }

    #[test]
    fn broken_preset_files_are_skipped_without_hiding_good_ones() {
        let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Eq8);
        let root = std::env::temp_dir().join(format!(
            "rusty-preset-broken-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let store = daw_core::PresetStore::new(root.clone());
        let good = daw_core::effect_preset(
            &BuiltinEffect::new(daw_core::BuiltinEffectKind::Eq8),
            "Good Curve",
        );
        store.save(&good).unwrap();
        let broken = root.join("native_effect/eq8/Broken.rustypreset");
        fs::create_dir_all(broken.parent().unwrap()).unwrap();
        fs::write(&broken, b"{not a preset").unwrap();
        studio.presets.loaded = true;
        studio.presets.store = Some(store);
        studio.refresh_presets();
        assert_eq!(studio.presets.user.len(), 1);
        assert_eq!(studio.presets.errors.len(), 1);
        let (_, choices) = studio
            .preset_choices(PresetTarget::Effect { track, uid })
            .unwrap();
        assert!(choices.iter().any(|choice| choice.preset.name == "Good Curve"));
        assert!(!choices.iter().any(|choice| choice.preset.name == "Broken"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn saving_and_browsing_presets_uses_the_user_folder() {
        let (mut studio, track, uid) = studio_with_effect(daw_core::BuiltinEffectKind::Filter);
        let root = std::env::temp_dir().join(format!(
            "rusty-preset-ui-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        studio.presets.loaded = true;
        studio.presets.store = Some(daw_core::PresetStore::new(root.clone()));
        studio.refresh_presets();
        let target = PresetTarget::Effect { track, uid };
        studio.save_preset_as(target, "Wobble User");
        assert!(studio.error.is_none(), "{:?}", studio.error);
        studio.refresh_presets();
        assert_eq!(studio.presets.user.len(), 1);
        studio.ensure_preset_choices("native_effect/filter");
        let choices = studio
            .presets
            .choices
            .get("native_effect/filter")
            .unwrap();
        assert!(choices.iter().any(|choice| choice.preset.name == "Wobble User"));
        assert!(choices.len() > daw_core::factory_effect_presets(daw_core::BuiltinEffectKind::Filter).len());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rack_preset_saves_from_channel_and_recalls_mappings_with_new_ids() {
        use daw_core::device_rack::{MacroMapping, RackChain};

        let root = std::env::temp_dir().join(format!("rusty-rack-preset-ui-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = daw_core::PresetStore::new(root.clone());
        let mut source = Studio::with_sample_rate(48_000);
        source.project = Project::new("Source rack", Tempo::default());
        let mut track = Track::new(1, "Source", TrackKind::Audio);
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::Utility);
        effect.uid = 7;
        let mut chain = RackChain::new(3);
        chain.devices.push(RackDevice::Builtin(Box::new(effect)));
        let mut rack = DeviceRack {
            uid: 2,
            kind: RackKind::Audio,
            selector: 0,
            chains: vec![chain, RackChain::new(4)],
            macros: Default::default(),
        };
        let param = daw_core::EffectParam::UtilityGain as u16;
        rack.macros[0].value = 0.6;
        rack.macros[0].mappings.push(MacroMapping {
            target: MacroTarget::Native { uid: 7, param }, min: 0.8, max: 0.2,
        });
        track.racks.push(rack);
        track.device_chain = Some(daw_core::TrackDeviceChain {
            effects: vec![TrackEffectRef::Rack(2)], ..Default::default()
        });
        source.project.tracks.push(track);
        source.presets.store = Some(store.clone());
        let target = PresetTarget::Rack { track: 1, uid: 2 };
        source.save_preset_dialog(target);
        assert_eq!(source.presets.dialog.as_ref().unwrap().target, target);
        source.save_preset_as(target, "Parallel utility");
        assert!(source.error.is_none(), "{:?}", source.error);
        let [saved] = source.presets.user.as_slice() else { panic!("one saved preset") };

        let mut destination = Studio::with_sample_rate(48_000);
        destination.project = Project::new("Destination rack", Tempo::default());
        destination.project.tracks.push(Track::new(10, "Destination", TrackKind::Audio));
        destination.selected_track = Some(10);
        for _ in 0..2 {
            destination.apply_preset_from_library(&saved.preset, store.id_for(&saved.path), Some(saved.path.clone()));
            assert!(destination.error.is_none(), "{:?}", destination.error);
        }
        let [first, second] = destination.project.tracks[0].racks.as_slice() else { panic!("two inserted racks") };
        assert_ne!(first.uid, 2);
        assert_ne!(first.uid, second.uid);
        for rack in [first, second] {
            let RackDevice::Builtin(child) = &rack.chains[0].devices[0] else { panic!("utility in recalled rack") };
            assert_ne!(child.uid, 7);
            assert_eq!(rack.macros[0].value, 0.6);
            assert_eq!(rack.macros[0].mappings[0], MacroMapping {
                target: MacroTarget::Native { uid: child.uid, param }, min: 0.8, max: 0.2,
            });
        }
        assert!(destination.fx_rebuild_pending);
        assert!(destination.compiled_graph_with_live(false).is_ok());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rack_preset_with_unavailable_instrument_files_does_not_change_the_project() {
        use daw_core::device_rack::RackChain;

        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Missing rack media", Tempo::default());
        studio.project.tracks.push(Track::new(1, "Keys", TrackKind::Midi));
        studio.selected_track = Some(1);
        let original = studio.project.clone();
        let pending = studio.fx_rebuild_pending;
        let compiles = studio.graph_compiles;
        let soundfont = BuiltinInstrument::new("rusty-unavailable-rack-test.sf2", "Strings");
        let multisampler = BuiltinInstrument::multisampler(MultiSamplerState {
            sfz: Some(SampleRef::File { path: PathBuf::from("/nonexistent/rusty-rack-preset-test.sfz") }),
            ..Default::default()
        });
        for (device, expected) in [(soundfont, "SoundFont bank"), (multisampler, "MULTI-SAMPLER instrument file")] {
            let mut chain = RackChain::new(3);
            chain.instrument = Some(RackInstrument::Native(Box::new(device)));
            let rack = DeviceRack {
                uid: 2, kind: RackKind::Instrument, selector: 0,
                chains: vec![chain], macros: Default::default(),
            };
            let preset = daw_core::preset::rack_preset(&rack, "Missing instrument");
            studio.apply_preset_from_library(&preset, "missing-preset".into(), None);
            assert!(studio.error.as_deref().is_some_and(|error| error.contains(expected)), "{:?}", studio.error);
            assert_eq!(studio.project, original);
            assert!(studio.presets.current.is_empty());
            assert_eq!(studio.fx_rebuild_pending, pending);
            assert_eq!(studio.graph_compiles, compiles);
            assert!(studio.soundfont_loads.is_empty());
            assert!(studio.multi_samples.slots.is_empty());
        }
    }

    #[test]
    fn library_presets_section_lists_factory_and_user_presets() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.browser_ready = true;
        let root = std::env::temp_dir().join(format!(
            "rusty-preset-library-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let store = daw_core::PresetStore::new(root.clone());
        let preset = daw_core::effect_preset(
            &BuiltinEffect::new(daw_core::BuiltinEffectKind::Delay),
            "Library Echo",
        );
        store.save(&preset).unwrap();
        studio.presets.loaded = true;
        studio.presets.store = Some(store);
        studio.refresh_presets();
        studio.browser_section = BrowserSection::Presets;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                ..Default::default()
            },
            |ctx| studio.studio_browser(ctx),
        );
        let labels: Vec<String> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => {
                    Some(text.galley.text().replace('\u{2009}', ""))
                }
                _ => None,
            })
            .collect();
        assert!(
            labels.iter().any(|text| text.to_lowercase().contains("factory effect presets")),
            "{labels:?}"
        );
        assert!(
            labels.iter().any(|text| text.contains("Library Echo")),
            "{labels:?}"
        );
        let _ = fs::remove_dir_all(root);
    }
}
