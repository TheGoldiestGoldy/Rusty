// SPDX-License-Identifier: GPL-3.0-or-later
// One factory for every built-in instrument source on a MIDI track node.
//
// Native devices are listed in `daw_core::NATIVE_DEVICES` and selected by the
// sentinel `BuiltinInstrument::bank`. A new native device adds one match arm in
// `InstrumentSources::build` (plus, if it needs shared UI-side state such as a
// parameter handle or a decoded sample cache, one borrowed field below).
// SoundFont presets fall through to the shared rustysynth path. Everything here
// runs on the UI thread while the graph is compiled, never on the audio thread.

use super::*;

/// The parts of `Studio` an instrument source may read or update. Built from
/// disjoint field borrows so graph compilation can keep iterating the project's
/// tracks while sources are created.
pub(super) type InstrumentKey = (u64, u64);

impl Studio {
    pub(super) fn instrument_key(&self, track_id: u64) -> Option<InstrumentKey> {
        let track = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)?;
        Some((track_id, track.instrument.as_ref()?.uid))
    }

    pub(super) fn prune_instrument_handles(&mut self) {
        let mut keys: std::collections::HashSet<_> = self
            .project
            .tracks
            .iter()
            .filter_map(|track| Some((track.id, track.instrument.as_ref()?.uid)))
            .collect();
        for track in &self.project.tracks {
            for rack in &track.racks {
                rack.visit_native_instruments(&mut |device| {
                    keys.insert((track.id, device.uid));
                });
            }
        }
        self.lnf1_handles.retain(|key, _| keys.contains(key));
        self.native_handles.retain(|key, _| keys.contains(key));
        self.drum_rack_handles.retain(|key, _| keys.contains(key));
        self.sampler_handles.retain(|key, _| keys.contains(key));
        self.multi_handles.retain(|key, _| keys.contains(key));
    }

    pub(super) fn clear_instrument_handles(&mut self) {
        self.lnf1_handles.clear();
        self.native_handles.clear();
        self.drum_rack_handles.clear();
        self.sampler_handles.clear();
        self.multi_handles.clear();
    }

    pub(super) fn can_assign_flat_instrument(&mut self, track_id: u64) -> bool {
        let uses_rack = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(Self::instrument_rack)
            .is_some();
        if uses_rack {
            self.status =
                "select a chain inside the instrument rack to choose an instrument".into();
        }
        !uses_rack
    }
}

pub(super) struct InstrumentSources<'a> {
    pub(super) sample_rate: u32,
    pub(super) legacy_syn1_cc74: bool,
    pub(super) soundfonts: &'a HashMap<String, SoundFontBank>,
    pub(super) instrument_tones: &'a HashMap<u64, SoundFontTone>,
    pub(super) lnf1_handles: &'a mut HashMap<InstrumentKey, Lnf1ParamHandle>,
    pub(super) native_handles: &'a mut HashMap<InstrumentKey, daw_engine::NativeParamHandle>,
    pub(super) soundfont_handles: &'a mut HashMap<u32, SoundFontHandle>,
    pub(super) soundfont_error: &'a mut Option<String>,
    /// Decoded or synthesized DRUM RACK / SAMPLER audio, loaded off-thread.
    pub(super) native_samples: &'a mut NativeSampleCache,
    pub(super) drum_rack_handles: &'a mut HashMap<InstrumentKey, DrumRackHandle>,
    pub(super) sampler_handles: &'a mut HashMap<InstrumentKey, SamplerHandle>,
    pub(super) multi_samples: &'a mut MultiSampleCache,
    pub(super) multi_handles: &'a mut HashMap<InstrumentKey, MultiSamplerHandle>,
}

