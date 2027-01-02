// SPDX-License-Identifier: GPL-3.0-or-later
// Mastering and bus chains: discovery, one-action insertion preview,
// editable intent controls, master-chain variations in the existing preset
// format, and the master readout row. All state here is session-local; the
// inserted devices carry their own source labels in the project.

use super::*;

#[derive(Clone, Debug)]
pub(super) struct ActiveMasteringRecipe {
    pub(super) recipe: MasteringRecipe,
    pub(super) target: RecipeTarget,
    module_ids: Vec<u64>,
}

#[derive(Clone)]
pub(super) enum PendingMasteringApply {
    Recipe {
        recipe: MasteringRecipe,
        target: RecipeTarget,
    },
    Variation {
        preset: Box<DevicePreset>,
        name: String,
    },
}

pub(super) const MASTER_TOOLS: [BuiltinEffectKind; 8] = [
    BuiltinEffectKind::Eq3,
    BuiltinEffectKind::Eq8,
    BuiltinEffectKind::Compressor,
    BuiltinEffectKind::Saturator,
    BuiltinEffectKind::Limiter,
    BuiltinEffectKind::Utility,
    BuiltinEffectKind::Spectrum,
    BuiltinEffectKind::Tuner,
];

#[derive(Default)]
pub(super) struct MasteringUi {
    pub(super) tools_tab: bool,
    /// One-shot navigation in the dock, independent of the saved project.
    pub(super) jump_to_devices: Option<bool>,
    pub(super) active: Option<ActiveMasteringRecipe>,
    pub(super) pending: Option<PendingMasteringApply>,
    pub(super) variation_name: Option<String>,
    /// Session-only monitoring comparison; never saved in the project.
    pub(super) before: bool,
    match_level: bool,
    pub(super) mono: bool,
    pub(super) sent_monitor: Option<(bool, u32, bool)>,
    /// Guided pass state; session-only, never saved.
    pub(super) assist: AssistState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MasteringPanelAction {
    Undo,
    OpenDevices,
}

pub(super) enum RowTrigger {
    Select(String),
    ApplyRecipe(MasteringRecipe),
    ApplyEffect(BuiltinEffectKind),
}

fn recipe_value_text(unit: &str, value: f32) -> String {
    match unit {
        "%" => format!("{value:.0}%"),
        "Hz" => format!("{value:.0} Hz"),
        "ms" => format!("{value:.0} ms"),
        _ => format!("{value:.1} {unit}"),
    }
}

fn module_list(kinds: &[BuiltinEffectKind]) -> String {
    kinds
        .iter()
        .map(|kind| kind.label().to_uppercase())
        .collect::<Vec<_>>()
        .join(" → ")
}

/// Show the same resolved track order that insertion preserves.
fn recipe_preview_order(project: &Project, plan: &daw_core::mastering::RecipePlan) -> String {
    let RecipeTarget::Track(id) = plan.target else {
        return module_list(&plan.final_order);
    };
    let Some(track) = project.tracks.iter().find(|track| track.id == id) else {
        return module_list(&plan.final_order);
    };
    let mut names = Vec::new();
    for slot in track.effect_slots() {
        match slot {
            daw_core::model::TrackEffectSlot::Builtin(index) => {
                let effect = &track.effects[index];
                if !(plan.replace_limiters
                    && plan.duplicate_limiter
                    && effect.kind == BuiltinEffectKind::Limiter)
                {
                    names.push(effect.kind.label().to_uppercase());
                }
            }
            daw_core::model::TrackEffectSlot::Plugin(index) => {
                let plugin = &track.live_inserts[index];
                let name = plugin
                    .bundle
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .unwrap_or("plug-in");
                names.push(name.to_owned());
            }
            daw_core::model::TrackEffectSlot::Rack(_) => names.push("RACK".to_owned()),
        }
    }
    names.extend(plan.added.iter().map(|kind| kind.label().to_uppercase()));
    names.join(" → ")
}

fn recipe_target_has_existing_effects(project: &Project, target: RecipeTarget) -> bool {
    match target {
        RecipeTarget::Master => !project.master.effects.is_empty(),
        RecipeTarget::Track(id) => project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .is_some_and(|track| !track.effect_slots().is_empty()),
    }
}

fn recipe_effects_label(recipe: MasteringRecipe) -> String {
    let kinds: Vec<_> = recipe
        .def()
        .modules
        .iter()
        .map(|module| module.kind)
        .collect();
    module_list(&kinds)
}

/// Master-chain latency in frames for the LIMITER, SATURATOR and GATE units.
/// The same intrinsic delays the graph's PDC reports, without preparing DSP.
fn chain_latency_frames(effects: &[BuiltinEffect], sample_rate: u32) -> usize {
    effects
        .iter()
        .filter(|effect| effect.enabled)
        .take(daw_core::MAX_SERIAL_EFFECTS)
        .map(|effect| match effect.kind {
            BuiltinEffectKind::Limiter => daw_engine::beat_effects::limiter_lookahead(sample_rate),
            BuiltinEffectKind::Saturator => daw_engine::beat_effects::SATURATOR_LATENCY,
            BuiltinEffectKind::Gate => daw_engine::effects::dynamics370::gate::lookahead_frames(
                effect.dynamics.gate_lookahead,
                sample_rate,
            ),
            _ => 0,
        })
        .sum()
}

impl Studio {
    /// What can go on the selected Library target without dropping.
    fn mastering_target_label(&self) -> String {
        if self.master_selected() {
            "master inserts".into()
        } else if let Some(id) = self.selected_track
            && let Some(track) = self.project.tracks.iter().find(|track| track.id == id)
        {
            match track.kind {
                TrackKind::Group => format!("bus '{}'", track.name),
                TrackKind::Audio => format!("audio track '{}'", track.name),
                TrackKind::Midi => format!("midi track '{}'", track.name),
                TrackKind::Return => "return track (bus chains need audio, midi or group)".into(),
                TrackKind::Master => "master inserts".into(),
            }
        } else {
            "no track selected".into()
        }
    }

    pub(super) fn mastering_capture_active(&self) -> bool {
        self.audio_take_present()
            || self.midi_take_present()
            || self.session_performance.is_some()
            || self.session_record_target.is_some()
            || self.waiting_for_record_start()
    }

    pub(super) fn insert_lock_reason(&self) -> Option<&'static str> {
        if self.read_only.is_some() {
            Some("read-only project. save an editable copy to add devices.")
        } else if self.mastering_capture_active() {
            Some("recording locks inserts. stop recording to drag or add devices.")
        } else {
            None
        }
    }

    fn mastering_section_visible(&self, tools: bool) -> bool {
        self.mastering.tools_tab == tools
            || !self.search.trim().is_empty()
            || self.library.filter.marks_only()
    }

