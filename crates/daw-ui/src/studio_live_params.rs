// SPDX-License-Identifier: GPL-3.0-or-later
// Live parameters (marathon 05, part A). Every built-in effect owns a
// lock-free parameter bank (`daw_engine::EffectParams`) shared by the UI and
// each DSP unit compiled for it, keyed by track id and the effect's stable
// uid. Turning a knob stores into the bank and marks the project dirty (undo
// and save see the change as before); it never compiles a graph. Only
// structural edits (add, remove, reorder, bypass, kind or sidechain source)
// rebuild.

struct SpatialBuildBudget {
    available: usize,
    reserved: usize,
}

impl SpatialBuildBudget {
    fn new(available: usize) -> Self {
        Self { available, reserved: 0 }
    }

    fn reserve(&mut self, effects: &[BuiltinEffect], sample_rate: u32) -> Result<(), String> {
        let request = EffectRack::spatial_memory(effects, sample_rate);
        if request.resident == 0 { return Ok(()); }
        let resident = self.reserved.saturating_add(request.resident);
        if resident.saturating_add(request.transient) > self.available {
            return Err("spatial devices exceed the available audio memory. reduce ir size or raise the media budget in settings.".into());
        }
        self.reserved = resident;
        Ok(())
    }
}

/// The effect rack for one track's inserts. Live graphs share the track's
/// parameter banks (created on first use, refreshed from the project);
/// offline renders get private banks so a knob turned during an export
/// cannot change it.
fn effect_rack(
    banks: &mut HashMap<(u64, u64), Arc<daw_engine::EffectParams>>,
    shared: bool,
    track_id: u64,
    effects: &[BuiltinEffect],
    sample_rate: u32,
    tempo: daw_engine::beat_effects::RackTempo,
    spatial_budget: &mut SpatialBuildBudget,
) -> Result<EffectRack, String> {
    spatial_budget.reserve(effects, sample_rate)?;
    if !shared {
        return Ok(EffectRack::prepare_with_tempo(effects, sample_rate, tempo));
    }
    Ok(EffectRack::prepare_shared_with_tempo(effects, sample_rate, tempo, |_, effect| {
        let bank = banks
            .entry((track_id, effect.uid))
            .or_insert_with(|| Arc::new(daw_engine::EffectParams::from_effect(effect)));
        bank.store_effect(effect);
        Arc::clone(bank)
    }))
}

/// Structural identity of a MIDI track node's instrument for
/// state-preserving live swaps (`NodeSpec::state_key`): which device, which
/// samples (by buffer identity, so a finished load changes it) and the bend
/// range sent at build. Knob values are left out: they reach the running
/// voices through the device's parameter handle. SoundFont presets never
/// carry over, because their lock-free preset handle belongs to the newly
/// built instrument.
fn midi_source_state_key(
    track: &Track,
    samples: &mut NativeSampleCache,
    enable_live: bool,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    track.id.hash(&mut hasher);
    if let Some(rack) = Studio::instrument_rack(track) {
        rack.uid.hash(&mut hasher);
    }
    track.pitch_bend_range.hash(&mut hasher);
    for effect in &track.midi_effects {
        effect.uid.hash(&mut hasher);
        effect.kind.hash(&mut hasher);
        effect.enabled.hash(&mut hasher);
    }
    match &track.instrument {
        None => "sine".hash(&mut hasher),
        Some(instrument) if instrument.native_device().is_some() => {
            hash_native_source(instrument, samples, enable_live, &mut hasher);
        }
        Some(_) => return daw_engine::graph::STATE_KEY_NEVER,
    }
    nonzero_midi_state_key(hasher.finish())
}

