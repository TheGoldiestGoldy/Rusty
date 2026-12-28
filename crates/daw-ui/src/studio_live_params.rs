// SPDX-License-Identifier: GPL-3.0-or-later
// Live parameters (marathon 05, part A). Every built-in effect owns a
// lock-free parameter bank (`daw_engine::EffectParams`) shared by the UI and
// each DSP unit compiled for it, keyed by track id and the effect's stable
// uid. Turning a knob stores into the bank and marks the project dirty (undo
// and save see the change as before); it never compiles a graph. Only
// structural edits (add, remove, reorder, bypass, kind or sidechain source)
// rebuild.

use super::*;

pub(super) struct SpatialBuildBudget {
    pub(super) available: usize,
    pub(super) reserved: usize,
}

impl SpatialBuildBudget {
    pub(super) fn new(available: usize) -> Self {
        Self {
            available,
            reserved: 0,
        }
    }

    pub(super) fn reserve(
        &mut self,
        effects: &[BuiltinEffect],
        sample_rate: u32,
    ) -> Result<(), String> {
        let request = EffectRack::spatial_memory(effects, sample_rate);
        if request.resident == 0 {
            return Ok(());
        }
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
pub(super) fn effect_rack(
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
    Ok(EffectRack::prepare_shared_with_tempo(
        effects,
        sample_rate,
        tempo,
        |_, effect| {
            let bank = banks.entry((track_id, effect.uid)).or_insert_with(|| {
                daw_engine::process::shared(|| {
                    Arc::new(daw_engine::EffectParams::from_effect(effect))
                })
            });
            bank.store_effect(effect);
            Arc::clone(bank)
        },
    ))
}

/// Structural identity of a MIDI track node's instrument for
/// state-preserving live swaps (`NodeSpec::state_key`): which device, which
/// samples (by buffer identity, so a finished load changes it) and the bend
/// range sent at build. Native knob values are left out: they reach the
/// running voices through the device's parameter handle. A SoundFont's bank,
/// preset and tone are all part of the key.
pub(super) fn midi_source_state_key(
    track: &Track,
    samples: &mut NativeSampleCache,
    soundfonts: &HashMap<String, SoundFontBank>,
    tones: &HashMap<u64, SoundFontTone>,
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
        Some(instrument) => {
            let tone = tones.get(&track.id).copied().unwrap_or_default();
            hash_soundfont_source(instrument, soundfonts, tone, &mut hasher);
        }
    }
    nonzero_midi_state_key(hasher.finish())
}

pub(super) fn hash_soundfont_source(
    instrument: &BuiltinInstrument,
    soundfonts: &HashMap<String, SoundFontBank>,
    tone: SoundFontTone,
    hasher: &mut impl std::hash::Hasher,
) {
    use std::hash::Hash;
    instrument.bank.hash(hasher);
    instrument.preset.hash(hasher);
    soundfonts
        .get(&instrument.bank)
        .map_or(0, |bank| Arc::as_ptr(bank) as usize)
        .hash(hasher);
    [
        tone.volume,
        tone.pan,
        tone.modulation,
        tone.sustain,
        tone.reverb,
        tone.chorus,
    ]
    .hash(hasher);
}

pub(super) fn hash_native_source(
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
    let mut sample =
        |reference: Option<&SampleRef>, region: Option<daw_core::PadRegion>, hasher: &mut _| {
            reference.hash(hasher);
            let frames = reference.and_then(|r| samples.frames(r, !enable_live));
            frames
                .map_or(0, |frames| frames.as_ptr() as usize)
                .hash(hasher);
            region.hash(hasher);
        };
    if let Some(rack) = &instrument.drum_rack {
        use daw_core::drum_rack::DrumBank;
        for bank in DrumBank::ALL {
            for slot in 0..DRUM_PADS {
                let Some(pad) = rack.pad(bank, slot) else {
                    continue;
                };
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

pub(super) fn nonzero_midi_state_key(key: u64) -> u64 {
    match key {
        0 | daw_engine::graph::STATE_KEY_NEVER => 1,
        key => key,
    }
}

/// What about a track's effect chain needs a rebuild when it changes.
pub(super) fn effect_chain_structure(effects: &[BuiltinEffect]) -> Vec<BuiltinEffect> {
    effects
        .iter()
        .map(BuiltinEffect::without_live_params)
        .collect()
}

impl Studio {
    /// Forget banks of effects that no longer exist.
    pub(super) fn prune_effect_params(&mut self) {
        let mut live: std::collections::HashSet<(u64, u64)> = self
            .project
            .tracks
            .iter()
            .flat_map(|track| {
                track
                    .effects
                    .iter()
                    .map(move |effect| (track.id, effect.uid))
            })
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
    pub(super) fn push_effect_params(&self, track_id: u64) {
        let Some(effects) = self.effect_chain(track_id) else {
            return;
        };
        let mut push = |effect: &BuiltinEffect| {
            if let Some(bank) = self.effect_params.get(&(track_id, effect.uid)) {
                bank.store_effect(effect);
            }
        };
        effects.iter().for_each(&mut push);
        if let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        {
            for rack in &track.racks {
                rack.visit_audio_effects(&mut push);
            }
        }
    }

    /// Send every track's knob values to the running DSP (after Undo).
    pub(super) fn push_all_effect_params(&self) {
        for track in &self.project.tracks {
            self.push_effect_params(track.id);
        }
        self.push_effect_params(MASTER_CHANNEL_KEY);
    }

    /// The effect chain of `track_id` was edited in the UI. `before` is its
    /// structure from before the edit: a knob-only edit goes to the live
    /// banks, anything structural rebuilds once the pointer is released.
    pub(super) fn effect_chain_edited(&mut self, track_id: u64, before: &[BuiltinEffect]) {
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
    pub(super) fn only_effect_params_differ(&self, before: &Project) -> bool {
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
#[path = "studio_live_param_tests.rs"]
mod live_param_tests;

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
        fx.effects
            .push(BuiltinEffect::new(BuiltinEffectKind::VocalReverb));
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