    // Outside the scroll area so both the destination and the reason for
    // a locked row remain visible even at the bottom of a small window.
    pub(super) fn mastering_library_header(&mut self, ui: &mut egui::Ui) {
        let mastering = self.browser_section == BrowserSection::Mastering;
        let filtered = !self.search.trim().is_empty() || self.library.filter.marks_only();
        if mastering && !filtered {
            ui.horizontal(|ui| {
                let key = Vec2::new((ui.available_width() - ui.spacing().item_spacing.x) * 0.5, 26.0);
                for (tools, title, count, help) in [
                    (false, "chains", MasteringRecipe::MASTER.len(), "insert a chain on master before the fader. open the master channel to compare before and after."),
                    (true, "tools", MASTER_TOOLS.len(), "insert a single device on the selected channel or drag it to a destination."),
                ] {
                    let label = format!("{title}  {count}");
                    let selected = self.mastering.tools_tab == tools;
                    let response = eg_key(ui, ("mastering-tab", tools), key, &label, selected, EgKeyStyle::Toggle)
                        .help(title, help);
                    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, &label));
                    if response.clicked() {
                        self.mastering.tools_tab = tools;
                    }
                }
            });
        }
        if let Some(reason) = self.insert_lock_reason() {
            ui.label(
                egui::RichText::new(reason)
                    .font(eg_ui(12.0))
                    .color(EG_AMBER),
            )
            .help("INSERTS LOCKED", reason);
        } else {
            let target = if mastering && !filtered && !self.mastering.tools_tab {
                "drag to Master, double-click or use add".to_owned()
            } else if mastering {
                format!("tools → {}", self.mastering_target_label())
            } else {
                format!("insert target → {}", self.mastering_target_label())
            };
            ui.label(egui::RichText::new(target).font(eg_ui(12.0)).color(EG_EMBER))
                .help("INSERT TARGET", "master chains always go before the master fader. tools use the selected channel. drag onto a different destination, double-click or press Enter over the library.");
        }
        ui.add_space(4.0);
    }

    /// Live attenuated monitoring gain for the current audition when Match
    /// level is on. Uses integrated loudness when both paths have a reading,
    /// else short-term; always attenuates the louder of Before (dry) and
    /// After (wet), never boosts and never changes the project.
    fn master_audition_match_db(&self) -> (f32, Option<f32>) {
        let Some(driver) = self.driver.as_ref() else {
            return (0.0, None);
        };
        let telemetry = driver.telemetry();
        let dry = telemetry.master_dry_loudness();
        let wet = telemetry.master_loudness();
        let delta = dry
            .integrated
            .zip(wet.integrated)
            .or_else(|| dry.short_term.zip(wet.short_term))
            .or_else(|| dry.momentary.zip(wet.momentary))
            .map(|(dry, wet)| wet - dry);
        let Some(delta) = delta else {
            return (0.0, None);
        };
        // Positive delta: wet is louder, so attenuate After. Negative delta:
        // dry is louder, so attenuate Before. The audition actually playing
        // gets the attenuation; the other path stays at 0 dB.
        let gain_db = if self.mastering.match_level {
            if self.mastering.before {
                delta.min(0.0)
            } else {
                (-delta).min(0.0)
            }
            .clamp(-24.0, 0.0)
        } else {
            0.0
        };
        (gain_db, Some(delta))
    }

    /// A newly acquired stopped driver must receive the current state before
    /// any Play or live Monitoring command can make it audible.
    pub(super) fn seed_master_monitor_for_driver(
        &mut self,
        driver: &mut AudioDriver,
    ) -> Result<(), String> {
        let (gain_db, _) = self.master_audition_match_db();
        let before = self.mastering.before;
        let mono = self.mastering.mono;
        driver
            .controller()
            .immediate(EngineCommand::SetMasterMonitor {
                before,
                gain_db,
                mono,
            })
            .map_err(|_| "cannot initialize the master audition state".to_owned())?;
        self.mastering.sent_monitor = Some((before, gain_db.to_bits(), mono));
        Ok(())
    }

    /// Send the monitoring-only comparison state when it changed. The engine
    /// glides every change and never uses it for exports or renders.
    pub(super) fn push_master_monitor(&mut self) {
        let (gain_db, _) = self.master_audition_match_db();
        let Some(driver) = self.driver.as_mut() else {
            self.mastering.sent_monitor = None;
            return;
        };
        let before = self.mastering.before;
        let mono = self.mastering.mono;
        let key = (before, gain_db.to_bits(), mono);
        if self.mastering.sent_monitor == Some(key) {
            return;
        }
        if driver
            .controller()
            .immediate(EngineCommand::SetMasterMonitor {
                before,
                gain_db,
                mono,
            })
            .is_ok()
        {
            self.mastering.sent_monitor = Some(key);
        }
    }

    fn mastering_audition_row(&mut self, ui: &mut egui::Ui) {
        let mut before = self.mastering.before;
        let mut mono = self.mastering.mono;
        let mut match_level = self.mastering.match_level;
        let (gain_db, delta) = self.master_audition_match_db();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("audition").font(eg_mono(8.5)).color(EG_ASH));
            if eg_key(ui, "master-audition-after", Vec2::new(48.0, 20.0), "AFTER",
                !before, EgKeyStyle::Toggle)
                .help("AFTER", "hear the master chain output: effects then the master fader. latency-aligned with before.")
                .clicked()
            {
                before = false;
            }
            if eg_key(ui, "master-audition-before", Vec2::new(52.0, 20.0), "BEFORE",
                before, EgKeyStyle::Toggle)
                .help("BEFORE", "hear the mix entering the master chain through the master fader, delayed by the chain's latency so it aligns with after. never changes the project or exports.")
                .clicked()
            {
                before = true;
            }
            if eg_key(ui, "master-audition-match", Vec2::new(58.0, 20.0), "MATCH",
                match_level, EgKeyStyle::Toggle)
                .help("MATCH LEVEL", "attenuate whichever audition is louder using live integrated loudness (or short-term when integrated is not ready). monitoring only; never exported.")
                .clicked()
            {
                match_level = !match_level;
            }
            if eg_key(ui, "master-audition-mono", Vec2::new(48.0, 20.0), "MONO",
                mono, EgKeyStyle::Toggle)
                .help("MONO", "fold the live monitor to mono for a compatibility check. monitoring only; the project and exports stay stereo.")
                .clicked()
            {
                mono = !mono;
            }
            let note = if match_level {
                match delta {
                    Some(delta) => format!("match {gain_db:+.1} dB (wet − dry {delta:+.1} LU)"),
                    None => "match: waiting for a loudness reading".into(),
                }
            } else {
                "monitor only · never in exports".into()
            };
            ui.label(egui::RichText::new(note).font(eg_mono(8.5)).color(EG_SMOKE))
                .help("MONITORING", "Before is the aligned pre-effects master signal through the master fader; After is the chain output. Match level only attenuates the louder path. Mono and compensation apply to the live output only.");
        });
        self.mastering.before = before;
        self.mastering.mono = mono;
        self.mastering.match_level = match_level;
    }

    fn recipe_target_effects(&self, target: RecipeTarget) -> Option<&Vec<BuiltinEffect>> {
        match target {
            RecipeTarget::Master => Some(&self.project.master.effects),
            RecipeTarget::Track(id) => self
                .project
                .tracks
                .iter()
                .find(|track| track.id == id)
                .map(|track| &track.effects),
        }
    }

    fn recipe_target_effects_mut(
        &mut self,
        target: RecipeTarget,
    ) -> Option<&mut Vec<BuiltinEffect>> {
        match target {
            RecipeTarget::Master => Some(&mut self.project.master.effects),
            RecipeTarget::Track(id) => self
                .project
                .tracks
                .iter_mut()
                .find(|track| track.id == id)
                .map(|track| &mut track.effects),
        }
    }

    /// The active recipe's modules in control mapping order, looked up by their stable
    /// module ids. Reordering or adding devices elsewhere in the chain cannot
    /// make a control write to the wrong effect.
    pub(super) fn active_recipe_effects(
        &self,
        active: &ActiveMasteringRecipe,
    ) -> Option<Vec<BuiltinEffect>> {
        let effects = self.recipe_target_effects(active.target)?;
        let modules = active.recipe.def().modules;
        if active.module_ids.len() != modules.len() {
            return None;
        }
        active
            .module_ids
            .iter()
            .zip(modules)
            .map(|(uid, module)| {
                effects
                    .iter()
                    .find(|effect| effect.uid == *uid && effect.kind == module.kind)
                    .cloned()
            })
            .collect()
    }

    pub(super) fn write_back_recipe_effects(
        &mut self,
        active: &ActiveMasteringRecipe,
        ordered: &[BuiltinEffect],
    ) {
        let Some(effects) = self.recipe_target_effects_mut(active.target) else {
            return;
        };
        for updated in ordered {
            if let Some(effect) = effects.iter_mut().find(|effect| effect.uid == updated.uid)
                && effect.kind == updated.kind
            {
                *effect = updated.clone();
            }
        }
    }

    fn recipe_control_owner(&self, target: RecipeTarget) -> Option<u64> {
        match target {
            RecipeTarget::Master => Some(MASTER_CHANNEL_KEY),
            RecipeTarget::Track(id) => Some(id),
        }
    }

    fn set_active_recipe_control(
        &mut self,
        active: &ActiveMasteringRecipe,
        control: usize,
        value: f32,
    ) {
        if self.mastering_capture_active() || self.read_only.is_some() {
            return;
        }
        let Some(mut ordered) = self.active_recipe_effects(active) else {
            return;
        };
        if !daw_core::apply_recipe_control(&mut ordered, active.recipe, control, value) {
            return;
        }
        let structure_before = self
            .recipe_target_effects(active.target)
            .map(|effects| {
                effects
                    .iter()
                    .map(BuiltinEffect::without_live_params)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        self.write_back_recipe_effects(active, &ordered);
        if let Some(owner) = self.recipe_control_owner(active.target) {
            self.effect_chain_edited(owner, &structure_before);
        }
        // Native lanes authored on the inserted modules follow the same
        // touch/record path as their device-card knobs.
        let control_def = active.recipe.def().controls[control];
        let mut lane_updates = Vec::new();
        for mapping in control_def.mappings {
            let Some(module) = active.recipe.def().modules.get(usize::from(mapping.module)) else {
                continue;
            };
            let Some(updated) = ordered.get(usize::from(mapping.module)) else {
                continue;
            };
            let Some(info) = daw_core::params::effect_param_info(module.kind, mapping.param) else {
                continue;
            };
            let value = updated.param_values()[usize::from(mapping.param)];
            let target = if active.target.is_master() {
                AutomationTarget::MasterDevice {
                    device_uid: updated.uid,
                    param: mapping.param,
                }
            } else {
                AutomationTarget::DeviceParam {
                    device_uid: updated.uid,
                    param: mapping.param,
                }
            };
            lane_updates.push((target, info.normalize(value)));
        }
        if let Some(owner) = self.recipe_control_owner(active.target) {
            for (target, value) in lane_updates {
                self.automation_knob_change(owner, target, value);
            }
        }
        self.dirty = true;
        self.status = format!(
            "{}: {} set. modules stay editable below.",
            active.recipe.def().name,
            control_def.label
        );
    }

    /// Apply a raw effect inserted from the Mixing/Mastering Library categories
    /// to the same destination a drag would use.
    pub(super) fn insert_effect_from_library_keyboard(&mut self, kind: BuiltinEffectKind) {
        if let Some(reason) = self.insert_lock_reason() {
            self.status = reason.into();
            return;
        }
        if self.master_selected() || self.selected_track.is_some() {
            self.add_builtin_effect(kind);
        } else {
            self.status = "select a track or MASTER first".into();
        }
    }

    /// Ask for a recipe on its valid destination, with a preview when the
    /// destination already has devices or a limiter conflict.
    pub(super) fn request_recipe(
        &mut self,
        recipe: MasteringRecipe,
        dropped: Option<RecipeTarget>,
    ) {
        if let Some(reason) = self.insert_lock_reason() {
            self.status = reason.into();
            return;
        }
        let target = match (recipe.destination(), dropped) {
            (RecipeDestination::Master, Some(RecipeTarget::Track(_))) => {
                self.status =
                    "master chains go on the master strip or its channel. select MASTER first."
                        .into();
                return;
            }
            (RecipeDestination::Master, _) => RecipeTarget::Master,
            (RecipeDestination::Bus, Some(RecipeTarget::Master)) => {
                self.status =
                    "bus chains go on an audio, midi or group track, not the master".into();
                return;
            }
            (RecipeDestination::Bus, Some(target @ RecipeTarget::Track(_))) => target,
            (RecipeDestination::Bus, None) => {
                match self.selected_track.filter(|_| !self.master_selected()) {
                    Some(id) => RecipeTarget::Track(id),
                    None => {
                        self.status =
                            "select an audio, midi or group track for this bus chain".into();
                        return;
                    }
                }
            }
        };
        let plan = match daw_core::plan_recipe(&self.project, target, recipe, false) {
            Ok(plan) => plan,
            Err(error) => match daw_core::plan_recipe(&self.project, target, recipe, true) {
                Ok(plan) if plan.duplicate_limiter && !plan.removed.is_empty() => plan,
                Err(replacement_error) => {
                    self.error = Some(replacement_error);
                    return;
                }
                _ => {
                    self.error = Some(error);
                    return;
                }
            },
        };
        if !recipe_target_has_existing_effects(&self.project, target) && !plan.duplicate_limiter {
            self.apply_recipe_now(recipe, target, false);
        } else {
            self.mastering.pending = Some(PendingMasteringApply::Recipe { recipe, target });
            self.status = format!(
                "review {} → {} before applying",
                recipe.def().name,
                destination_label(&self.project, target)
            );
        }
    }

    pub(super) fn apply_recipe_now(
        &mut self,
        recipe: MasteringRecipe,
        target: RecipeTarget,
        replace_limiters: bool,
    ) -> bool {
        if let Some(reason) = self.insert_lock_reason() {
            self.status = reason.into();
            return false;
        }
        let edit = daw_core::mix_plan::Edit::Recipe {
            target,
            recipe,
            replace_limiters,
        };
        match daw_core::mix_plan::apply(&mut self.project, edit) {
            Ok(daw_core::mix_plan::Outcome::Recipe(applied)) => {
                self.finish_applied_recipe(applied);
                true
            }
            Err(daw_core::mix_plan::Refusal::Planner(error)) => {
                self.error = Some(error);
                false
            }
            Err(_) => {
                self.error = Some("the recipe was refused, nothing changed".into());
                false
            }
        }
    }

    pub(super) fn finish_applied_recipe(&mut self, applied: AppliedRecipe) {
        let target = applied.plan.target;
        let recipe = applied.plan.recipe;
        self.mastering.pending = None;
        self.mastering.active = Some(ActiveMasteringRecipe {
            recipe,
            target,
            module_ids: applied.module_ids.clone(),
        });
        match target {
            RecipeTarget::Master => {
                self.select_master();
            }
            RecipeTarget::Track(id) => {
                self.arrange_drag.held_channel = None;
                self.selected_track = Some(id);
                self.selected_tracks = vec![id];
                self.master_focus = None;
                self.detail = Detail::Channel;
            }
        }
        self.dirty = true;
        self.fx_rebuild_pending = true;
        self.status = format!(
            "{}: added {} devices → {}. one undo restores the previous chain, automation and mappings.",
            recipe.def().name,
            applied.module_ids.len(),
            destination_label(&self.project, target)
        );
    }

    pub(super) fn request_master_variation(
        &mut self,
        preset: DevicePreset,
        _id: String,
        _path: Option<PathBuf>,
    ) {
        if self.mastering_capture_active() || self.read_only.is_some() {
            self.status = "finish the take before changing the master chain".into();
            return;
        }
        if let Err(error) = daw_core::master_variation_effects(&preset, &mut HashSet::new()) {
            self.error = Some(error);
            return;
        }
        let name = preset.name.clone();
        let has_limiter = preset
            .rack
            .as_ref()
            .and_then(|rack| rack.transparent_audio_chain())
            .is_some_and(|devices| {
                devices.iter().any(|device| match device {
                    daw_core::device_rack::RackDevice::Builtin(effect) => {
                        effect.kind == BuiltinEffectKind::Limiter
                    }
                    _ => false,
                })
            });
        let existing_limiter = self
            .project
            .master
            .effects
            .iter()
            .any(|effect| effect.kind == BuiltinEffectKind::Limiter);
        if self.project.master.effects.is_empty() && !(has_limiter && existing_limiter) {
            self.apply_variation_now(&preset, false);
        } else {
            self.mastering.pending = Some(PendingMasteringApply::Variation {
                preset: Box::new(preset),
                name,
            });
            self.status = "review master variation before applying".into();
        }
    }

    fn apply_variation_now(&mut self, preset: &DevicePreset, replace_limiters: bool) -> bool {
        if self.mastering_capture_active() || self.read_only.is_some() {
            self.status = if self.read_only.is_some() {
                "this project is open read-only; save a copy to edit its master chain".into()
            } else {
                "finish the take before changing the master chain".into()
            };
            return false;
        }
        match daw_core::apply_master_variation(&mut self.project, preset, replace_limiters) {
            Ok(module_ids) => {
                self.mastering.active = None;
                self.mastering.pending = None;
                self.select_master();
                self.dirty = true;
                self.fx_rebuild_pending = true;
                self.status = format!(
                    "master variation '{}': added {} devices. one undo restores the previous chain.",
                    preset.name,
                    module_ids.len()
                );
                true
            }
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }

    /// "master chain", or the first of "master chain 2", "3" and so on that no
    /// preset has.
    pub(super) fn suggested_chain_name(&mut self) -> String {
        const NAME: &str = "master chain";
        self.ensure_presets_loaded();
        let effects = &self.project.master.effects;
        let (Some(store), Ok(mut preset)) = (
            &self.presets.store,
            daw_core::master_chain_preset(effects, NAME),
        ) else {
            return NAME.into();
        };
        let mut number = 1;
        while store.path_for(&preset).exists() {
            number += 1;
            preset.name = format!("{NAME} {number}");
        }
        preset.name
    }

    /// False if nothing was saved, so that the window stays.
    fn save_master_variation(&mut self, name: &str) -> bool {
        self.ensure_presets_loaded();
        let Some(store) = self.presets.store.clone() else {
            self.error = Some("no user preset folder is available for master variations".into());
            return false;
        };
        let name = name.trim();
        let saved =
            daw_core::master_chain_preset(&self.project.master.effects, name).and_then(|preset| {
                if store.path_for(&preset).exists() {
                    return Err(format!(
                        "a preset named “{name}” already exists. choose another name."
                    ));
                }
                store.save(&preset)
            });
        match saved {
            Ok(path) => {
                self.refresh_presets();
                self.status = format!(
                    "master chain saved as a preset variation: {}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                );
                true
            }
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }

    pub(super) fn mastering_windows(&mut self, ctx: &egui::Context) {
        self.mastering_save_window(ctx);
        self.mastering_preview_window(ctx);
    }

    fn mastering_save_window(&mut self, ctx: &egui::Context) {
        let Some(mut name) = self.mastering.variation_name.take() else {
            return;
        };
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        eg_window("save master chain").open(&mut open).collapsible(false).show(ctx, |ui| {
            ui.label("save these master inserts as a reusable variation in the existing preset format.");
            let field = ui.scope(|ui| name_field(ui, "variation name", &mut name, "variation name", 240.0));
            save = field.inner;
            field.response.help("VARIATION NAME", "the preset appears under user presets as a rack/audio variation.");
            ui.horizontal(|ui| {
                save |= ui.add_enabled(!name.trim().is_empty(), egui::Button::new("save")).help(
                    "SAVE VARIATION",
                    "save the current master chain as a rack/audio preset in your user preset folder.",
                ).clicked();
                cancel = ui.button("cancel").clicked();
            });
        });
        cancel |= ctx.input(|input| input.key_pressed(egui::Key::Escape));
        if save {
            if !self.save_master_variation(&name) {
                self.mastering.variation_name = Some(name);
                ask_for_the_name_again(ctx, "variation name");
            }
        } else if open && !cancel {
            self.mastering.variation_name = Some(name);
        }
    }

    fn mastering_preview_window(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.mastering.pending.clone() else {
            return;
        };
        let mut open = true;
        let mut confirm: Option<bool> = None;
        let mut cancel = false;
        eg_window("apply master chain").open(&mut open).collapsible(false).show(ctx, |ui| {
            match &pending {
                PendingMasteringApply::Recipe { recipe, target } => {
                    let def = recipe.def();
                    ui.label(egui::RichText::new(format!("{} → {}", def.name, destination_label(&self.project, *target)))
                        .font(eg_mono(10.0)).color(EG_BONE))
                        .help("DESTINATION", "where the recipe's ordinary built-in effects will be inserted, in order.");
                    ui.label(egui::RichText::new(def.summary).color(EG_ASH).size(10.5));
                    ui.label(egui::RichText::new(format!("when: {}", def.when)).color(EG_ASH).size(10.0));
                    ui.label(egui::RichText::new(format!("listen: {}", def.listen)).color(EG_ASH).size(10.0));
                    ui.add_space(4.0);
                    let unmodified = daw_core::plan_recipe(&self.project, *target, *recipe, false);
                    let replacement = daw_core::plan_recipe(&self.project, *target, *recipe, true);
                    let display = match (&unmodified, &replacement) {
                        (Err(_), Ok(plan)) if plan.duplicate_limiter && !plan.removed.is_empty() => Ok(plan.clone()),
                        (Err(_), Err(error)) => Err(error.clone()),
                        _ => unmodified,
                    };
                    match display {
                        Err(error) => {
                            ui.label(egui::RichText::new(error).color(EG_EMBER_HI));
                        }
                        Ok(plan) if plan.duplicate_limiter => {
                            let replace_plan = match replacement {
                                Ok(plan) => plan,
                                Err(error) => {
                                    ui.label(egui::RichText::new(error).color(EG_EMBER_HI));
                                    return;
                                }
                            };
                            ui.label(egui::RichText::new("existing limiter found").font(eg_mono(9.5)).color(EG_REC));
                            ui.label(format!(
                                "replacing removes {} existing limiter{}; the chain becomes: {}",
                                replace_plan.removed.len(),
                                if replace_plan.removed.len() == 1 { "" } else { "s" },
                                recipe_preview_order(&self.project, &replace_plan)
                            ));
                            if replace_plan.affected_automation_lanes > 0 || replace_plan.affected_midi_mappings > 0 {
                                ui.label(
                                    format!(
                                        "{} automation lane{} and {} midi mapping{} stay in the project, dormant until undo restores the old limiter.",
                                        replace_plan.affected_automation_lanes,
                                        if replace_plan.affected_automation_lanes == 1 { "" } else { "s" },
                                        replace_plan.affected_midi_mappings,
                                        if replace_plan.affected_midi_mappings == 1 { "" } else { "s" },
                                    )
                                );
                            }
                            ui.horizontal(|ui| {
                                confirm = ui.button("replace limiter + apply").help(
                                    "REPLACE LIMITER",
                                    "remove the old limiter, add the recipe and keep automation and mappings for undo.",
                                ).clicked().then_some(true);
                                cancel = ui.button("cancel").clicked();
                            });
                        }
                        Ok(plan) => {
                            ui.label(format!("chain becomes: {}", recipe_preview_order(&self.project, &plan)))
                                .help("COMBINED ORDER", "existing devices first, then the recipe's built-in effects. nothing is removed.");
                            ui.horizontal(|ui| {
                                confirm = ui.button("append chain").help(
                                    "APPEND CHAIN",
                                    "insert the recipe after the existing devices. one undo restores everything.",
                                ).clicked().then_some(false);
                                cancel = ui.button("cancel").clicked();
                            });
                        }
                    }
                }
                PendingMasteringApply::Variation { preset, name } => {
                    ui.label(egui::RichText::new(format!("{name} → master inserts"))
                        .font(eg_mono(10.0)).color(EG_BONE))
                        .help("DESTINATION", "the saved serial built-in chain is inserted on the master with fresh device ids.");
                    match daw_core::master_variation_effects(preset, &mut HashSet::new()) {
                        Err(error) => {
                            ui.label(egui::RichText::new(error).color(EG_EMBER_HI));
                        }
                        Ok(effects) => {
                            let existing_limiters = self.project.master.effects.iter()
                                .filter(|effect| effect.kind == BuiltinEffectKind::Limiter).count();
                            let added_limiters = effects.iter()
                                .filter(|effect| effect.kind == BuiltinEffectKind::Limiter).count();
                            let duplicate = added_limiters > 0 && existing_limiters > 0;
                            if let Err(error) = daw_core::mastering::validate_master_variation(&self.project, &effects, duplicate) {
                                ui.label(egui::RichText::new(error).color(EG_EMBER_HI));
                                return;
                            }
                            let added: Vec<_> = effects.iter().map(|effect| effect.kind).collect();
                            let mut final_order: Vec<_> = self.project.master.effects.iter()
                                .filter(|effect| !(duplicate && effect.kind == BuiltinEffectKind::Limiter))
                                .map(|effect| effect.kind).collect();
                            final_order.extend(added.iter().copied());
                            if duplicate {
                                ui.label(egui::RichText::new("existing limiter found").font(eg_mono(9.5)).color(EG_REC));
                                ui.label("automation and midi mappings targeting the old limiter remain in the project but are dormant until undo restores it.");
                            }
                            ui.label(format!("master chain becomes: {}", module_list(&final_order)));
                            ui.label("existing automation lanes and midi mappings are never deleted; undo restores the previous chain and targets.");
                            ui.horizontal(|ui| {
                                let label = if duplicate { "replace limiter + apply" } else { "append variation" };
                                confirm = ui.button(label).help(
                                    "APPLY VARIATION",
                                    "insert the saved serial built-in chain on the master with fresh ids. one undo restores everything.",
                                ).clicked().then_some(duplicate);
                                cancel = ui.button("cancel").clicked();
                            });
                        }
                    }
                }
            }
        });
        if let Some(replace) = confirm {
            let applied = match &pending {
                PendingMasteringApply::Recipe { recipe, target } => {
                    self.apply_recipe_now(*recipe, *target, replace)
                }
                PendingMasteringApply::Variation { preset, .. } => {
                    self.apply_variation_now(preset, replace)
                }
            };
            if applied {
                self.mastering.pending = None;
            }
        } else if cancel || !open {
            self.mastering.pending = None;
        }
    }

    fn mastering_readouts(&self, ui: &mut egui::Ui, target: RecipeTarget) {
        let Some(effects) = self.recipe_target_effects(target) else {
            return;
        };
        let owner = self
            .recipe_control_owner(target)
            .unwrap_or(MASTER_CHANNEL_KEY);
        let gain_reduction = self.track_gain_reduction_db(owner);
        let latency_frames = chain_latency_frames(effects, self.sample_rate);
        let latency_ms = latency_frames as f32 * 1000.0 / self.sample_rate.max(1) as f32;
        if target.is_master() {
            let loudness = self.meters.loudness();
            let true_peak = if loudness.true_peak > 0.0 {
                format!("{:.1} dB", 20.0 * loudness.true_peak.log10())
            } else {
                "−inf dB".into()
            };
            let ceiling = self
                .project
                .master
                .effects
                .iter()
                .rev()
                .find(|effect| effect.enabled && effect.kind == BuiltinEffectKind::Limiter)
                .map_or(0.0, |effect| effect.beat.ceiling_db);
            let margin = if loudness.true_peak > 0.0 {
                format!("{:+.1} dB", ceiling - 20.0 * loudness.true_peak.log10())
            } else {
                "—".into()
            };
            let correlation = self
                .driver
                .as_ref()
                .and_then(|driver| driver.telemetry().master_correlation())
                .map_or_else(|| "—".to_owned(), |value| format!("{value:+.2}"));
            ui.label(egui::RichText::new(format!(
                "gain reduction {gain_reduction:.1} dB · integrated {} LUFS · true peak {true_peak} · peak margin {margin} · correlation {correlation} · latency {latency_ms:.1} ms",
                Self::lufs_text(loudness.integrated),
            )).font(eg_mono(8.5)).color(EG_BONE))
                .help("MASTER READOUTS",
                    "gain reduction is the deepest limiter/compressor reduction in the latest audio block; integrated loudness uses EBU R128; true peak is the live 4x estimate of the master mix before audition and count-in (the bounce is measured independently); output peak meters include count-in; peak margin compares the live estimate with the last enabled limiter's sample ceiling or 0 dBFS without a limiter; correlation is the latest callback's stereo correlation (+1 mono/in phase, negative anti-phase); latency is the master chain's intrinsic delay before the fader.");
        } else {
            ui.label(
                egui::RichText::new(format!(
                    "gain reduction {gain_reduction:.1} dB · chain latency {latency_ms:.1} ms"
                ))
                .font(eg_mono(8.5))
                .color(EG_BONE),
            )
            .help(
                "BUS READOUTS",
                "gain reduction in the latest audio block and this bus chain's intrinsic delay.",
            );
        }
    }

    fn recipe_signal_order(&self, active: &ActiveMasteringRecipe) -> String {
        let belongs = |effect: &&BuiltinEffect| active.module_ids.contains(&effect.uid);
        let kinds: Vec<_> = match active.target {
            RecipeTarget::Master => self
                .project
                .master
                .effects
                .iter()
                .filter(belongs)
                .map(|effect| effect.kind)
                .collect(),
            RecipeTarget::Track(id) => {
                let Some(track) = self.project.tracks.iter().find(|track| track.id == id) else {
                    return String::new();
                };
                track
                    .resolved_device_chain()
                    .effects
                    .into_iter()
                    .filter_map(|slot| {
                        let TrackEffectRef::Builtin(uid) = slot else {
                            return None;
                        };
                        track
                            .effects
                            .iter()
                            .find(|effect| effect.uid == uid)
                            .filter(belongs)
                            .map(|effect| effect.kind)
                    })
                    .collect()
            }
        };
        module_list(&kinds)
    }

    /// Whether a mastering chain on `target` has controls to show.
    pub(super) fn recipe_panel_shown(&self, target: RecipeTarget) -> bool {
        self.mastering.active.as_ref().is_some_and(|active| {
            active.target == target && self.active_recipe_effects(active).is_some()
        })
    }

    /// The contents of a mastering chain's box.
    pub(super) fn mastering_recipe_panel(&mut self, ui: &mut egui::Ui, target: RecipeTarget) {
        let Some(active) = self.mastering.active.clone() else {
            return;
        };
        if active.target != target {
            return;
        }
        let Some(ordered) = self.active_recipe_effects(&active) else {
            return;
        };
        let def = active.recipe.def();
        let editable = !self.mastering_capture_active() && self.read_only.is_none();
        let mut action = None;
        let mut edits: Vec<(usize, f32)> = Vec::new();
        ui.push_id(("mastering-recipe-panel", def.name), |ui| {
                device_header(ui, false, false, |ui| {
                    let kind = if target.is_master() { "MASTER" } else { "BUS" };
                    let title = format!("{kind} CHAIN · {}", def.name.to_uppercase());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("open devices")
                            .help("OPEN DEVICES", "show this channel's devices so every inserted module can be edited.")
                            .clicked()
                        {
                            action = Some(MasteringPanelAction::OpenDevices);
                        }
                        if !target.is_master() && ui.small_button("undo")
                            .help("UNDO CHAIN", "undo the last edit; one undo restores the chain before this recipe was applied.")
                            .clicked()
                        {
                            action = Some(MasteringPanelAction::Undo);
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let title = egui::RichText::new(title).font(eg_display(13.0)).color(EG_BONE);
                            ui.add(egui::Label::new(title).truncate());
                        });
                    });
                });
                ui.label(egui::RichText::new(format!(
                    "{} · {}",
                    destination_label(&self.project, target),
                    self.recipe_signal_order(&active)
                )).font(eg_mono(8.5)).color(EG_ASH))
                    .help("RECIPE MODULES", "ordinary built-in effects in signal order. their boxes follow this one.");
                ui.label(egui::RichText::new(def.summary).color(EG_ASH).size(10.0));
                ui.label(egui::RichText::new(format!("listen: {}", def.listen)).color(EG_ASH).size(9.5))
                    .help("HOW TO HEAR IT", def.listen);
                ui.add_enabled_ui(editable, |ui| ui.horizontal(|ui| {
                    for (index, control) in def.controls.iter().enumerate() {
                        let mut value = daw_core::read_recipe_control(&ordered, active.recipe, index)
                            .unwrap_or(control.default);
                        let changed = eg_device_knob(
                            ui,
                            ("recipe-knob", target, def.name, index),
                            control.label,
                            &mut value,
                            control.min..=control.max,
                            control.default,
                            |value| recipe_value_text(control.unit, value),
                            control.help,
                        );
                        if changed {
                            edits.push((index, value));
                        }
                    }
                }));
                if matches!(active.recipe, MasteringRecipe::StereoCheck | MasteringRecipe::ClearCentre)
                    && let Some((width_control, _)) = def
                        .controls
                        .iter()
                        .enumerate()
                        .find(|(_, control)| control.label == "Width")
                {
                    let width = daw_core::read_recipe_control(&ordered, active.recipe, width_control)
                        .unwrap_or(def.controls[width_control].default);
                    if width < 99.5 {
                        ui.label(egui::RichText::new(
                            "warning: width below 100% can weaken the centre. listen in mono and watch correlation.",
                        ).font(eg_mono(8.5)).color(EG_AMBER));
                    }
                }
                if matches!(active.recipe, MasteringRecipe::StereoCheck | MasteringRecipe::ClearCentre)
                    && self
                        .driver
                        .as_ref()
                        .and_then(|driver| driver.telemetry().master_correlation())
                        .is_some_and(|correlation| correlation < 0.2)
                {
                    ui.label(egui::RichText::new(
                        "centre-loss risk: correlation is low or negative; check mono compatibility or bypass.",
                    ).font(eg_mono(8.5)).color(EG_AMBER));
                }
                ui.label(egui::RichText::new(format!("bypass if: {}", def.bypass_reason))
                    .font(eg_mono(8.5)).color(EG_SMOKE));
                if !target.is_master() {
                    self.mastering_readouts(ui, target);
                }
            });

        for (control, value) in edits {
            self.set_active_recipe_control(&active, control, value);
        }
        match action {
            Some(MasteringPanelAction::Undo) => self.history_step(false),
            Some(MasteringPanelAction::OpenDevices) => {
                self.mastering.jump_to_devices = Some(true);
                if target.is_master() {
                    self.select_master();
                }
            }
            None => {}
        }
    }

    pub(super) fn mastering_master_tools(&mut self, ui: &mut egui::Ui) {
        self.mastering_audition_row(ui);
        self.mastering_assist_row(ui);
        ui.horizontal(|ui| {
            if ui.small_button("save chain…")
                .help("SAVE MASTER VARIATION", "save the current master effects as a rack/audio preset in your user preset folder; recall it under presets with the master selected.")
                .clicked()
            {
                if self.project.master.effects.is_empty() {
                    self.status = "add master devices before saving a variation".into();
                } else {
                    self.mastering.variation_name = Some(self.suggested_chain_name());
                }
            }
            if ui.small_button("undo")
                .help("UNDO", "undo the last edit to the project.")
                .clicked()
            {
                self.history_step(false);
            }
            ui.label(egui::RichText::new("master effects run before the master fader; the output clamp is 0 dBFS").font(eg_mono(8.5)).color(EG_SMOKE));
        });
        if self.project.master.volume > 1.000_1
            && self
                .project
                .master
                .effects
                .iter()
                .any(|effect| effect.enabled && effect.kind == BuiltinEffectKind::Limiter)
        {
            ui.label(egui::RichText::new(
                "warning: master fader is above unity, so the limiter ceiling is not the final level. return it to 100% or measure the bounce.",
            ).font(eg_mono(8.5)).color(EG_AMBER));
        }
        self.mastering_readouts(ui, RecipeTarget::Master);
    }

    fn recipe_browser_row(
        &mut self,
        ui: &mut egui::Ui,
        query: &str,
        recipe: MasteringRecipe,
        mark: &mut Option<MarkAction>,
        visible: &mut Vec<(String, LibraryItem)>,
    ) -> Option<RowTrigger> {
        let def = recipe.def();
        let id = format!("recipe:{}", def.name);
        let tag = match def.destination {
            RecipeDestination::Master => "MASTER",
            RecipeDestination::Bus => "BUS",
        };
        if !self.recipe_library_matches(recipe, query) {
            return None;
        }
        let lock = self.insert_lock_reason();
        let idle = lock.is_none();
        let is_selected = self.library_selected.as_deref() == Some(id.as_str());
        let name = marked_name(&self.library.marks, &id, def.name);
        let mut add = false;
        let row = if idle && def.destination == RecipeDestination::Master
            && self.browser_section == BrowserSection::Mastering
        {
            // Keep selection separate from activation. A visible single-click
            // action also works when a double-click is missed on a slow frame.
            ui.horizontal(|ui| {
                let width = (ui.available_width() - ui.spacing().item_spacing.x - 42.0).max(0.0);
                let row = ui.allocate_ui_with_layout(Vec2::new(width, 28.0),
                    egui::Layout::top_down(egui::Align::Min), |ui| {
                        eg_list_row(ui, EgGlyph::Grip, &name, "", is_selected, true)
                    }).inner;
                let button = ui.add_sized(Vec2::new(42.0, 23.0), egui::Button::new("add"))
                    .help("ADD TO MASTER", format!("add {} before the master fader. review existing effects first.", def.name));
                button.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true,
                    format!("add {} to Master", def.name)));
                add = button.clicked();
                row
            }).inner
        } else {
            eg_list_row(ui, if idle { EgGlyph::Grip } else { EgGlyph::Lock }, &name, tag, is_selected, idle)
        }
        .help(def.name, lock.map(str::to_owned).unwrap_or_else(|| format!(
            "{}: {}. when: {}. listen: {}. bypass if {}. inserts {}. Drag to its destination, double-click, or press Enter while the pointer is over the library.",
            match def.destination { RecipeDestination::Master => "master chain", RecipeDestination::Bus => "bus chain" },
            def.summary, def.when, def.listen, def.bypass_reason,
            recipe_effects_label(recipe),
        )));
        paint_row_marks(ui, &row, &self.library.marks, &id);
        eg_context_menu(&row, "chain", def.name, |ui| {
            mark_menu(ui, &self.library.marks, &id, true, mark);
        });
        if idle {
            row.dnd_set_drag_payload(LibraryItem::MasteringRecipe(recipe));
        }
        if is_selected && self.library.scroll_to_selected {
            row.scroll_to_me(Some(egui::Align::Center));
        }
        visible.push((id.clone(), LibraryItem::MasteringRecipe(recipe)));
        if add || row.double_clicked() {
            return Some(RowTrigger::ApplyRecipe(recipe));
        }
        if row.clicked() || row.secondary_clicked() {
            ui.ctx()
                .memory_mut(|memory| memory.surrender_focus(egui::Id::new("source_search")));
            return Some(RowTrigger::Select(id));
        }
        None
    }

    fn recipe_library_matches(&self, recipe: MasteringRecipe, query: &str) -> bool {
        let def = recipe.def();
        let tag = match def.destination {
            RecipeDestination::Master => "MASTER",
            RecipeDestination::Bus => "BUS",
        };
        let id = format!("recipe:{}", def.name);
        let search = format!(
            "{} {} {} {} {}",
            def.name, def.summary, def.when, def.listen, tag
        );
        self.library_matches(&id, &search, query)
    }

    pub(super) fn recipe_visible_in_library(&self, recipe: MasteringRecipe) -> bool {
        let category = match self.browser_section {
            BrowserSection::All => true,
            BrowserSection::Mixing => recipe.def().destination == RecipeDestination::Bus,
            BrowserSection::Mastering => {
                self.mastering_section_visible(false)
                    && recipe.def().destination == RecipeDestination::Master
            }
            _ => false,
        };
        category && self.recipe_library_matches(recipe, &self.search.trim().to_lowercase())
    }

    pub(super) fn effect_visible_in_library(&self, kind: BuiltinEffectKind) -> bool {
        let role = if matches!(kind, BuiltinEffectKind::Spectrum | BuiltinEffectKind::Tuner) {
            "measures only"
        } else if kind == BuiltinEffectKind::Utility {
            "channel utility"
        } else {
            "processes sound"
        };
        let category = match self.browser_section {
            BrowserSection::All | BrowserSection::Effects | BrowserSection::Mixing => true,
            BrowserSection::Mastering => {
                self.mastering_section_visible(true) && MASTER_TOOLS.contains(&kind)
            }
            _ => false,
        };
        let text = if matches!(
            self.browser_section,
            BrowserSection::All | BrowserSection::Effects
        ) {
            format!("{} {}", kind.label(), effect_description(kind))
        } else {
            format!("{} {} {}", kind.label(), effect_description(kind), role)
        };
        category
            && self.library_matches(
                &format!("fx:{}", kind.label()),
                &text,
                &self.search.trim().to_lowercase(),
            )
    }

    fn effect_browser_row(
        &mut self,
        ui: &mut egui::Ui,
        query: &str,
        kind: BuiltinEffectKind,
        role: &'static str,
        mark: &mut Option<MarkAction>,
        visible: &mut Vec<(String, LibraryItem)>,
    ) -> Option<RowTrigger> {
        let id = format!("fx:{}", kind.label());
        let text = format!("{} {} {}", kind.label(), effect_description(kind), role);
        if !self.library_matches(&id, &text, query) {
            return None;
        }
        let lock = self.insert_lock_reason();
        let idle = lock.is_none();
        let is_selected = self.library_selected.as_deref() == Some(id.as_str());
        let tag = match kind {
            BuiltinEffectKind::Spectrum | BuiltinEffectKind::Tuner => "MEASURE",
            BuiltinEffectKind::Utility => "CHANNEL",
            _ => "PROCESS",
        };
        let row = eg_list_row(
            ui,
            if idle { EgGlyph::Grip } else { EgGlyph::Lock },
            &marked_name(&self.library.marks, &id, kind.label()),
            tag,
            is_selected,
            idle,
        )
        .help(kind.label(), lock.map(str::to_owned).unwrap_or_else(|| format!(
            "{}: {}. {}. drag onto a track, bus or the master; double-click or press Enter while over the library.",
            role, effect_description(kind),
            if kind == BuiltinEffectKind::Spectrum || kind == BuiltinEffectKind::Tuner {
                "measures only: it does not change the sound"
            } else if kind == BuiltinEffectKind::Utility {
                "channel utility: gain, balance, width, mono, bass mono, phase, swap and dc filter"
            } else {
                "processes sound"
            }
        )));
        paint_row_marks(ui, &row, &self.library.marks, &id);
        eg_context_menu(&row, "effect", kind.label(), |ui| {
            mark_menu(ui, &self.library.marks, &id, true, mark);
        });
        if idle {
            row.dnd_set_drag_payload(LibraryItem::Effect(kind));
        }
        if is_selected && self.library.scroll_to_selected {
            row.scroll_to_me(Some(egui::Align::Center));
        }
        visible.push((id.clone(), LibraryItem::Effect(kind)));
        if row.double_clicked() {
            return Some(RowTrigger::ApplyEffect(kind));
        }
        if row.clicked() || row.secondary_clicked() {
            ui.ctx()
                .memory_mut(|memory| memory.surrender_focus(egui::Id::new("source_search")));
            return Some(RowTrigger::Select(id));
        }
        None
    }

    fn apply_browser_trigger(&mut self, trigger: RowTrigger) {
        match trigger {
            RowTrigger::Select(id) => {
                let destination = id
                    .strip_prefix("recipe:")
                    .and_then(|name| {
                        MasteringRecipe::ALL
                            .into_iter()
                            .find(|r| r.def().name == name)
                    })
                    .map(|recipe| match recipe.destination() {
                        RecipeDestination::Master => "master inserts".to_owned(),
                        RecipeDestination::Bus if self.master_selected() => {
                            "select an audio, midi or group track for this bus chain".into()
                        }
                        RecipeDestination::Bus => {
                            format!("bus chain → {}", self.mastering_target_label())
                        }
                    })
                    .or_else(|| {
                        id.strip_prefix("fx:")
                            .map(|_| format!("insert target → {}", self.mastering_target_label()))
                    });
                self.select_library_row(id);
                self.library.focus_requested = true;
                if let Some(destination) = destination {
                    self.status = format!(
                        "selected · {destination} · drag to that target, double-click, or press Enter over the library (Ctrl+Enter anywhere)"
                    );
                }
            }
            RowTrigger::ApplyRecipe(recipe) => self.request_recipe(recipe, None),
            RowTrigger::ApplyEffect(kind) => self.insert_effect_from_library_keyboard(kind),
        }
    }

    /// Recipe rows in All use the same search and mark filters as their
    /// dedicated categories, without repeating the built-in effect rows.
    pub(super) fn all_recipe_browser(
        &mut self,
        ui: &mut egui::Ui,
        query: &str,
        visible: &mut Vec<(String, LibraryItem)>,
    ) {
        let mut mark = None;
        let mut trigger = None;
        for (label, recipes) in [
            ("master chains · one drop", &MasteringRecipe::MASTER[..]),
            ("bus chains · one drop", &MasteringRecipe::BUS[..]),
        ] {
            let matching: Vec<_> = recipes
                .iter()
                .copied()
                .filter(|&recipe| self.recipe_library_matches(recipe, query))
                .collect();
            if matching.is_empty() {
                continue;
            }
            eg_group_row(ui, label, Some(matching.len()));
            for recipe in matching {
                if let Some(action) = self.recipe_browser_row(ui, query, recipe, &mut mark, visible)
                {
                    trigger = Some(action);
                }
            }
            ui.add_space(8.0);
        }
        if let Some(action) = mark {
            self.apply_mark(action);
        }
        if let Some(action) = trigger {
            self.apply_browser_trigger(action);
        }
    }

    pub(super) fn mixing_browser(
        &mut self,
        ui: &mut egui::Ui,
        query: &str,
        visible: &mut Vec<(String, LibraryItem)>,
    ) {
        let mut mark: Option<MarkAction> = None;
        let mut trigger = None;
        eg_group_row(
            ui,
            "bus chains · one drop",
            Some(MasteringRecipe::BUS.len()),
        );
        for recipe in MasteringRecipe::BUS {
            if let Some(t) = self.recipe_browser_row(ui, query, recipe, &mut mark, visible) {
                trigger = Some(t);
            }
        }
        ui.add_space(8.0);
        let measures: Vec<_> = BUILTIN_EFFECTS
            .into_iter()
            .filter(|kind| matches!(kind, BuiltinEffectKind::Spectrum | BuiltinEffectKind::Tuner))
            .collect();
        eg_group_row(ui, "measures · no sound change", Some(measures.len()));
        for kind in measures {
            if let Some(t) =
                self.effect_browser_row(ui, query, kind, "measures only", &mut mark, visible)
            {
                trigger = Some(t);
            }
        }
        ui.add_space(8.0);
        let processors: Vec<_> = BUILTIN_EFFECTS
            .into_iter()
            .filter(|kind| !matches!(kind, BuiltinEffectKind::Spectrum | BuiltinEffectKind::Tuner))
            .collect();
        eg_group_row(ui, "processes sound", Some(processors.len()));
        for kind in processors {
            let role = if kind == BuiltinEffectKind::Utility {
                "channel utility"
            } else {
                "processes sound"
            };
            if let Some(t) = self.effect_browser_row(ui, query, kind, role, &mut mark, visible) {
                trigger = Some(t);
            }
        }
        if let Some(action) = mark {
            self.apply_mark(action);
        }
        if let Some(trigger) = trigger {
            self.apply_browser_trigger(trigger);
        }
    }

    pub(super) fn mastering_browser(
        &mut self,
        ui: &mut egui::Ui,
        query: &str,
        visible: &mut Vec<(String, LibraryItem)>,
    ) {
        let mut mark = None;
        let mut trigger = None;
        if self.mastering_section_visible(false) {
            eg_group_row(ui, "master chains", Some(MasteringRecipe::MASTER.len()));
            for recipe in MasteringRecipe::MASTER {
                if let Some(t) = self.recipe_browser_row(ui, query, recipe, &mut mark, visible) {
                    trigger = Some(t);
                }
            }
        }
        if self.mastering_section_visible(true) {
            eg_group_row(ui, "master tools", Some(MASTER_TOOLS.len()));
            for kind in MASTER_TOOLS {
                let role = if matches!(kind, BuiltinEffectKind::Spectrum | BuiltinEffectKind::Tuner)
                {
                    "measures only"
                } else if kind == BuiltinEffectKind::Utility {
                    "channel utility"
                } else {
                    "processes sound"
                };
                if let Some(t) = self.effect_browser_row(ui, query, kind, role, &mut mark, visible)
                {
                    trigger = Some(t);
                }
            }
        }
        if self.mastering_section_visible(false) {
            ui.add_space(4.0);
            for (name, reason) in MasteringRecipe::WITHHELD {
                ui.label(
                    egui::RichText::new(format!("{name} · withheld: {reason}"))
                        .font(eg_ui(10.0))
                        .color(EG_ASH),
                )
                .help("WITHHELD RECIPE", reason);
            }
        }
        if let Some(action) = mark {
            self.apply_mark(action);
        }
        if let Some(trigger) = trigger {
            self.apply_browser_trigger(trigger);
        }
    }

    /// Keyboard insertion for the Mixing/Mastering categories: double-click a
    /// row, or press Enter with the pointer over the Library (Ctrl+Enter works
    /// anywhere). Existing Library selection semantics stay UI-only.
    pub(super) fn library_mastering_keyboard(&mut self, ctx: &egui::Context) {
        if !matches!(
            self.browser_section,
            BrowserSection::All
                | BrowserSection::Effects
                | BrowserSection::Mixing
                | BrowserSection::Mastering
        ) {
            return;
        }
        if self.mastering.pending.is_some()
            || self.mastering.variation_name.is_some()
            || !self.track_delete.is_empty()
        {
            return;
        }
        let selected = self.library_selected.clone();
        let Some(id) = selected else { return };
        let over_library = self.library.panel.contains(
            ctx.input(|input| input.pointer.hover_pos())
                .unwrap_or(Pos2::new(-1.0, -1.0)),
        );
        let enter = ctx.input(|input| {
            pressed_with(input, egui::Key::Enter, |with| with.command || over_library)
        });
        if !enter {
            return;
        }
        let with = ctx.input(|input| input.modifiers);
        match self.key_owner(ctx, egui::Key::Enter, with) {
            KeyOwner::Song => {}
            KeyOwner::Widget if ctx.memory(|memory| memory.has_focus(library_keyboard_id())) => {}
            _ => return,
        }
        let action = if let Some(recipe) = id.strip_prefix("recipe:").and_then(|name| {
            MasteringRecipe::ALL
                .into_iter()
                .find(|recipe| recipe.def().name == name)
        }) {
            self.recipe_visible_in_library(recipe)
                .then_some(RowTrigger::ApplyRecipe(recipe))
        } else {
            id.strip_prefix("fx:")
                .and_then(|label| {
                    BUILTIN_EFFECTS
                        .iter()
                        .copied()
                        .find(|kind| kind.label() == label)
                })
                .filter(|&kind| self.effect_visible_in_library(kind))
                .map(RowTrigger::ApplyEffect)
        };
        if let Some(action) = action {
            let consumed = ctx.input_mut(|input| {
                input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)
                    || input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
            });
            if consumed {
                self.apply_browser_trigger(action);
            }
        }
    }
}

#[cfg(test)]
#[path = "studio_mastering_ui_tests.rs"]
mod mastering_ui_tests;