fn hash_native_source(
    instrument: &BuiltinInstrument,
    samples: &mut NativeSampleCache,
    enable_live: bool,
    hasher: &mut impl std::hash::Hasher,
) {
    use std::hash::Hash;
    instrument.uid.hash(hasher);
    instrument.bank.hash(hasher);
    // Zone structure is hashed before the sample closure borrows the hasher.
    if let Some(sampler) = &instrument.sampler {
        (sampler.round_robin == daw_core::RoundRobinMode::Random).hash(hasher);
        sampler.round_robin_seed.hash(hasher);
        for zone in &sampler.zones {
            (
                zone.key_low,
                zone.key_high,
                zone.vel_low,
                zone.vel_high,
                zone.root_note,
                zone.group,
                zone.seq_position,
            )
                .hash(hasher);
            zone.gain.to_bits().hash(hasher);
            zone.tune_st.to_bits().hash(hasher);
        }
        for slice in &sampler.slices {
            (
                slice.start.to_bits(),
                slice.end.to_bits(),
                slice.key,
                slice.one_shot,
                slice.gain.to_bits(),
                slice.pitch_st.to_bits(),
            )
                .hash(hasher);
        }
    }
    let mut sample = |reference: Option<&SampleRef>, region: Option<daw_core::PadRegion>, hasher: &mut _| {
        reference.hash(hasher);
        let frames = reference.and_then(|r| samples.frames(r, !enable_live));
        frames.map_or(0, |frames| frames.as_ptr() as usize).hash(hasher);
        region.hash(hasher);
    };
    if let Some(rack) = &instrument.drum_rack {
        use daw_core::drum_rack::DrumBank;
        for bank in DrumBank::ALL {
            for slot in 0..DRUM_PADS {
                let Some(pad) = rack.pad(bank, slot) else { continue };
                bank.note(slot).hash(hasher);
                pad.fade_in_ms.hash(hasher);
                pad.fade_out_ms.hash(hasher);
                pad.reversed.hash(hasher);
                if let Some(layers) = &pad.layers {
                    (layers.mode as u8).hash(hasher);
                    for (index, layer) in layers.slots.iter().enumerate() {
                        let Some(layer) = layer else { continue };
                        index.hash(hasher);
                        sample(Some(&layer.sample), None, hasher);
                        layer.gain.to_bits().hash(hasher);
                        layer.tune_st.to_bits().hash(hasher);
                        layer.start_frame.hash(hasher);
                        layer.min_velocity.hash(hasher);
                        layer.max_velocity.hash(hasher);
                    }
                } else {
                    sample(pad.sample.as_ref(), pad.region, hasher);
                }
            }
        }
    }
    if let Some(sampler) = &instrument.sampler {
        sample(sampler.sample.as_ref(), None, hasher);
        for zone in &sampler.zones {
            sample(Some(&zone.sample), None, hasher);
        }
    }
}

fn nonzero_midi_state_key(key: u64) -> u64 {
    match key {
        0 | daw_engine::graph::STATE_KEY_NEVER => 1,
        key => key,
    }
}

/// What about a track's effect chain needs a rebuild when it changes.
fn effect_chain_structure(effects: &[BuiltinEffect]) -> Vec<BuiltinEffect> {
    effects.iter().map(BuiltinEffect::without_live_params).collect()
}

impl Studio {
    /// Forget banks of effects that no longer exist.
    fn prune_effect_params(&mut self) {
        let mut live: std::collections::HashSet<(u64, u64)> = self
            .project
            .tracks
            .iter()
            .flat_map(|track| track.effects.iter().map(move |effect| (track.id, effect.uid)))
            .collect();
        live.extend(
            self.project
                .master
                .effects
                .iter()
                .map(|effect| (MASTER_CHANNEL_KEY, effect.uid)),
        );
        for track in &self.project.tracks {
            for rack in &track.racks {
                rack.visit_audio_effects(&mut |effect| {
                    live.insert((track.id, effect.uid));
                });
            }
        }
        self.effect_params.retain(|key, _| live.contains(key));
    }

    /// Send one track's current knob values to the running DSP.
    fn push_effect_params(&self, track_id: u64) {
        let Some(effects) = self.effect_chain(track_id) else {
            return;
        };
        let mut push = |effect: &BuiltinEffect| {
            if let Some(bank) = self.effect_params.get(&(track_id, effect.uid)) {
                bank.store_effect(effect);
            }
        };
        effects.iter().for_each(&mut push);
        if let Some(track) = self.project.tracks.iter().find(|track| track.id == track_id) {
            for rack in &track.racks {
                rack.visit_audio_effects(&mut push);
            }
        }
    }

    /// Send every track's knob values to the running DSP (after Undo).
    fn push_all_effect_params(&self) {
        for track in &self.project.tracks {
            self.push_effect_params(track.id);
        }
        self.push_effect_params(MASTER_CHANNEL_KEY);
    }

    /// The effect chain of `track_id` was edited in the UI. `before` is its
    /// structure from before the edit: a knob-only edit goes to the live
    /// banks, anything structural rebuilds once the pointer is released.
    fn effect_chain_edited(
        &mut self,
        track_id: u64,
        before: &[BuiltinEffect],
    ) {
        self.dirty = true;
        let structural = self
            .effect_chain(track_id)
            .is_none_or(|effects| effect_chain_structure(effects) != before);
        if structural {
            self.fx_rebuild_pending = true;
        } else {
            self.push_effect_params(track_id);
        }
    }