impl InstrumentSources<'_> {
    pub(super) fn build_rack_instrument(
        &mut self,
        track: &Track,
        instrument: &RackInstrument,
        id: u32,
        enable_live: bool,
    ) -> Result<NodeSpec, String> {
        let mut node = NodeSpec::midi(id);
        if self.legacy_syn1_cc74
            && matches!(instrument, RackInstrument::Native(device) if device.bank == daw_core::SYN1_BANK)
        {
            node.set_legacy_syn1_cc74(true);
        }
        match instrument {
            RackInstrument::Sine => {}
            RackInstrument::Native(device) => {
                // Rack SoundFonts have no flat UI preset handle to repoint.
                let source = self.build(
                    track.id,
                    device,
                    id,
                    enable_live && device.native_device().is_some(),
                );
                let source = match source {
                    Some(source) => source,
                    // This is the flat MIDI instrument's existing live fallback.
                    // Keep the lane running while its real instrument loads.
                    None if enable_live => Source::midi_sine(),
                    None => {
                        return Err(format!(
                            "could not prepare {} in the rack on '{}'",
                            device.preset, track.name
                        ));
                    }
                };
                node.state_key = self.rack_source_state_key(track, device, enable_live);
                node.source = match source {
                    Source::SoundFont { instrument } if device.native_device().is_some() => {
                        Source::SoundFont {
                            instrument: daw_engine::instruments::AutomatedInstrument::wrap(
                                device, instrument,
                            ),
                        }
                    }
                    source => source,
                };
            }
            RackInstrument::Plugin(_) => {
                return Err("this rack needs the external plug-in adapter".into());
            }
            RackInstrument::Rack(_) => {
                unreachable!("nested racks expand before source preparation")
            }
        }
        if track.pitch_bend_range != daw_core::DEFAULT_PITCH_BEND_RANGE {
            // Rack branches receive member channels too; initialize each
            // channel before the graph is handed to the audio thread.
            for channel in 0..16 {
                node.apply_pitch_bend_range_on_channel(channel, track.pitch_bend_range);
            }
        }
        Ok(node)
    }

    fn rack_source_state_key(
        &mut self,
        track: &Track,
        device: &BuiltinInstrument,
        enable_live: bool,
    ) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        track.pitch_bend_range.hash(&mut hasher);
        if device.native_device().is_some() {
            hash_native_source(device, self.native_samples, enable_live, &mut hasher);
            if let Some(sfz) = device
                .multisampler
                .as_ref()
                .and_then(|state| state.sfz.as_ref())
            {
                sfz.hash(&mut hasher);
                let set = self.multi_samples.get(sfz, !enable_live);
                set.map_or(0, |set| Arc::as_ptr(&set) as usize)
                    .hash(&mut hasher);
            }
        } else {
            device.bank.hash(&mut hasher);
            device.preset.hash(&mut hasher);
            self.soundfonts
                .get(&device.bank)
                .map_or(0, |bank| Arc::as_ptr(bank) as usize)
                .hash(&mut hasher);
            let tone = self
                .instrument_tones
                .get(&track.id)
                .copied()
                .unwrap_or_default();
            [
                tone.volume,
                tone.pan,
                tone.modulation,
                tone.sustain,
                tone.reverb,
                tone.chorus,
            ]
            .hash(&mut hasher);
        }
        nonzero_midi_state_key(hasher.finish())
    }

    /// Build the sound source for one MIDI node of track `track_id`, or `None`
    /// to keep the node's default (the legacy sine voice). `node_id` is the
    /// graph node the source will live in; `enable_live` is false for offline
    /// renders.
    pub(super) fn build(
        &mut self,
        track_id: u64,
        instrument: &BuiltinInstrument,
        node_id: u32,
        enable_live: bool,
    ) -> Option<Source> {
        if let Some(device) = instrument.native_device() {
            let key = (track_id, instrument.uid);
            return match device.bank {
                daw_core::LNF1_BANK => {
                    let params = instrument
                        .lnf1_params
                        .map(daw_engine::Lnf1Params::from_values)
                        .unwrap_or_default();
                    let handle = self
                        .lnf1_handles
                        .entry(key)
                        .or_insert_with(|| Lnf1ParamStore::new(params))
                        .clone();
                    handle.set_params(params);
                    Some(Source::SoundFont {
                        instrument: Box::new(Lnf1Instrument::with_param_store(
                            self.sample_rate,
                            handle,
                        )),
                    })
                }
                // PNO-1, EPN-1, SYN-1 and FM-1 (studio_native_devices.rs).
                bank if daw_engine::NativeKind::from_bank(bank).is_some() => {
                    let kind = daw_engine::NativeKind::from_bank(bank)?;
                    let values = native_values_for(instrument, kind);
                    let handle = self
                        .native_handles
                        .entry(key)
                        .or_insert_with(|| NativeParamStore::new(&values))
                        .clone();
                    handle.set_values(&values);
                    Some(Source::SoundFont {
                        instrument: daw_engine::build_native_instrument(
                            kind,
                            self.sample_rate,
                            handle,
                        ),
                    })
                }
                daw_core::DRUM_RACK_BANK => {
                    let fallback = daw_core::DrumRackState::default();
                    let state = instrument.drum_rack.as_ref().unwrap_or(&fallback);
                    let params = daw_engine::DrumRackParams::from_state(state);
                    let handle = self
                        .drum_rack_handles
                        .entry(key)
                        .or_insert_with(|| DrumRackShared::new(params))
                        .clone();
                    handle.set_params(params);
                    // Live graphs never wait for a decode: a pad whose sample
                    // is still loading stays silent until the load finishes and
                    // triggers a rebuild. Offline renders wait for every pad.
                    self.native_samples.set_rate(self.sample_rate);
                    use daw_core::drum_rack::{DRUM_LAYER_OFFSET_RATE, DrumBank};
                    use daw_engine::drum_rack::{
                        DrumLayerAudio, DrumPadAudio, prepare_drum_sample,
                    };
                    let samples = std::array::from_fn(|index| {
                        let bank = DrumBank::ALL[index / daw_core::DRUM_PADS];
                        let Some(pad) = state.pad(bank, index % daw_core::DRUM_PADS) else {
                            return DrumPadAudio::default();
                        };
                        if let Some(layers) = &pad.layers {
                            return DrumPadAudio {
                                mode: layers.mode,
                                layers: std::array::from_fn(|slot| {
                                    let layer = layers.slots[slot].as_ref()?;
                                    let frames =
                                        self.native_samples.frames(&layer.sample, !enable_live);
                                    let start = (u128::from(layer.start_frame)
                                        * u128::from(self.sample_rate)
                                        / u128::from(DRUM_LAYER_OFFSET_RATE))
                                    .min(u128::from(u64::MAX))
                                        as u64;
                                    let frames = frames.map(|frames| {
                                        prepare_drum_sample(frames, pad, start, self.sample_rate)
                                    });
                                    let start = if pad.has_sample_edits() { 0 } else { start };
                                    Some(DrumLayerAudio::new(
                                        frames,
                                        layer.gain,
                                        layer.tune_st,
                                        start,
                                        layer.min_velocity..=layer.max_velocity,
                                    ))
                                }),
                            };
                        }
                        DrumPadAudio::single(pad.sample.as_ref().and_then(|sample| {
                            let frames = self.native_samples.frames(sample, !enable_live)?;
                            let frames = pad_region_frames(frames, pad.region, self.sample_rate);
                            Some(prepare_drum_sample(frames, pad, 0, self.sample_rate))
                        }))
                    });
                    Some(Source::SoundFont {
                        instrument: Box::new(DrumRackInstrument::with_layers(
                            self.sample_rate,
                            samples,
                            handle,
                        )),
                    })
                }
                daw_core::MULTISAMPLER_BANK => build_multisampler_source(
                    self.multi_samples,
                    self.multi_handles,
                    self.sample_rate,
                    key,
                    instrument.multisampler.as_ref()?,
                    !enable_live,
                ),
                daw_core::SAMPLER_BANK => {
                    let fallback = daw_core::SamplerState::default();
                    let state = instrument.sampler.as_ref().unwrap_or(&fallback);
                    let params = daw_engine::SamplerParams::from_state(state);
                    let handle = self
                        .sampler_handles
                        .entry(key)
                        .or_insert_with(|| SamplerShared::new(params))
                        .clone();
                    handle.set_params(params);
                    self.native_samples.set_rate(self.sample_rate);
                    let sample = state
                        .sample
                        .as_ref()
                        .and_then(|sample| self.native_samples.frames(sample, !enable_live));
                    // Slices and zones share one playback map: a slice is a
                    // zone with an explicit region and one-shot flag.
                    let mut prepared = Vec::new();
                    if !state.slices.is_empty()
                        && let Some(frames) = state
                            .sample
                            .as_ref()
                            .and_then(|sample| self.native_samples.frames(sample, !enable_live))
                    {
                        for slice in &state.slices {
                            prepared.push(daw_engine::SamplerZoneSample {
                                frames: frames.clone(),
                                key_low: slice.key,
                                key_high: slice.key,
                                vel_low: 0,
                                vel_high: 127,
                                root_note: slice.key,
                                gain: slice.gain,
                                tune_st: slice.pitch_st,
                                group: 0,
                                seq_position: 1,
                                region: Some((slice.start, slice.end)),
                                one_shot: slice.one_shot,
                            });
                        }
                    }
                    for zone in &state.zones {
                        let Some(frames) = self.native_samples.frames(&zone.sample, !enable_live)
                        else {
                            continue;
                        };
                        prepared.push(daw_engine::SamplerZoneSample {
                            frames,
                            key_low: zone.key_low,
                            key_high: zone.key_high,
                            vel_low: zone.vel_low,
                            vel_high: zone.vel_high,
                            root_note: zone.root_note,
                            gain: zone.gain,
                            tune_st: zone.tune_st,
                            group: zone.group,
                            seq_position: zone.seq_position,
                            region: None,
                            one_shot: false,
                        });
                    }
                    let zones = (!prepared.is_empty()).then(|| {
                        Arc::new(daw_engine::SamplerZoneSet::new(
                            prepared,
                            state.round_robin,
                            state.round_robin_seed,
                        ))
                    });
                    Some(Source::SoundFont {
                        instrument: Box::new(
                            SamplerInstrument::new(self.sample_rate, sample, handle)
                                .with_zones(zones),
                        ),
                    })
                }
                // A device registered in daw-core without a source yet keeps
                // the default voice rather than failing the whole graph.
                _ => None,
            };
        }
        let bank = self.soundfonts.get(&instrument.bank)?.clone();
        let preset = instrument.resolve();
        let tone = self
            .instrument_tones
            .get(&track_id)
            .copied()
            .unwrap_or_default();
        match build_synth_with_tone(
            &bank,
            self.sample_rate,
            preset.channel,
            preset.program,
            tone,
        ) {
            Ok(synth) => {
                let (instrument, handle) = SoundFontInstrument::with_synth(synth, preset.channel);
                if enable_live {
                    self.soundfont_handles.insert(node_id, handle);
                }
                Some(Source::SoundFont {
                    instrument: Box::new(instrument),
                })
            }
            Err(err) => {
                *self.soundfont_error = Some(err);
                None
            }
        }
    }
}

#[cfg(test)]
#[path = "studio_instrument_source_isolation_tests.rs"]
mod instrument_source_isolation_tests;
