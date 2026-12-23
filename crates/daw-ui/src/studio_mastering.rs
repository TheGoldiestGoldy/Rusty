// SPDX-License-Identifier: GPL-3.0-or-later
// Mastering and bus chains: discovery, one-action insertion preview,
// editable intent controls, master-chain variations in the existing preset
// format, and the master readout row. All state here is session-local; the
// inserted devices carry their own source labels in the project.

use daw_core::mastering::{RecipeDestination, destination_label};
use daw_core::{AppliedRecipe, DevicePreset, MasteringRecipe, RecipeTarget};

#[derive(Clone, Debug)]
struct ActiveMasteringRecipe {
    recipe: MasteringRecipe,
    target: RecipeTarget,
    module_ids: Vec<u64>,
}

#[derive(Clone)]
enum PendingMasteringApply {
    Recipe {
        recipe: MasteringRecipe,
        target: RecipeTarget,
    },
    Variation {
        preset: Box<DevicePreset>,
        name: String,
    },
}

const MASTER_TOOLS: [BuiltinEffectKind; 8] = [
    BuiltinEffectKind::Eq3, BuiltinEffectKind::Eq8, BuiltinEffectKind::Compressor,
    BuiltinEffectKind::Saturator, BuiltinEffectKind::Limiter, BuiltinEffectKind::Utility,
    BuiltinEffectKind::Spectrum, BuiltinEffectKind::Tuner,
];

#[derive(Default)]
struct MasteringUi {
    tools_tab: bool,
    /// One-shot navigation in the dock, independent of the saved project.
    jump_to_devices: Option<bool>,
    active: Option<ActiveMasteringRecipe>,
    pending: Option<PendingMasteringApply>,
    variation_name: Option<String>,
    /// Session-only monitoring comparison; never saved in the project.
    before: bool,
    match_level: bool,
    mono: bool,
    sent_monitor: Option<(bool, u32, bool)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MasteringPanelAction {
    Undo,
    OpenDevices,
}

enum RowTrigger {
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
            BuiltinEffectKind::Limiter => {
                daw_engine::beat_effects::limiter_lookahead(sample_rate)
            }
            BuiltinEffectKind::Saturator => daw_engine::beat_effects::SATURATOR_LATENCY,
            BuiltinEffectKind::Gate => {
                daw_engine::effects::dynamics370::gate::lookahead_frames(
                    effect.dynamics.gate_lookahead,
                    sample_rate,
                )
            }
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

    fn mastering_capture_active(&self) -> bool {
        self.recorder.is_some()
            || self.midi_take.is_some()
            || self.session_performance.is_some()
            || self.session_record_target.is_some()
            || self.waiting_for_record_start()
    }

    fn insert_lock_reason(&self) -> Option<&'static str> {
        if self.read_only.is_some() {
            Some("read-only project. save an editable copy to add devices.")
        } else if self.mastering_capture_active() {
            Some("recording locks inserts. stop recording to drag or add devices.")
        } else {
            None
        }
    }

    fn mastering_section_visible(&self, tools: bool) -> bool {
        self.mastering.tools_tab == tools || !self.search.trim().is_empty() || self.library.filter.marks_only()
    }