    /// Whether `before` and the current project differ only in built-in
    /// effect knob values, send levels and the master fader, so the change
    /// can go to the live banks and route gains without a rebuild.
    fn only_effect_params_differ(&self, before: &Project) -> bool {
        fn normalized(project: &Project) -> Project {
            let mut copy = project.clone();
            copy.master.volume = 1.0;
            for track in &mut copy.tracks {
                for effect in &mut track.effects {
                    *effect = effect.without_live_params();
                }
                // Every channel already has a silent route to every return;
                // only a pre-fader send changes the graph's shape.
                track.sends.retain(|send| send.pre_fader);
                for send in &mut track.sends {
                    send.level = 0.0;
                }
            }
            for effect in &mut copy.master.effects {
                *effect = effect.without_live_params();
            }
            // Which A/B side is active is bookkeeping, not graph shape. Undo
            // and redo clear the comparison slots, so ignore the persisted
            // side here too or a knob-only A/B switch takes the rebuild path.
            copy.ab_sides.clear();
            copy
        }
        before.tracks.len() == self.project.tracks.len()
            && normalized(before) == normalized(&self.project)
    }
}

#[cfg(test)]
mod live_param_tests {
    use super::*;

    fn studio_with_fx() -> (Studio, u64) {
        let mut studio = Studio::with_sample_rate(48_000);
        let track = studio
            .project
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Midi)
            .expect("demo project has a MIDI track")
            .id;
        studio.selected_track = Some(track);
        let project = studio.project.track_mut(track).unwrap();
        project.effects.push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
        project
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::VocalReverb));
        studio.compiled_graph().expect("graph compiles");
        (studio, track)
    }

    /// One knob step through the same path the device card uses.
    fn turn(studio: &mut Studio, track: u64, effect: usize, edit: impl FnOnce(&mut BuiltinEffect)) {
        let before = effect_chain_structure(&studio.project.track_mut(track).unwrap().effects);
        edit(&mut studio.project.track_mut(track).unwrap().effects[effect]);
        studio.effect_chain_edited(track, &before);
    }

    fn bank(studio: &Studio, track: u64, effect: usize) -> Arc<daw_engine::EffectParams> {
        let uid = studio
            .project
            .tracks
            .iter()
            .find(|t| t.id == track)
            .unwrap()
            .effects[effect]
            .uid;
        Arc::clone(&studio.effect_params[&(track, uid)])
    }

    #[test]
    fn a_knob_drag_never_recompiles_and_reaches_the_shared_bank() {
        let (mut studio, track) = studio_with_fx();
        let compiles = studio.graph_compiles;
        let reverb = bank(&studio, track, 1);
        // A 2 s drag at 60 frames per second.
        for step in 0..120 {
            turn(&mut studio, track, 1, |fx| fx.wet = step as f32 / 120.0);
            turn(&mut studio, track, 0, |fx| fx.gains_db[1] = step as f32 * 0.1);
        }
        assert!(!studio.fx_rebuild_pending, "knobs are live");
        if studio.fx_rebuild_pending {
            studio.restart_for_edit();
        }
        assert_eq!(studio.graph_compiles, compiles, "no compile during the drag");
        assert!(studio.dirty);
        assert_eq!(reverb.get(daw_core::EffectParam::Wet.index()), 119.0 / 120.0);
        assert!((bank(&studio, track, 0).get(1) - 11.9).abs() < 1e-5);
        // Instrument and mixer knobs stay off the compile path too.
        studio.volume_changed(track);
        assert_eq!(studio.graph_compiles, compiles);
    }

    #[test]
    fn beat_device_knobs_never_recompile_and_reach_the_bank() {
        let (mut studio, track) = studio_with_fx();
        let fx = &mut studio.project.track_mut(track).unwrap().effects;
        for kind in [
            BuiltinEffectKind::Delay,
            BuiltinEffectKind::Filter,
            BuiltinEffectKind::Saturator,
            BuiltinEffectKind::Limiter,
            BuiltinEffectKind::Bitcrusher,
        ] {
            fx.push(BuiltinEffect::new(kind));
        }
        studio.compiled_graph().expect("graph compiles");
        let compiles = studio.graph_compiles;
        for step in 0..60 {
            let t = step as f32 / 60.0;
            turn(&mut studio, track, 2, |fx| {
                fx.beat.delay_sync = daw_core::DelaySync::ALL[step % 11];
                fx.beat.feedback = 0.9 * t;
            });
            turn(&mut studio, track, 3, |fx| {
                fx.beat.cutoff_hz = 100.0 + 10_000.0 * t;
                fx.beat.filter_mode = daw_core::FilterMode::ALL[step % 4];
            });
            turn(&mut studio, track, 4, |fx| fx.beat.sat_curve = daw_core::SatCurve::Hard);
            turn(&mut studio, track, 5, |fx| fx.beat.ceiling_db = -6.0 * t);
            turn(&mut studio, track, 6, |fx| fx.beat.bits = 1.0 + 15.0 * t);
        }
        assert!(!studio.fx_rebuild_pending, "beat device knobs are live");
        assert_eq!(studio.graph_compiles, compiles, "no compile during the drag");
        use daw_core::EffectParam as P;
        assert_eq!(bank(&studio, track, 2).get(P::DelaySync.index()), (59 % 11) as f32);
        assert_eq!(bank(&studio, track, 3).get(P::FilterMode.index()), (59 % 4) as f32);
        assert_eq!(bank(&studio, track, 4).get(P::SatCurve.index()), 1.0);
        assert!((bank(&studio, track, 5).get(P::Ceiling.index()) + 5.9).abs() < 1e-5);
        assert!((bank(&studio, track, 6).get(P::Bits.index()) - 15.75).abs() < 1e-5);
    }

    #[test]
    fn modulation_knobs_are_live_and_through_zero_rebuilds_with_reported_latency() {
        let (mut studio, track) = studio_with_fx();
        let fx = &mut studio.project.track_mut(track).unwrap().effects;
        for kind in [
            BuiltinEffectKind::Flanger,
            BuiltinEffectKind::Phaser,
            BuiltinEffectKind::AutoPan,
        ] {
            fx.push(BuiltinEffect::new(kind));
        }
        studio.compiled_graph().expect("graph compiles");
        let compiles = studio.graph_compiles;
        for step in 0..60 {
            let t = step as f32 / 60.0;
            turn(&mut studio, track, 2, |fx| {
                fx.beat.flanger.delay_ms = 0.1 + 9.9 * t;
                fx.beat.flanger.feedback = 1.9 * t - 0.95;
                fx.beat.flanger.sync = daw_core::LfoSync::ALL[step % 8];
            });
            turn(&mut studio, track, 3, |fx| {
                fx.beat.phaser.stages = 2 + (step % 11) as u8;
                fx.beat.phaser.centre_hz = 100.0 + 7_900.0 * t;
            });
            turn(&mut studio, track, 4, |fx| {
                fx.beat.auto_pan.shape = daw_core::ModShape::ALL[step % 4];
                fx.beat.auto_pan.mode = daw_core::AutoPanMode::ALL[step % 2];
                fx.beat.auto_pan.depth = t;
            });
        }
        assert!(!studio.fx_rebuild_pending, "modulation knobs are live");
        assert_eq!(studio.graph_compiles, compiles, "no compile during the drag");
        use daw_core::EffectParam as P;
        assert!((bank(&studio, track, 2).get(P::FlangerDelay.index()) - 9.835).abs() < 1e-4);
        assert_eq!(bank(&studio, track, 3).get(P::PhaserStages.index()), (2 + 59 % 11) as f32);
        assert_eq!(bank(&studio, track, 4).get(P::ModShape.index()), (59 % 4) as f32);
        assert_eq!(bank(&studio, track, 4).get(P::AutoPanMode.index()), 1.0);

        let latency = |studio: &mut Studio| {
            studio.compiled_graph_with_live(true).unwrap().node_output_latency(MASTER_ID)
        };
        let before = latency(&mut studio).unwrap_or(0);
        turn(&mut studio, track, 2, |fx| fx.beat.flanger.through_zero = true);
        assert!(studio.fx_rebuild_pending, "through-zero changes latency: structural");
        let reference = daw_engine::beat_effects::flanger_reference_frames(48_000) as u64;
        assert_eq!(latency(&mut studio).unwrap_or(0), before + reference);
        studio.fx_rebuild_pending = false;
        turn(&mut studio, track, 2, |fx| fx.beat.flanger.through_zero = false);
        assert!(studio.fx_rebuild_pending);
        assert_eq!(latency(&mut studio).unwrap_or(0), before);
    }

    #[test]
    fn modulation_knob_undo_and_redo_restore_project_and_live_banks() {
        use daw_core::EffectParam as P;
        let (mut studio, track) = studio_with_fx();
        let fx = &mut studio.project.track_mut(track).unwrap().effects;
        for kind in [
            BuiltinEffectKind::Flanger,
            BuiltinEffectKind::Phaser,
            BuiltinEffectKind::AutoPan,
        ] {
            fx.push(BuiltinEffect::new(kind));
        }
        studio.compiled_graph().expect("graph compiles");
        let flanger = bank(&studio, track, 2);
        let phaser = bank(&studio, track, 3);
        let pan = bank(&studio, track, 4);
        let original = (
            flanger.get(P::FlangerDelay.index()),
            flanger.get(P::FlangerFeedback.index()),
            phaser.get(P::PhaserStages.index()),
            phaser.get(P::PhaserCentre.index()),
            phaser.get(P::PhaserStereo.index()),
            pan.get(P::ModShape.index()),
            pan.get(P::AutoPanMode.index()),
            pan.get(P::LfoDepth.index()),
        );
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection.clone(), false);
        for step in 1..=3 {
            let t = step as f32 / 3.0;
            turn(&mut studio, track, 2, |fx| {
                fx.beat.flanger.delay_ms = 1.0 + 7.0 * t;
                fx.beat.flanger.feedback = -0.8 * t;
                fx.beat.flanger.sync = daw_core::LfoSync::L8;
            });
            turn(&mut studio, track, 3, |fx| {
                fx.beat.phaser.stages = 2 + step as u8 * 3;
                fx.beat.phaser.centre_hz = 500.0 + 3_000.0 * t;
                fx.beat.phaser.stereo_deg = 45.0 * step as f32;
            });
            turn(&mut studio, track, 4, |fx| {
                fx.beat.auto_pan.shape = daw_core::ModShape::ALL[step % 4];
                fx.beat.auto_pan.mode = daw_core::AutoPanMode::Tremolo;
                fx.beat.auto_pan.depth = t;
            });
            studio.history.observe(&mut studio.project, selection.clone(), true);
        }
        studio.history.observe(&mut studio.project, selection, false);
        assert_ne!(flanger.get(P::FlangerDelay.index()), original.0);
        assert_eq!(pan.get(P::ModShape.index()), 3.0);
        let compiles = studio.graph_compiles;
        studio.history_step(false);
        assert_eq!(
            (
                flanger.get(P::FlangerDelay.index()),
                flanger.get(P::FlangerFeedback.index()),
                phaser.get(P::PhaserStages.index()),
                phaser.get(P::PhaserCentre.index()),
                phaser.get(P::PhaserStereo.index()),
                pan.get(P::ModShape.index()),
                pan.get(P::AutoPanMode.index()),
                pan.get(P::LfoDepth.index()),
            ),
            original,
            "undo restores both the project and the running banks"
        );
        assert_eq!(studio.graph_compiles, compiles, "knob undo stays live");
        studio.history_step(true);
        assert_eq!(pan.get(P::ModShape.index()), 3.0);
        assert_eq!(pan.get(P::AutoPanMode.index()), 0.0);
        assert_eq!(studio.graph_compiles, compiles, "knob redo stays live");
    }

    #[test]
    fn through_zero_structural_undo_and_redo_restore_reported_latency() {
        let (mut studio, track) = studio_with_fx();
        let fx = &mut studio.project.track_mut(track).unwrap().effects;
        fx.push(BuiltinEffect::new(BuiltinEffectKind::Flanger));
        studio.compiled_graph().expect("graph compiles");
        let reference = daw_engine::beat_effects::flanger_reference_frames(48_000) as u64;
        let latency = |studio: &mut Studio| {
            studio
                .compiled_graph_with_live(true)
                .unwrap()
                .node_output_latency(MASTER_ID)
        };
        assert_eq!(latency(&mut studio), Some(0));
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection.clone(), false);
        turn(&mut studio, track, 2, |fx| fx.beat.flanger.through_zero = true);
        studio.history.observe(&mut studio.project, selection.clone(), true);
        studio.history.observe(&mut studio.project, selection, false);
        let through_zero = |studio: &Studio| {
            studio
                .project
                .tracks
                .iter()
                .find(|candidate| candidate.id == track)
                .unwrap()
                .effects[2]
                .beat
                .flanger
                .through_zero
        };
        assert!(through_zero(&studio));
        assert!(studio.fx_rebuild_pending);
        assert_eq!(latency(&mut studio), Some(reference));
        studio.history_step(false);
        assert!(!through_zero(&studio));
        assert_eq!(latency(&mut studio), Some(0));
        studio.history_step(true);
        assert!(through_zero(&studio));
        assert_eq!(latency(&mut studio), Some(reference));
    }

    #[test]
    fn structural_edits_still_rebuild() {
        let (mut studio, track) = studio_with_fx();
        turn(&mut studio, track, 0, |fx| fx.enabled = false);
        assert!(studio.fx_rebuild_pending, "bypass is structural");
        studio.fx_rebuild_pending = false;
        turn(&mut studio, track, 0, |fx| {
            fx.kind = BuiltinEffectKind::Eq8;
        });
        assert!(studio.fx_rebuild_pending, "kind is structural");
        let compiles = studio.graph_compiles;
        studio.compiled_graph().unwrap();
        assert_eq!(studio.graph_compiles, compiles + 1);
    }

    #[test]
    fn undo_of_a_knob_gesture_restores_the_value_and_the_dsp_bank() {
        let (mut studio, track) = studio_with_fx();
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection.clone(), false);
        let reverb = bank(&studio, track, 1);
        let original = reverb.get(daw_core::EffectParam::Wet.index());
        for step in 1..=10 {
            turn(&mut studio, track, 1, |fx| fx.wet = 0.5 + step as f32 * 0.04);
            studio.history.observe(&mut studio.project, selection.clone(), true);
        }
        studio.history.observe(&mut studio.project, selection, false);
        assert_eq!(reverb.get(daw_core::EffectParam::Wet.index()), 0.9);
        let compiles = studio.graph_compiles;
        studio.history_step(false);
        let wet = studio.project.track_mut(track).unwrap().effects[1].wet;
        assert_eq!(wet, original, "the gesture is one undo step");
        assert_eq!(reverb.get(daw_core::EffectParam::Wet.index()), original);
        assert_eq!(studio.graph_compiles, compiles, "undo of a knob is live too");
        studio.history_step(true);
        assert_eq!(reverb.get(daw_core::EffectParam::Wet.index()), 0.9);
    }

    #[test]
    fn every_compile_shares_one_bank_per_effect_and_prunes_removed_ones() {
        let (mut studio, track) = studio_with_fx();
        let first = bank(&studio, track, 0);
        studio.compiled_graph().unwrap();
        assert!(Arc::ptr_eq(&first, &bank(&studio, track, 0)), "stable across rebuilds");
        studio.project.track_mut(track).unwrap().effects.remove(0);
        studio.compiled_graph().unwrap();
        assert_eq!(studio.effect_params.len(), 1);
        // Exports get private banks.
        let before = studio.effect_params.len();
        let _ = studio.compiled_graph_with_live(false);
        assert_eq!(studio.effect_params.len(), before);
    }
}