    // Outside the scroll area so both the destination and the reason for
    // a locked row remain visible even at the bottom of a small window.
    fn mastering_library_header(&mut self, ui: &mut egui::Ui) {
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
            ui.label(egui::RichText::new(reason).font(eg_ui(12.0)).color(EG_AMBER))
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
    fn seed_master_monitor_for_driver(&mut self, driver: &mut AudioDriver) -> Result<(), String> {
        let (gain_db, _) = self.master_audition_match_db();
        let before = self.mastering.before;
        let mono = self.mastering.mono;
        driver.controller().immediate(EngineCommand::SetMasterMonitor { before, gain_db, mono })
            .map_err(|_| "cannot initialize the master audition state".to_owned())?;
        self.mastering.sent_monitor = Some((before, gain_db.to_bits(), mono));
        Ok(())
    }

    /// Send the monitoring-only comparison state when it changed. The engine
    /// glides every change and never uses it for exports or renders.
    fn push_master_monitor(&mut self) {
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
            .immediate(EngineCommand::SetMasterMonitor { before, gain_db, mono })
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

    fn recipe_target_effects_mut(&mut self, target: RecipeTarget) -> Option<&mut Vec<BuiltinEffect>> {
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
    fn active_recipe_effects(&self, active: &ActiveMasteringRecipe) -> Option<Vec<BuiltinEffect>> {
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

    fn write_back_recipe_effects(&mut self, active: &ActiveMasteringRecipe, ordered: &[BuiltinEffect]) {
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

    fn set_active_recipe_control(&mut self, active: &ActiveMasteringRecipe, control: usize, value: f32) {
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
                AutomationTarget::MasterDevice { device_uid: updated.uid, param: mapping.param }
            } else {
                AutomationTarget::DeviceParam { device_uid: updated.uid, param: mapping.param }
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
    fn insert_effect_from_library_keyboard(&mut self, kind: BuiltinEffectKind) {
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
    fn request_recipe(&mut self, recipe: MasteringRecipe, dropped: Option<RecipeTarget>) {
        if let Some(reason) = self.insert_lock_reason() {
            self.status = reason.into();
            return;
        }
        let target = match (recipe.destination(), dropped) {
            (RecipeDestination::Master, Some(RecipeTarget::Track(_))) => {
                self.status = "master chains go on the master strip or its channel. select MASTER first.".into();
                return;
            }
            (RecipeDestination::Master, _) => RecipeTarget::Master,
            (RecipeDestination::Bus, Some(RecipeTarget::Master)) => {
                self.status = "bus chains go on an audio, midi or group track, not the master".into();
                return;
            }
            (RecipeDestination::Bus, Some(target @ RecipeTarget::Track(_))) => target,
            (RecipeDestination::Bus, None) => match self.selected_track.filter(|_| !self.master_selected()) {
                Some(id) => RecipeTarget::Track(id),
                None => {
                    self.status =
                        "select an audio, midi or group track for this bus chain".into();
                    return;
                }
            },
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

    fn apply_recipe_now(
        &mut self,
        recipe: MasteringRecipe,
        target: RecipeTarget,
        replace_limiters: bool,
    ) -> bool {
        if let Some(reason) = self.insert_lock_reason() {
            self.status = reason.into();
            return false;
        }
        match daw_core::apply_recipe(&mut self.project, target, recipe, replace_limiters) {
            Ok(applied) => {
                self.finish_applied_recipe(applied);
                true
            }
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }

    fn finish_applied_recipe(&mut self, applied: AppliedRecipe) {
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

    fn request_master_variation(&mut self, preset: DevicePreset, _id: String, _path: Option<PathBuf>) {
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

    fn save_master_variation(&mut self, name: String) {
        self.ensure_presets_loaded();
        let Some(store) = self.presets.store.clone() else {
            self.error = Some("no user preset folder is available for master variations".into());
            return;
        };
        match daw_core::master_chain_preset(&self.project.master.effects, name.trim()) {
            Ok(preset) => match store.save(&preset) {
                Ok(path) => {
                    self.refresh_presets();
                    self.status = format!(
                        "master chain saved as a preset variation: {}",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    );
                }
                Err(error) => self.error = Some(error),
            },
            Err(error) => self.error = Some(error),
        }
    }

    fn mastering_windows(&mut self, ctx: &egui::Context) {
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
            ui.add(egui::TextEdit::singleline(&mut name).desired_width(240.0).hint_text("variation name"))
                .help("VARIATION NAME", "the preset appears under user presets as a rack/audio variation.");
            ui.horizontal(|ui| {
                save = ui.add_enabled(!name.trim().is_empty(), egui::Button::new("save")).help(
                    "SAVE VARIATION",
                    "save the current master chain as a rack/audio preset in your user preset folder.",
                ).clicked();
                cancel = ui.button("cancel").clicked();
            });
        });
        if save {
            self.save_master_variation(name);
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
        let owner = self.recipe_control_owner(target).unwrap_or(MASTER_CHANNEL_KEY);
        let gain_reduction = self.track_gain_reduction_db(owner);
        let latency_frames = chain_latency_frames(effects, self.sample_rate);
        let latency_ms = latency_frames as f32 * 1000.0 / self.sample_rate.max(1) as f32;
        if target.is_master() {
            let loudness = self.master_loudness;
            let true_peak = if loudness.true_peak > 0.0 {
                format!("{:.1} dB", 20.0 * loudness.true_peak.log10())
            } else {
                "−inf dB".into()
            };
            let ceiling = self.project.master.effects.iter().rev()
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
            ui.label(egui::RichText::new(format!(
                "gain reduction {gain_reduction:.1} dB · chain latency {latency_ms:.1} ms"
            )).font(eg_mono(8.5)).color(EG_BONE))
                .help("BUS READOUTS", "gain reduction in the latest audio block and this bus chain's intrinsic delay.");
        }
    }

    fn editing_recipe_bus(&self) -> bool {
        self.mastering.active.as_ref().is_some_and(|active| {
            matches!(active.target, RecipeTarget::Track(id) if self.selected_track == Some(id))
                && self.recipe_target_effects(active.target).is_some_and(|effects| {
                    active.module_ids.iter().zip(active.recipe.def().modules)
                        .all(|(uid, module)| effects.iter().any(|fx| fx.uid == *uid && fx.kind == module.kind))
                })
        })
    }

    fn recipe_signal_order(&self, active: &ActiveMasteringRecipe) -> String {
        let belongs = |effect: &&BuiltinEffect| active.module_ids.contains(&effect.uid);
        let kinds: Vec<_> = match active.target {
            RecipeTarget::Master => self.project.master.effects.iter().filter(belongs)
                .map(|effect| effect.kind).collect(),
            RecipeTarget::Track(id) => {
                let Some(track) = self.project.tracks.iter().find(|track| track.id == id) else {
                    return String::new();
                };
                track.resolved_device_chain().effects.into_iter().filter_map(|slot| {
                    let TrackEffectRef::Builtin(uid) = slot else { return None };
                    track.effects.iter().find(|effect| effect.uid == uid).filter(belongs)
                        .map(|effect| effect.kind)
                }).collect()
            }
        };
        module_list(&kinds)
    }

    fn mastering_recipe_panel(&mut self, ui: &mut egui::Ui, target: RecipeTarget) {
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
        eg_panel_frame().show(ui, |ui| {
            ui.push_id(("mastering-recipe-panel", def.name), |ui| {
                ui.horizontal(|ui| {
                    let title = if target.is_master() {
                        format!("MASTER CHAIN · {}", def.name.to_uppercase())
                    } else {
                        format!("BUS CHAIN · {}", def.name.to_uppercase())
                    };
                    eg_heading(ui, title, eg_display(12.0), EG_PHOSPHOR);
                    ui.label(egui::RichText::new(format!(
                        "{} · {}",
                        destination_label(&self.project, target),
                        self.recipe_signal_order(&active)
                    )).font(eg_mono(8.5)).color(EG_ASH))
                        .help("RECIPE MODULES", "ordinary built-in effects in signal order. open devices below to edit every module.");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("open devices")
                            .help("OPEN DEVICES", "focus this channel so every inserted module can be edited.")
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
                    });
                });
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
        });
        for (control, value) in edits {
            self.set_active_recipe_control(&active, control, value);
        }
        match action {
            Some(MasteringPanelAction::Undo) => self.history_step(false),
            Some(MasteringPanelAction::OpenDevices) => match target {
                RecipeTarget::Master => {
                    self.select_master();
                    self.mastering.jump_to_devices = Some(true);
                }
                RecipeTarget::Track(id) => {
                    self.selected_track = Some(id);
                    self.master_focus = None;
                    self.detail = Detail::Channel;
                    self.status = "channel devices".into();
                    ui.scroll_to_cursor(Some(egui::Align::Min));
                }
            },
            None => {}
        }
    }

    fn mastering_master_tools(&mut self, ui: &mut egui::Ui) {
        self.mastering_audition_row(ui);
        ui.horizontal(|ui| {
            if ui.small_button("save chain…")
                .help("SAVE MASTER VARIATION", "save the current master effects as a rack/audio preset in your user preset folder; recall it under presets with the master selected.")
                .clicked()
            {
                if self.project.master.effects.is_empty() {
                    self.status = "add master devices before saving a variation".into();
                } else {
                    self.mastering.variation_name = Some("master chain".into());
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
        row.context_menu(|ui| {
            eg_menu_body(ui);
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
        if row.clicked() {
            ui.ctx()
                .memory_mut(|memory| memory.surrender_focus(egui::Id::new("source_search")));
            return Some(RowTrigger::Select(id));
        }
        None
    }

    fn recipe_library_matches(&self, recipe: MasteringRecipe, query: &str) -> bool {
        let def = recipe.def();
        let tag = match def.destination { RecipeDestination::Master => "MASTER", RecipeDestination::Bus => "BUS" };
        let id = format!("recipe:{}", def.name);
        let search = format!("{} {} {} {} {}", def.name, def.summary, def.when, def.listen, tag);
        self.library_matches(&id, &search, query)
    }

    fn recipe_visible_in_library(&self, recipe: MasteringRecipe) -> bool {
        let category = match self.browser_section {
            BrowserSection::All => true,
            BrowserSection::Mixing => recipe.def().destination == RecipeDestination::Bus,
            BrowserSection::Mastering => self.mastering_section_visible(false) && recipe.def().destination == RecipeDestination::Master,
            _ => false,
        };
        category && self.recipe_library_matches(recipe, &self.search.trim().to_lowercase())
    }

    fn effect_visible_in_library(&self, kind: BuiltinEffectKind) -> bool {
        let role = if matches!(kind, BuiltinEffectKind::Spectrum | BuiltinEffectKind::Tuner) {
            "measures only"
        } else if kind == BuiltinEffectKind::Utility {
            "channel utility"
        } else {
            "processes sound"
        };
        let category = match self.browser_section {
            BrowserSection::All | BrowserSection::Effects | BrowserSection::Mixing => true,
            BrowserSection::Mastering => self.mastering_section_visible(true) && MASTER_TOOLS.contains(&kind),
            _ => false,
        };
        let text = if matches!(self.browser_section, BrowserSection::All | BrowserSection::Effects) {
            format!("{} {}", kind.label(), effect_description(kind))
        } else {
            format!("{} {} {}", kind.label(), effect_description(kind), role)
        };
        category && self.library_matches(&format!("fx:{}", kind.label()), &text, &self.search.trim().to_lowercase())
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
        row.context_menu(|ui| {
            eg_menu_body(ui);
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
        if row.clicked() {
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
                    .and_then(|name| MasteringRecipe::ALL.into_iter().find(|r| r.def().name == name))
                    .map(|recipe| match recipe.destination() {
                        RecipeDestination::Master => "master inserts".to_owned(),
                        RecipeDestination::Bus if self.master_selected() => "select an audio, midi or group track for this bus chain".into(),
                        RecipeDestination::Bus => format!("bus chain → {}", self.mastering_target_label()),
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
    fn all_recipe_browser(&mut self, ui: &mut egui::Ui, query: &str, visible: &mut Vec<(String, LibraryItem)>) {
        let mut mark = None;
        let mut trigger = None;
        for (label, recipes) in [
            ("master chains · one drop", &MasteringRecipe::MASTER[..]),
            ("bus chains · one drop", &MasteringRecipe::BUS[..]),
        ] {
            let matching: Vec<_> = recipes.iter().copied()
                .filter(|&recipe| self.recipe_library_matches(recipe, query))
                .collect();
            if matching.is_empty() { continue; }
            eg_group_row(ui, label, Some(matching.len()));
            for recipe in matching {
                if let Some(action) = self.recipe_browser_row(ui, query, recipe, &mut mark, visible) {
                    trigger = Some(action);
                }
            }
            ui.add_space(8.0);
        }
        if let Some(action) = mark { self.apply_mark(action); }
        if let Some(action) = trigger { self.apply_browser_trigger(action); }
    }

    fn mixing_browser(&mut self, ui: &mut egui::Ui, query: &str, visible: &mut Vec<(String, LibraryItem)>) {
        let mut mark: Option<MarkAction> = None;
        let mut trigger = None;
        eg_group_row(ui, "bus chains · one drop", Some(MasteringRecipe::BUS.len()));
        for recipe in MasteringRecipe::BUS {
            if let Some(t) = self.recipe_browser_row(ui, query, recipe, &mut mark, visible) {
                trigger = Some(t);
            }
        }
        ui.add_space(8.0);
        let measures: Vec<_> = BUILTIN_EFFECTS.into_iter()
            .filter(|kind| matches!(kind, BuiltinEffectKind::Spectrum | BuiltinEffectKind::Tuner))
            .collect();
        eg_group_row(ui, "measures · no sound change", Some(measures.len()));
        for kind in measures {
            if let Some(t) = self.effect_browser_row(ui, query, kind, "measures only", &mut mark, visible) {
                trigger = Some(t);
            }
        }
        ui.add_space(8.0);
        let processors: Vec<_> = BUILTIN_EFFECTS.into_iter()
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

    fn mastering_browser(&mut self, ui: &mut egui::Ui, query: &str, visible: &mut Vec<(String, LibraryItem)>) {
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
                let role = if matches!(kind, BuiltinEffectKind::Spectrum | BuiltinEffectKind::Tuner) {
                    "measures only"
                } else if kind == BuiltinEffectKind::Utility {
                    "channel utility"
                } else {
                    "processes sound"
                };
                if let Some(t) = self.effect_browser_row(ui, query, kind, role, &mut mark, visible) {
                    trigger = Some(t);
                }
            }
        }
        if self.mastering_section_visible(false) {
            ui.add_space(4.0);
            for (name, reason) in MasteringRecipe::WITHHELD {
                ui.label(egui::RichText::new(format!("{name} · withheld: {reason}"))
                    .font(eg_ui(10.0)).color(EG_ASH))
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
    fn library_mastering_keyboard(&mut self, ctx: &egui::Context) {
        if !matches!(self.browser_section, BrowserSection::All | BrowserSection::Effects | BrowserSection::Mixing | BrowserSection::Mastering) {
            return;
        }
        if self.mastering.pending.is_some() || self.mastering.variation_name.is_some() {
            return;
        }
        if ctx.wants_keyboard_input() && !ctx.memory(|memory| memory.has_focus(library_keyboard_id())) {
            return;
        }
        let selected = self.library_selected.clone();
        let Some(id) = selected else { return };
        let over_library = self.library.panel.contains(
            ctx.input(|input| input.pointer.hover_pos()).unwrap_or(Pos2::new(-1.0, -1.0)),
        );
        let enter = ctx.input(|input| {
            input.key_pressed(egui::Key::Enter)
                && (input.modifiers.command || over_library)
        });
        if !enter {
            return;
        }
        let action = if let Some(recipe) = id.strip_prefix("recipe:").and_then(|name| {
            MasteringRecipe::ALL
                .into_iter()
                .find(|recipe| recipe.def().name == name)
        }) {
            self.recipe_visible_in_library(recipe).then_some(RowTrigger::ApplyRecipe(recipe))
        } else {
            id.strip_prefix("fx:")
                .and_then(|label| BUILTIN_EFFECTS.iter().copied().find(|kind| kind.label() == label))
                .filter(|&kind| self.effect_visible_in_library(kind))
                .map(RowTrigger::ApplyEffect)
        };
        if let Some(action) = action {
            let consumed = ctx.input_mut(|input| {
                let modifiers = input.modifiers;
                input.consume_key(modifiers, egui::Key::Enter)
            });
            if consumed { self.apply_browser_trigger(action); }
        }
    }

}

#[cfg(test)]
mod mastering_ui_tests {
    use super::*;

    fn studio_with_master() -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("master ui", daw_core::Tempo::default());
        studio.selected_track = None;
        studio.master_focus = None;
        studio.history = ProjectHistory::new(&studio.project);
        studio
    }

    #[test]
    fn locked_library_explains_the_actual_reason_and_unlocks_after_the_take() {
        for tools in [false, true] {
            for readonly in [false, true] {
                let mut studio = studio_with_master();
                studio.select_master();
                studio.browser_section = BrowserSection::Mastering;
                studio.mastering.tools_tab = tools;
                let name = if tools { "EQ3" } else { "Clean Finish" };
                if readonly {
                    studio.read_only = Some("newer project".into());
                } else {
                    studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
                }
                let ctx = eg_test_context();
                let draw = |studio: &mut Studio, events| ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 680.0))),
                    events, ..Default::default()
                }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        studio.mastering_library_header(ui);
                        studio.mastering_browser(ui, "", &mut Vec::new());
                    });
                });
                let frame = draw(&mut studio, vec![]);
                let reason = studio.insert_lock_reason().unwrap();
                assert!(reason.contains(if readonly { "read-only" } else { "stop recording" }));
                let labels = frame.shapes.iter().filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some((t.galley.text(), t.pos + t.galley.size() * 0.5)),
                    _ => None,
                }).collect::<Vec<_>>();
                assert!(labels.iter().any(|(s, _)| *s == reason), "{labels:?}");
                let pos = labels.iter().find(|(s, _)| *s == name).unwrap().1;
                let help = || ctx.data(|d| d.get_temp::<HoverHelpPass>(hover_help_pass_id()))
                    .unwrap().explicit.unwrap().text.body;
                let _ = draw(&mut studio, vec![egui::Event::PointerMoved(pos)]);
                assert_eq!(help(), reason);
                let before = studio.project.clone();
                for pressed in [true, false, true, false] {
                    let _ = draw(&mut studio, vec![egui::Event::PointerButton {
                        pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
                    }]);
                }
                assert_eq!(studio.project, before);
                studio.midi_take = None;
                studio.read_only = None;
                let _ = draw(&mut studio, vec![]);
                let _ = draw(&mut studio, vec![egui::Event::PointerMoved(pos)]);
                assert!(help().contains("double-click"), "{}", help());
            }
        }
    }

    #[test]
    fn channel_move_uses_only_the_primary_release_point() {
        let ctx = eg_test_context();
        let gap = Rect::from_min_size(Pos2::new(30.0, 30.0), Vec2::splat(24.0));
        let inside = gap.center();
        let outside = Pos2::new(80.0, 80.0);
        let effect = TrackEffectRef::Builtin(42);
        let frame = |events| {
            let mut moved = None;
            let _ = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::splat(400.0))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    moved = channel_move_target(ui, gap, 7, None);
                });
            });
            moved
        };
        frame(vec![]);
        for (button, pos, later, accepted) in [
            (egui::PointerButton::Secondary, inside, inside, false),
            (egui::PointerButton::Primary, outside, inside, false),
            (egui::PointerButton::Primary, inside, outside, true),
        ] {
            egui::DragAndDrop::set_payload(&ctx, ChannelEffectDrag { track: 7, effect });
            let moved = frame(vec![
                egui::Event::PointerButton { pos, button, pressed: false, modifiers: Default::default() },
                egui::Event::PointerMoved(later),
            ]);
            assert_eq!(moved, accepted.then_some(effect));
        }
    }

    #[test]
    fn bus_label_follows_channel_moves_instead_of_storage_order() {
        let mut studio = studio_with_master();
        studio.project.tracks.push(Track::new(7, "Bus", TrackKind::Group));
        assert!(studio.apply_recipe_now(MasteringRecipe::ClearCentre, RecipeTarget::Track(7), false));
        let ids = studio.mastering.active.as_ref().unwrap().module_ids.clone();
        assert!(studio.move_channel_effect(7, TrackEffectRef::Builtin(ids[1]), Some(TrackEffectRef::Builtin(ids[0]))));
        assert_eq!(studio.recipe_signal_order(studio.mastering.active.as_ref().unwrap()), "UTILITY → EQ3");
    }

    #[test]
    fn implicit_bus_insert_never_targets_the_track_behind_master() {
        let mut studio = studio_with_master();
        studio.project.tracks.push(Track::new(7, "Bus", TrackKind::Group));
        studio.selected_track = Some(7);
        studio.select_master();
        studio.request_recipe(MasteringRecipe::DrumGlue, None);
        assert!(studio.project.tracks[0].effects.is_empty());
        assert!(studio.status.contains("select an audio"));
        studio.request_recipe(MasteringRecipe::DrumGlue, Some(RecipeTarget::Track(7)));
        assert!(!studio.project.tracks[0].effects.is_empty());
    }

    #[test]
    fn late_builtin_drop_rechecks_insert_lock_on_master_and_track() {
        for master in [true, false] {
            let mut studio = studio_with_master();
            studio.project.tracks.push(Track::new(7, "Bus", TrackKind::Group));
            studio.selected_track = Some(7);
            studio.master_focus = None;
            if master { studio.select_master(); }
            assert!(studio.can_add_effect());
            studio.read_only = Some("newer project".into());
            studio.add_builtin_effect_at(BuiltinEffectKind::Eq3, DeviceInsertPosition::Auto);
            assert!(studio.project.tracks[0].effects.is_empty() && studio.project.master.effects.is_empty());
            studio.read_only = None;
            studio.session_record_target = Some(SessionRecordTarget { track: 7, scene: 1, overdub: None, bars: None });
            studio.add_builtin_effect(BuiltinEffectKind::Eq3);
            assert!(studio.project.tracks[0].effects.is_empty() && studio.project.master.effects.is_empty());
            studio.session_record_target = None;
            studio.add_builtin_effect(BuiltinEffectKind::Eq3);
            assert_eq!(studio.project.tracks[0].effects.len() + studio.project.master.effects.len(), 1);
        }
    }

    #[test]
    fn clean_finish_cards_share_a_frame_and_keep_names_through_reorder_and_bypass() {
        let mut studio = studio_with_master();
        studio.request_recipe(MasteringRecipe::CleanFinish, None);
        studio.project.master.effects.swap(0, 1);
        studio.project.master.effects[0].enabled = false;
        assert_eq!(studio.recipe_signal_order(studio.mastering.active.as_ref().unwrap()),
            "COMP → EQ3 → LIMITER");
        let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
        let mut studio = studio_with_master();
        studio.project = daw_core::load_project_bytes(&bytes).unwrap().project;
        studio.select_master();
        assert!(studio.mastering.active.is_none());
        let before = studio.project.clone();
        let ctx = eg_test_context();
        let frame = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 500.0))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.draw_effect_chain(ui));
        });
        let mut titles = Vec::new();
        let mut names = 0;
        let mut cards = Vec::new();
        for s in &frame.shapes {
            match &s.shape {
                egui::Shape::Text(t) if ["COMP", "EQ3", "LIMITER"].contains(&t.galley.text()) =>
                    titles.push(t.galley.text()),
                egui::Shape::Text(t) if t.galley.text().starts_with("Clean Finish") => names += 1,
                egui::Shape::Rect(r) if r.fill == EG_CARBON && r.rect.width() > 200.0 => cards.push(r.rect),
                _ => {}
            }
        }
        assert_eq!(titles, ["COMP", "EQ3", "LIMITER"]);
        assert_eq!(names, 3);
        assert_eq!(cards.len(), 3, "{cards:?}");
        for rect in &cards {
            assert!((rect.width() - FX_CARD_WIDTH).abs() <= 1.0, "{cards:?}");
            assert!((rect.height() - FX_CARD_HEIGHT).abs() <= 1.0, "{cards:?}");
        }
        assert_eq!(studio.project, before);
    }

    #[test]
    fn drag_moves_one_master_device_without_swapping_or_losing_its_neighbours() {
        let mut chain = daw_core::mastering::recipe_effects(MasteringRecipe::CleanFinish);
        let original = chain.clone();
        let first = original[0].uid;
        assert!(move_master_insert(&mut chain, first, None));
        assert_eq!(chain, [original[1].clone(), original[2].clone(), original[0].clone()]);
        assert!(move_master_insert(&mut chain, first, Some(original[1].uid)));
        for (uid, gap) in [(0, None), (first, Some(0)), (first, Some(first)), (first, Some(original[1].uid))] {
            assert!(!move_master_insert(&mut chain, uid, gap));
        }
        assert_eq!(chain, original);
    }

    #[test]
    fn native_inserts_share_one_frame_even_for_wide_or_long_editors() {
        let mut studio = studio_with_master();
        studio.select_master();
        for kind in BUILTIN_EFFECTS {
            studio.project.master.effects = vec![BuiltinEffect::new(kind)];
            let ctx = eg_test_context();
            for _ in 0..2 {
                let frame = ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(420.0, 500.0))),
                    ..Default::default()
                }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| studio.draw_effect_chain(ui));
                });
                let card = frame.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.fill == EG_CARBON && r.rect.width() > 200.0 => Some(r.rect),
                    _ => None,
                }).unwrap_or_else(|| panic!("missing face for {kind:?}"));
                assert!((card.width() - FX_CARD_WIDTH).abs() <= 1.0, "{kind:?} {card:?}");
                assert!((card.height() - FX_CARD_HEIGHT).abs() <= 1.0, "{kind:?} {card:?}");
            }
        }
    }

    #[test]
    fn explicit_add_opens_master_and_crossing_an_arrangement_lane_keeps_it_open() {
        let ctx = eg_test_context();
        let mut studio = studio_with_master();
        studio.browser_section = BrowserSection::Mastering;
        studio.project.tracks.push(Track::new(4, "Drums", TrackKind::Audio));
        studio.selected_track = Some(4);
        let mut draw = |events| ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(230.0, 420.0))),
            events,
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                studio.mastering_browser(ui, "", &mut Vec::new());
            });
        });
        let frame = draw(vec![]);
        let pos = frame.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "add" => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        }).expect("visible add action");
        for pressed in [true, false] {
            let _ = draw(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert_eq!(studio.project.master.effects.len(), 3);
        assert!(studio.master_selected());
        assert!(!hover_channel_selection_allowed(&studio, &ctx));
        studio.master_focus = None;
        assert!(hover_channel_selection_allowed(&studio, &ctx));
        studio.request_recipe(MasteringRecipe::DrumGlue, Some(RecipeTarget::Track(4)));
        assert!(!hover_channel_selection_allowed(&studio, &ctx));
        studio.project.tracks[0].effects.clear();
        assert!(hover_channel_selection_allowed(&studio, &ctx));
    }

    #[test]
    fn small_master_dock_can_reach_devices_and_return_to_audition() {
        let mut studio = studio_with_master();
        studio.request_recipe(MasteringRecipe::CleanFinish, None);
        let ctx = eg_test_context();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let frame = |studio: &mut Studio| ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1060.0, 245.0))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.master_channel_panel(ui));
        });
        let _ = frame(&mut studio);
        for (devices, expected) in [(true, "EQ3"), (false, "MASTER")] {
            studio.mastering.jump_to_devices = Some(devices);
            let _ = frame(&mut studio);
            let _ = frame(&mut studio);
            let visible = frame(&mut studio).shapes.into_iter().any(|s| {
                matches!(&s.shape, egui::Shape::Text(t)
                    if t.galley.text() == expected && s.clip_rect.contains(t.pos + t.galley.size() * 0.5))
            });
            assert!(visible, "cannot navigate to {expected} in a short dock");
        }
    }

    #[test]
    fn clean_finish_stages_are_distinct_without_labels_and_sleep_at_rest() {
        use std::time::{Duration, Instant};
        let ctx = eg_test_context();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut drawings = Vec::new();
        for effect in daw_core::mastering::recipe_effects(MasteringRecipe::CleanFinish) {
            let mut total = Duration::ZERO;
            for pass in 0..64 {
                let frame = ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(312.0, 150.0))),
                    ..Default::default()
                }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let rect = fx_stage(ui);
                        let start = Instant::now();
                        paint_fx_stage(ui, rect, &effect);
                        if pass >= 4 { total += start.elapsed(); }
                    });
                });
                if pass == 63 {
                    assert_eq!(frame.viewport_output[&egui::ViewportId::ROOT].repaint_delay, Duration::MAX);
                    assert!(frame.shapes.iter().all(|s| !matches!(s.shape, egui::Shape::Text(_))));
                    assert!(!drawings.contains(&frame.shapes));
                    drawings.push(frame.shapes);
                }
            }
            eprintln!("Clean Finish {:?} stage paint {:?}", effect.kind, total / 60);
            assert!(total / 60 < Duration::from_millis(1));
        }
    }

    #[test]
    fn master_actions_are_not_duplicated_and_bus_keeps_undo() {
        fn labels(studio: &mut Studio, target: RecipeTarget) -> Vec<String> {
            let ctx = eg_test_context();
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 1000.0))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if target.is_master() { studio.mastering_master_tools(ui); }
                    studio.mastering_recipe_panel(ui, target);
                });
            });
            output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            }).collect()
        }
        let mut studio = studio_with_master();
        for active in [false, true] {
            if active { studio.request_recipe(MasteringRecipe::CleanFinish, None); }
            let text = labels(&mut studio, RecipeTarget::Master);
            assert_eq!(text.iter().filter(|label| *label == "save chain…").count(), 1, "{text:?}");
            assert_eq!(text.iter().filter(|label| *label == "undo").count(), 1, "{text:?}");
        }
        studio.project.tracks.push(Track::new(7, "Bus", TrackKind::Group));
        assert!(studio.apply_recipe_now(MasteringRecipe::DrumGlue, RecipeTarget::Track(7), false));
        let text = labels(&mut studio, RecipeTarget::Track(7));
        assert_eq!(text.iter().filter(|label| *label == "undo").count(), 1, "{text:?}");
    }

    #[test]
    fn empty_master_applies_clean_finish_and_keeps_one_undo_step() {
        let mut studio = studio_with_master();
        studio.request_recipe(MasteringRecipe::CleanFinish, None);
        assert_eq!(studio.project.master.effects.len(), 3);
        assert!(studio.master_selected());
        assert_eq!(studio.detail, Detail::Channel);
        assert!(studio.mastering.active.is_some());
        assert!(studio.fx_rebuild_pending);
        let applied = studio.project.clone();
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        studio.history_step(false);
        assert_ne!(studio.project, applied);
        assert!(studio.project.master.effects.is_empty(), "one undo removes all inserted modules");
        studio.history_step(true);
        assert_eq!(studio.project.master.effects.len(), 3, "redo restores the chain");
        assert_eq!(
            studio.project.master.effects.iter().map(|effect| effect.kind).collect::<Vec<_>>(),
            applied.master.effects.iter().map(|effect| effect.kind).collect::<Vec<_>>()
        );
    }

    #[test]
    fn recipe_controls_write_through_to_real_parameters_and_survive_reorder() {
        let mut studio = studio_with_master();
        studio.request_recipe(MasteringRecipe::CleanFinish, None);
        let active = studio.mastering.active.clone().unwrap();
        studio.set_active_recipe_control(&active, 0, 3.0);
        let eq = studio.project.master.effects.iter().find(|e| e.kind == BuiltinEffectKind::Eq3).unwrap();
        assert_eq!(eq.gains_db[2], 3.0);
        assert_eq!(eq.gains_db[0], -1.5);
        // Insert an extra device before the recipe modules; the control still
        // addresses the mapped device by uid, not by absolute chain position.
        studio.project.master.effects.insert(0, BuiltinEffect::new(BuiltinEffectKind::Delay));
        let ordered = studio.active_recipe_effects(&active).unwrap();
        assert_eq!(daw_core::read_recipe_control(&ordered, active.recipe, 0).unwrap(), 3.0);
        studio.set_active_recipe_control(&active, 1, 100.0);
        let comp = studio.project.master.effects.iter().find(|e| e.kind == BuiltinEffectKind::Compressor).unwrap();
        assert_eq!(comp.ratio, 4.0);
    }

    #[test]
    fn recipe_controls_do_not_modify_the_project_during_capture() {
        for kind in ["audio", "midi", "session"] {
            let mut studio = studio_with_master();
            studio.request_recipe(MasteringRecipe::CleanFinish, None);
            let active = studio.mastering.active.clone().unwrap();
            studio.dirty = false;
            if kind == "audio" {
                studio.recorder = Some(ActiveRecording {
                    input_stream: None,
                    #[cfg(feature = "native-pipewire")]
                    native: None,
                    tap: None,
                    timing: None,
                    stop: Arc::new(AtomicBool::new(false)),
                    worker: None,
                    dropped: Arc::new(AtomicU64::new(0)),
                    path: PathBuf::new(),
                    track_id: 1,
                    start_frame: 0,
                    arm_frame: 0,
                    armed_ns: 0,
                    clock: Arc::new(CaptureClock::default()),
                    output_delay_frames: 0,
                    calibration: None,
                    preview: Arc::new(CapturePreview::new()),
                    alignment: RecordingAlignment::default(),
                    progress_frames: 0,
                    progress_at: Instant::now(),
                    passes: None,
                });
            } else if kind == "midi" {
                studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
            } else {
                let (control, _) = daw_engine::create_engine(studio.compiled_graph().unwrap());
                studio.session_performance = Some(SessionPerformanceCapture {
                    ticket: 1,
                    telemetry: Arc::clone(control.telemetry()),
                    graph_swaps: 0,
                    awaiting_fresh_graph: false,
                    interrupted_end: None,
                    tracks: Vec::new(),
                    mix: None,
                    ending: false,
                    return_to_arrangement: false,
                    failure: None,
                });
            }
            let before = studio.project.clone();
            studio.set_active_recipe_control(&active, 0, 3.0);
            assert!(studio.project == before, "{kind} capture changed the project");
            assert!(!studio.dirty, "{kind} capture marked the project dirty");
        }
    }

    #[test]
    fn fresh_audio_driver_resends_unchanged_audition_state() {
        let mut studio = studio_with_master();
        studio.mastering.before = true;
        studio.mastering.mono = true;
        let key = (true, 0.0_f32.to_bits(), true);
        studio.mastering.sent_monitor = Some(key);
        let graph = studio.compiled_graph().unwrap();
        let config = DriverConfig { promote_realtime: false, ..DriverConfig::default() };
        let driver = studio.open_playback_route(graph, &config).expect("private null ALSA route");
        studio.driver = Some(driver);
        assert_eq!(studio.mastering.sent_monitor, None, "a new engine needs a fresh command");
        studio.push_master_monitor();
        assert_eq!(studio.mastering.sent_monitor, Some(key));
    }

    #[test]
    fn acquiring_fresh_and_parked_drivers_seeds_monitor_before_start() {
        let mut studio = studio_with_master();
        studio.mastering.before = true;
        studio.mastering.mono = true;
        let config = DriverConfig { promote_realtime: false, ..DriverConfig::default() };
        let graph = studio.compiled_graph().unwrap();
        let first = studio.acquire_driver(graph, &config).expect("private null ALSA route");
        assert_eq!(studio.mastering.sent_monitor, Some((true, 0.0_f32.to_bits(), true)));
        let telemetry = Arc::clone(first.telemetry());
        studio.driver = Some(first);
        studio.park_driver();
        studio.mastering.before = false;
        studio.mastering.mono = false;
        let graph = studio.compiled_graph().unwrap();
        let second = studio.acquire_driver(graph, &config).expect("reuse parked route");
        assert!(Arc::ptr_eq(&telemetry, second.telemetry()), "the parked driver was not reused");
        assert_eq!(studio.mastering.sent_monitor, Some((false, 0.0_f32.to_bits(), false)));
    }

    #[test]
    fn existing_chain_opens_preview_instead_of_silently_appending() {
        let mut studio = studio_with_master();
        studio.project.master.effects.push(BuiltinEffect::new(BuiltinEffectKind::Limiter));
        let before = studio.project.clone();
        studio.request_recipe(MasteringRecipe::Punch, None);
        assert_eq!(studio.project, before, "existing chain waits for the preview choice");
        assert!(matches!(studio.mastering.pending, Some(PendingMasteringApply::Recipe { .. })));
        // explicit replace works only when confirmed through apply path
        assert!(studio.apply_recipe_now(MasteringRecipe::Punch, RecipeTarget::Master, true));
        assert_eq!(studio.project.master.effects.len(), 2);
        assert_eq!(studio.project.master.effects[0].kind, BuiltinEffectKind::Glue);
    }

    #[test]
    fn capture_guard_refuses_chain_insertion() {
        let mut studio = studio_with_master();
        let (control, _) = daw_engine::create_engine(studio.compiled_graph().unwrap());
        studio.session_performance = Some(SessionPerformanceCapture {
            ticket: 1,
            telemetry: Arc::clone(control.telemetry()),
            graph_swaps: 0,
            awaiting_fresh_graph: false,
            interrupted_end: None,
            tracks: Vec::new(),
            mix: None,
            ending: false,
            return_to_arrangement: false,
            failure: None,
        });
        let before = studio.project.clone();
        studio.request_recipe(MasteringRecipe::CleanFinish, None);
        assert_eq!(studio.project, before);
        assert!(studio.project.master.effects.is_empty());
        assert!(!studio.apply_recipe_now(
            MasteringRecipe::CleanFinish,
            RecipeTarget::Master,
            false,
        ));
        assert_eq!(studio.project, before);
    }

    #[test]
    fn saved_master_variation_loads_with_limiter_replace_and_keeps_old_modules() {
        let mut punch = studio_with_master();
        punch.request_recipe(MasteringRecipe::Punch, None);
        let preset = daw_core::master_chain_preset(&punch.project.master.effects, "punch variation").unwrap();
        let mut studio = studio_with_master();
        studio.request_recipe(MasteringRecipe::CleanFinish, None);
        studio.request_master_variation(preset.clone(), "id".into(), None);
        assert!(matches!(studio.mastering.pending, Some(PendingMasteringApply::Variation { .. })));
        assert!(studio.apply_variation_now(&preset, true));
        // Eq3 + Compressor kept, old limiter replaced, Glue + Limiter added.
        assert_eq!(
            studio.project.master.effects.iter().map(|effect| effect.kind).collect::<Vec<_>>(),
            vec![
                BuiltinEffectKind::Eq3,
                BuiltinEffectKind::Compressor,
                BuiltinEffectKind::Glue,
                BuiltinEffectKind::Limiter,
            ]
        );
    }

    #[test]
    fn full_chain_recipe_reports_unsafe_replacement_identity() {
        let mut studio = studio_with_master();
        let mut eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        let mut limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        eq.uid = 42;
        limiter.uid = 42;
        studio.project.master.effects = vec![eq, limiter];
        for _ in 0..5 {
            studio.project.master.effects.push(BuiltinEffect::new(BuiltinEffectKind::Delay));
        }
        let before = studio.project.clone();
        studio.request_recipe(MasteringRecipe::Punch, None);
        assert!(studio.error.as_deref().unwrap_or_default().contains("missing or duplicate device ID"));
        assert!(studio.mastering.pending.is_none());
        assert_eq!(studio.project, before);

        studio.mastering.pending = Some(PendingMasteringApply::Recipe {
            recipe: MasteringRecipe::Punch,
            target: RecipeTarget::Master,
        });
        let ctx = eg_test_context();
        let _ = ctx.run(egui::RawInput::default(), |ctx| studio.mastering_preview_window(ctx));
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 1000.0))),
            ..Default::default()
        }, |ctx| studio.mastering_preview_window(ctx));
        let text = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text()), _ => None,
        }).collect::<Vec<_>>().join(" ");
        assert!(text.contains("missing or duplicate device ID"), "preview: {text}");
        assert!(!text.contains("replace limiter + apply"));
        assert_eq!(studio.project, before);
    }

    #[test]
    fn preview_shows_identity_error_for_recipe_and_variation() {
        let mut source = studio_with_master();
        source.request_recipe(MasteringRecipe::Punch, None);
        let preset = daw_core::master_chain_preset(&source.project.master.effects, "punch").unwrap();
        let mut studio = studio_with_master();
        let mut eq = BuiltinEffect::new(BuiltinEffectKind::Eq3);
        let mut limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        eq.uid = 42;
        limiter.uid = 42;
        studio.project.master.effects = vec![eq, limiter];
        let before = studio.project.clone();
        for pending in [
            PendingMasteringApply::Recipe { recipe: MasteringRecipe::Punch, target: RecipeTarget::Master },
            PendingMasteringApply::Variation { preset: Box::new(preset.clone()), name: "punch".into() },
        ] {
            studio.mastering.pending = Some(pending);
            let ctx = eg_test_context();
            let _ = ctx.run(egui::RawInput::default(), |ctx| studio.mastering_preview_window(ctx));
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 1000.0))),
                ..Default::default()
            }, |ctx| studio.mastering_preview_window(ctx));
            let text = output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text()), _ => None,
            }).collect::<Vec<_>>().join(" ");
            assert!(text.contains("missing or duplicate device ID"), "preview: {text}");
            assert!(!text.contains("replace limiter + apply"), "unsafe action must not appear");
            assert_eq!(studio.project, before);
        }
    }

    fn browser_texts(studio: &mut Studio, ctx: &egui::Context) -> Vec<String> {
        studio.browser_ready = true;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 3200.0))),
                ..Default::default()
            },
            |ctx| studio.studio_browser(ctx),
        );
        output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text().replace('\u{2009}', "")),
            _ => None,
        }).collect()
    }

    #[test]
    fn locked_effect_rows_stop_advertising_drag_until_capture_ends() {
        for section in [BrowserSection::All, BrowserSection::Effects] {
            let mut studio = studio_with_master();
            studio.browser_section = section;
            studio.search = "EQ3".into();
            let ctx = eg_test_context();
            studio.session_record_target = Some(SessionRecordTarget { track: 7, scene: 1, overdub: None, bars: None });
            let labels = browser_texts(&mut studio, &ctx);
            assert!(labels.iter().any(|label| label == "LOCKED"), "{labels:?}");
            studio.session_record_target = None;
            let labels = browser_texts(&mut studio, &ctx);
            assert!(labels.iter().any(|label| label == "EQ3"), "{labels:?}");
            assert!(!labels.iter().any(|label| label == "LOCKED"), "{labels:?}");
        }
    }

    #[test]
    fn all_recipe_rows_match_master_and_bus_queries() {
        for (query, expected, absent) in [
            ("clean finish", "Clean Finish", "Drum Glue"),
            ("drum glue", "Drum Glue", "Clean Finish"),
        ] {
            let mut studio = studio_with_master();
            let ctx = eg_test_context();
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 1000.0))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.all_recipe_browser(ui, query, &mut Vec::new()));
            });
            let text = output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            }).collect::<Vec<_>>().join(" ");
            assert!(text.contains(expected), "query {query}: {text}");
            assert!(!text.contains(absent), "query {query}: {text}");
        }
    }

    #[test]
    fn all_library_search_finds_and_activates_master_and_bus_recipes() {
        for (query, name, bus) in [("clean finish", "Clean Finish", false), ("drum glue", "Drum Glue", true)] {
            let mut studio = studio_with_master();
            if bus {
                studio.project.tracks.push(Track::new(7, "Drums", TrackKind::Group));
                studio.selected_track = Some(7);
                studio.master_focus = None;
            } else {
                studio.select_master();
            }
            studio.browser_section = BrowserSection::All;
            studio.search = query.into();
            let ctx = eg_test_context();
            let labels = browser_texts(&mut studio, &ctx);
            assert!(labels.iter().any(|label| label.contains(name)), "All search {query}: {labels:?}");
            studio.library_selected = Some(format!("recipe:{name}"));
            assert!(studio.library.visible.iter().any(|(id, _)| Some(id) == studio.library_selected.as_ref()));
            ctx.memory_mut(|memory| memory.request_focus(library_keyboard_id()));
            let _ = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 3200.0))),
                events: vec![egui::Event::Key {
                    key: egui::Key::Enter, physical_key: None, pressed: true,
                    repeat: false, modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            }, |ctx| studio.studio_browser(ctx));
            let effects = if bus { &studio.project.tracks[0].effects } else { &studio.project.master.effects };
            assert!(!effects.is_empty(), "All search did not activate {name}");
        }
    }

    #[test]
    fn focused_library_enter_does_not_activate_a_row_filtered_since_last_draw() {
        for id in ["recipe:Clean Finish", "fx:EQ3"] {
            let mut studio = studio_with_master();
            studio.select_master();
            studio.browser_section = BrowserSection::All;
            let ctx = eg_test_context();
            let _ = browser_texts(&mut studio, &ctx);
            assert!(studio.library.visible.iter().any(|(visible, _)| visible == id), "row {id} missing");
            studio.library_selected = Some(id.into());
            studio.search = "no matching item at all".into();
            ctx.memory_mut(|memory| memory.request_focus(library_keyboard_id()));
            let before = studio.project.clone();
            let _ = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 3200.0))),
                events: vec![egui::Event::Key {
                    key: egui::Key::Enter, physical_key: None, pressed: true,
                    repeat: false, modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            }, |ctx| studio.studio_browser(ctx));
            assert_eq!(studio.project, before, "stale focused row {id} inserted");
        }
    }

    #[test]
    fn hidden_recipe_and_effect_rows_cannot_be_inserted_by_keyboard() {
        fn enter(studio: &mut Studio) {
            let ctx = eg_test_context();
            let _ = ctx.run(egui::RawInput {
                modifiers: egui::Modifiers::COMMAND,
                events: vec![egui::Event::Key {
                    key: egui::Key::Enter, physical_key: None, pressed: true,
                    repeat: false, modifiers: egui::Modifiers::COMMAND,
                }],
                ..Default::default()
            }, |ctx| studio.library_mastering_keyboard(ctx));
        }
        for id in ["recipe:Clean Finish", "fx:EQ3"] {
            for filter in ["search", "favourite", "colour", "category"] {
                let mut studio = studio_with_master();
                studio.select_master();
                studio.browser_section = BrowserSection::Mastering;
                studio.library_selected = Some(id.into());
                match filter {
                    "search" => studio.search = "no matching item at all".into(),
                    "favourite" => studio.library.filter.favourites = true,
                    "colour" => studio.library.filter.colour = Some(2),
                    _ if id.starts_with("recipe:") => studio.browser_section = BrowserSection::Mixing,
                    _ => studio.browser_section = BrowserSection::Instruments,
                }
                let before = studio.project.clone();
                enter(&mut studio);
                assert_eq!(studio.project, before, "hidden {id} inserted through {filter}");
            }
        }
        for id in ["recipe:Clean Finish", "fx:EQ3"] {
            let mut studio = studio_with_master();
            studio.select_master();
            studio.browser_section = BrowserSection::Mastering;
            studio.library_selected = Some(id.into());
            studio.mastering.tools_tab = id.starts_with("recipe:");
            let before = studio.project.clone();
            enter(&mut studio);
            assert_eq!(studio.project, before, "hidden {id} inserted from another tab");
            studio.mastering.tools_tab = !studio.mastering.tools_tab;
            enter(&mut studio);
            assert!(!studio.project.master.effects.is_empty(), "visible {id} did not insert");
        }
    }

    #[test]
    fn library_enter_inserts_without_launching_a_session_clip() {
        for id in ["recipe:Clean Finish", "fx:EQ3"] {
            for command in [false, true] {
                let mut studio = studio_with_master();
                let mut track = Track::new(7, "Session", TrackKind::Midi);
                track.session_slots.insert(1, Clip {
                    id: 100,
                    start: MusicalTime::ZERO,
                    duration: MusicalTime::from_ticks(PPQ),
                    kind: ClipKind::Midi(MidiClip::default()),
                    scale_override: None, groove: None, color: None,
                    envelopes: Vec::new(), session_capture: None, take_id: None,
                });
                studio.project.tracks.push(track);
                studio.select_master();
                studio.view = View::Session;
                studio.session_slot = Some((7, 1));
                studio.browser_section = BrowserSection::All;
                let ctx = eg_test_context();
                let _ = browser_texts(&mut studio, &ctx);
                studio.library_selected = Some(id.into());
                ctx.memory_mut(|memory| {
                    memory.surrender_focus(library_keyboard_id());
                    memory.surrender_focus(egui::Id::new("source_search"));
                });
                let modifiers = if command { egui::Modifiers::COMMAND } else { egui::Modifiers::NONE };
                let mut events = Vec::new();
                if !command { events.push(egui::Event::PointerMoved(studio.library.panel.center())); }
                events.push(egui::Event::Key {
                    key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers,
                });
                let _ = ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 3200.0))),
                    modifiers, events, ..Default::default()
                }, |ctx| {
                    studio.studio_browser(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| studio.session_keys(ui));
                });
                assert!(!studio.project.master.effects.is_empty(), "{id} did not insert");
                assert!(studio.session_active.is_empty(), "{id}, command {command}: Session also launched");
            }
        }
    }

    #[test]
    fn mixing_and_mastering_browser_is_searchable_and_keyboard_can_insert() {
        let ctx = eg_test_context();
        let mut studio = studio_with_master();
        studio.browser_section = BrowserSection::Mastering;
        let labels = browser_texts(&mut studio, &ctx);
        let text = labels.join(" | ").to_lowercase();
        for name in ["clean finish", "punch", "acoustic", "warm finish", "bass control", "smooth top", "stereo check"] {
            assert!(text.contains(name), "mastering library missed {name}: {text}");
        }
        assert!(text.contains("peak guard") && text.contains("withheld"), "withheld note missing: {text}");
        assert!(!text.contains("spectrum"), "tool on the chains tab: {text}");
        studio.mastering.tools_tab = true;
        let text = browser_texts(&mut studio, &ctx).join(" | ").to_lowercase();
        assert!(text.contains("spectrum") && !text.contains("clean finish"), "{text}");
        assert!(text.contains("measure") && text.contains("process"), "role legend missing: {text}");
        studio.mastering.tools_tab = false;

        studio.browser_section = BrowserSection::Mixing;
        let labels = browser_texts(&mut studio, &ctx);
        let text = labels.join(" | ").to_lowercase();
        for name in ["drum glue", "even level", "clear centre", "spectrum", "tuner", "limiter"] {
            assert!(text.contains(name), "mixing library missed {name}: {text}");
        }
        assert!(text.contains("measures") && text.contains("processes sound"), "mixing roles missing: {text}");

        // Search narrows recipes in Mastering.
        studio.browser_section = BrowserSection::Mastering;
        studio.search = "acoustic".into();
        let labels = browser_texts(&mut studio, &ctx);
        let text = labels.join(" | ").to_lowercase();
        assert!(text.contains("acoustic"), "{text}");
        assert!(!text.contains("clean finish"), "search should hide non-matching chains: {text}");
        studio.search.clear();

        // Ctrl+Enter inserts the selected row anywhere; plain Enter in Session
        // is reserved when the pointer is not over the Library.
        studio.library_selected = Some("recipe:Acoustic".into());
        studio.view = View::Session;
        ctx.memory_mut(|memory| memory.surrender_focus(egui::Id::new("source_search")));
        let before = studio.project.clone();
        let plain = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 3200.0))),
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        }, |ctx| studio.library_mastering_keyboard(ctx));
        drop(plain);
        assert_eq!(studio.project, before, "plain Enter away from library is left to Session");
        let ctrl = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 3200.0))),
            modifiers: egui::Modifiers::COMMAND,
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        }, |ctx| studio.library_mastering_keyboard(ctx));
        drop(ctrl);
        assert_eq!(
            studio.project.master.effects.iter().map(|effect| effect.kind).collect::<Vec<_>>(),
            vec![BuiltinEffectKind::Eq3, BuiltinEffectKind::Compressor, BuiltinEffectKind::Limiter],
        );
        assert!(studio.mastering.active.is_some());
    }

    #[test]
    fn undo_restores_replaced_limiter_automation_mapping_and_redo_restores_recipe_and_reopen() {
        let mut studio = studio_with_master();
        let mut old_limiter = BuiltinEffect::new(BuiltinEffectKind::Limiter);
        old_limiter.beat.ceiling_db = -3.0;
        let old_uid = old_limiter.uid;
        studio.project.master.effects.push(old_limiter);
        let mut lane = AutomationLane::new(AutomationTarget::MasterDevice {
            device_uid: old_uid,
            param: 38,
        });
        lane.set_point(MusicalTime::ZERO, 0.6);
        studio.project.master.automation.push(lane);
        studio.project.midi_mappings.push(daw_core::midi_map::MidiMapping {
            port: "Private Test Port".into(),
            channel: Some(1),
            control: daw_core::midi_map::MidiControl::Cc(21),
            mode: daw_core::midi_map::MidiLearnMode::Absolute,
            min: 0.0,
            max: 1.0,
            takeover: daw_core::midi_map::MidiTakeover::default(),
            target: daw_core::midi_map::MidiTarget::Param(
                AutomationTarget::MasterDevice { device_uid: old_uid, param: 38 },
            ),
        });
        let envelope = daw_core::model::ClipEnvelope {
            lane: AutomationLane::new(AutomationTarget::MasterDevice { device_uid: old_uid, param: 38 }),
            loop_ticks: None,
        };
        let clip = daw_core::Clip {
            id: 100,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(daw_core::PPQ),
            kind: daw_core::ClipKind::Audio(daw_core::AudioClip::new("take.wav".into())),
            scale_override: None,
            groove: None,
            color: None,
            envelopes: vec![envelope],
            session_capture: None,
            take_id: None,
        };
        let mut track = Track::new(7, "Session automation", TrackKind::Audio);
        track.session_slots.insert(1, clip.clone());
        track.take_lanes.push(daw_core::model::TakeLane {
            id: 101, take: daw_core::Clip { id: 102, ..clip }, partial: false,
        });
        studio.project.tracks.push(track);
        studio.project.clone().prepare_session().expect("valid session and audio take");
        studio.history = ProjectHistory::new(&studio.project);
        let before = studio.project.clone();
        studio.request_recipe(MasteringRecipe::CleanFinish, None);
        // Existing limiter forces the review dialog, no mutation yet.
        assert_eq!(studio.project, before);
        assert!(studio.apply_recipe_now(MasteringRecipe::CleanFinish, RecipeTarget::Master, true));
        let after = studio.project.clone();
        assert_eq!(after.master.effects.len(), 3);
        assert_eq!(after.master.automation.len(), 1);
        assert_eq!(after.midi_mappings.len(), 1);
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        studio.history_step(false);
        assert_eq!(
            studio.project, before,
            "one undo restores device, automation and mapping"
        );
        studio.history_step(true);
        assert_eq!(studio.project, after, "redo restores the recipe chain");
        // Save/reopen preserves every inserted module and dead automation.
        let json =
            String::from_utf8(daw_core::project_to_json(&studio.project, false).unwrap()).unwrap();
        let reopened: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(reopened.master, studio.project.master);
        assert_eq!(reopened.midi_mappings, studio.project.midi_mappings);
    }

    #[test]
    fn drop_apply_routes_bus_recipes_to_track_and_master_recipes_to_master_only() {
        let mut studio = studio_with_master();
        let track = Track::new(1, "Drums", TrackKind::Group);
        studio.project.tracks.push(track);
        studio.apply_library_drop(
            Some(1),
            LibraryItem::MasteringRecipe(MasteringRecipe::DrumGlue),
        );
        assert_eq!(studio.project.tracks[0].effects.len(), 1);
        assert_eq!(
            studio.project.tracks[0].effects[0].kind,
            BuiltinEffectKind::Glue
        );
        assert!(studio.project.master.effects.is_empty());
        let before = studio.project.clone();
        studio.request_recipe(MasteringRecipe::CleanFinish, Some(RecipeTarget::Track(1)));
        assert_eq!(
            studio.project, before,
            "a master chain dropped on a track is refused"
        );
        studio.apply_master_drop(LibraryItem::MasteringRecipe(MasteringRecipe::CleanFinish));
        assert_eq!(studio.project.master.effects.len(), 3);
        // Gap drops exclude recipe rows (see library_effect_drop_on); the
        // enclosing destination handles them.
    }

    #[test]
    fn library_drop_acceptance_matches_recipe_destinations() {
        use daw_core::recipe_effects;
        let master = LibraryItem::MasteringRecipe(MasteringRecipe::CleanFinish);
        let bus = LibraryItem::MasteringRecipe(MasteringRecipe::DrumGlue);
        assert!(library_item_accepts(&master, Some(TrackKind::Master)));
        for kind in [
            TrackKind::Audio,
            TrackKind::Midi,
            TrackKind::Group,
            TrackKind::Return,
        ] {
            assert!(!library_item_accepts(&master, Some(kind)));
        }
        for kind in [TrackKind::Audio, TrackKind::Midi, TrackKind::Group] {
            assert!(library_item_accepts(&bus, Some(kind)));
        }
        assert!(!library_item_accepts(&bus, Some(TrackKind::Master)));
        assert!(!library_item_accepts(&bus, None));
        let labels = format!("{} {}", master.label(), bus.label());
        assert!(labels.contains("Clean Finish") && labels.contains("master"));
        assert!(labels.contains("Drum Glue") && labels.contains("bus"));
        let _ = recipe_effects(MasteringRecipe::CleanFinish);
    }

    #[test]
    fn mastered_export_matches_playback_and_the_final_file_is_measured_after_resampling_dither() {
        let mut studio = studio_with_master();
        let mut track = Track::new(1, "Synth", TrackKind::Midi);
        track.volume = 0.8;
        track.clips.push(Clip {
            id: 10,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 60,
                start: MusicalTime::ZERO,
                duration: MusicalTime::from_ticks(2 * PPQ),
                velocity: 110,
                muted: false,
            }])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(track);
        studio.request_recipe(MasteringRecipe::CleanFinish, None);
        assert_eq!(studio.project.master.effects.len(), 3);
        studio.fx_rebuild_pending = false;
        let frames = studio.tick_to_frame(4 * PPQ);
        let schedule = studio.compiled_arrangement_schedule();
        let directory = std::env::temp_dir().join(format!("rusty-ux18-05-export-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let wav = directory.join("mastered.wav");
        let graph = studio.compiled_graph_with_live(false).unwrap();
        render_mix_to_wav(graph, &schedule, frames, &wav, 48_000).unwrap();
        let exported: Vec<f32> = hound::WavReader::open(&wav)
            .unwrap()
            .into_samples::<f32>()
            .map(Result::unwrap)
            .collect();
        let peak = exported.iter().fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!(peak > 0.01, "mastered mix is audible: {peak}");
        let ceiling = 10_f32.powf(-1.0 / 20.0);
        assert!(peak <= ceiling + 1.5e-3, "sample peak respects the recipe ceiling: {peak}");

        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller
            .immediate(EngineCommand::SetGain { node: METRONOME_ID, gain: 0.0 })
            .unwrap();
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut played = Vec::new();
        let mut buffer = vec![0.0_f32; 257 * 2];
        while played.len() < exported.len() {
            engine.process_interleaved(&mut buffer, 2);
            played.extend_from_slice(&buffer);
        }
        played.truncate(exported.len());
        assert_eq!(exported, played, "recipe export matches live playback sample for sample");

        // Export the rendered master file at 96 kHz with TPDF dither and 24-bit
        // PCM: the final measurement decodes the actual encoded file.
        let encoded = directory.join("mastered-96k.wav");
        let options = ExportOptions {
            format: ExportFormat::Wav24,
            rate: Some(96_000),
            dither: DitherMode::Tpdf,
            normalize: ExportNormalize::Off,
            ..ExportOptions::default()
        };
        let measured = write_export_pcm(
            &wav,
            &encoded,
            frames,
            96_000,
            &options,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        assert!(measured.peak > 0.01 && measured.peak.is_finite(), "final file peak {measured:?}");
        assert!(measured.lufs.is_some(), "final file loudness measured: {measured:?}");
        // Normalization is an explicit choice after the mastered chain; the
        // peak-normalized file is measured from its own decoded output.
        let normalized = directory.join("mastered-normalized.wav");
        let mut normalized_options = options;
        normalized_options.normalize = ExportNormalize::Peak;
        normalized_options.dither = DitherMode::Truncation;
        let normalized_measure = write_export_pcm(
            &wav,
            &normalized,
            frames,
            96_000,
            &normalized_options,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        assert!(normalized_measure.peak >= measured.peak, "normalization can raise the file: {normalized_measure:?} vs {measured:?}");
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn master_latency_matches_engine_rack_and_sets_meter_readout() {
        let mut studio = studio_with_master();
        let kinds = [BuiltinEffectKind::Limiter, BuiltinEffectKind::Saturator];
        let effects: Vec<_> = kinds.iter().map(|kind| BuiltinEffect::new(*kind)).collect();
        let latency = chain_latency_frames(&effects, 48_000);
        let rack = daw_engine::effects::EffectRack::prepare(&effects, 48_000);
        assert_eq!(latency, rack.latency_samples());
        assert!(latency > 0);
        studio.request_recipe(MasteringRecipe::CleanFinish, None);
        assert!(chain_latency_frames(&studio.project.master.effects, 48_000) > 0);
    }

    #[test]
    fn replacement_is_offered_when_only_the_replaced_chain_fits() {
        let mut studio = studio_with_master();
        for kind in [
            BuiltinEffectKind::Eq3,
            BuiltinEffectKind::Compressor,
            BuiltinEffectKind::Utility,
            BuiltinEffectKind::Eq3,
            BuiltinEffectKind::Compressor,
            BuiltinEffectKind::Limiter,
        ] {
            studio.project.master.effects.push(BuiltinEffect::new(kind));
        }
        let before = studio.project.clone();
        assert!(
            daw_core::plan_recipe(
                &studio.project,
                RecipeTarget::Master,
                MasteringRecipe::CleanFinish,
                false
            )
            .is_err()
        );
        let replacement = daw_core::plan_recipe(
            &studio.project,
            RecipeTarget::Master,
            MasteringRecipe::CleanFinish,
            true,
        )
        .unwrap();
        assert_eq!(replacement.final_order.len(), 8);
        studio.request_recipe(MasteringRecipe::CleanFinish, None);
        assert_eq!(studio.project, before);
        assert!(
            studio.mastering.pending.is_some(),
            "offer the valid replacement"
        );
    }

    #[test]
    fn bus_recipe_previews_existing_plugin_order_before_applying() {
        let mut studio = studio_with_master();
        let mut track = Track::new(1, "Bus", TrackKind::Audio);
        track.live_inserts.push(daw_core::ClapLiveInsert {
            uid: 42,
            bundle: "/tmp/TestEffect.clap".into(),
            class_id: "test".into(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        });
        track.racks.push(daw_core::device_rack::DeviceRack {
            uid: 43,
            kind: daw_core::device_rack::RackKind::Audio,
            selector: 0,
            chains: vec![daw_core::device_rack::RackChain::new(44)],
            macros: Default::default(),
        });
        studio.project.tracks.push(track);
        let before = studio.project.clone();
        let plan = daw_core::plan_recipe(
            &studio.project,
            RecipeTarget::Track(1),
            MasteringRecipe::DrumGlue,
            false,
        )
        .unwrap();
        let display = recipe_preview_order(&studio.project, &plan);
        assert!(display.starts_with("TestEffect → RACK → "), "{display}");
        studio.request_recipe(MasteringRecipe::DrumGlue, Some(RecipeTarget::Track(1)));
        assert_eq!(studio.project, before, "preview must precede mutation");
        assert!(studio.mastering.pending.is_some());
    }
}