#[cfg(test)]
mod live_param_measurements {
    use super::*;

    /// UI-thread cost of one knob event: the old rebuild path versus the
    /// live bank. `cargo test -p daw-ui --release -- --ignored knob_event_cost --nocapture`
    #[test]
    #[ignore]
    fn knob_event_cost() {
        let mut studio = Studio::with_sample_rate(48_000);
        let track = studio.project.tracks[0].id;
        let fx = studio.project.track_mut(track).unwrap();
        fx.effects.push(BuiltinEffect::new(BuiltinEffectKind::Eq8));
        fx.effects.push(BuiltinEffect::new(BuiltinEffectKind::VocalReverb));
        studio.compiled_graph().unwrap();
        let rounds = 200;
        let start = Instant::now();
        for _ in 0..rounds {
            let _ = studio.compiled_graph().unwrap();
        }
        let rebuild = start.elapsed() / rounds;
        let start = Instant::now();
        for step in 0..rounds {
            let before = effect_chain_structure(&studio.project.track_mut(track).unwrap().effects);
            studio.project.track_mut(track).unwrap().effects[1].wet = step as f32 / rounds as f32;
            studio.effect_chain_edited(track, &before);
        }
        let live = start.elapsed() / rounds;
        println!("knob event: rebuild {rebuild:?}, live {live:?}");
    }
}
