// SPDX-License-Identifier: GPL-3.0-or-later
// One factory for every built-in instrument source on a MIDI track node.
//
// Native devices are listed in `daw_core::NATIVE_DEVICES` and selected by the
// sentinel `BuiltinInstrument::bank`. A new native device adds one match arm in
// `InstrumentSources::build` (plus, if it needs shared UI-side state such as a
// parameter handle or a decoded sample cache, one borrowed field below).
// SoundFont presets fall through to the shared rustysynth path. Everything here
// runs on the UI thread while the graph is compiled, never on the audio thread.

/// The parts of `Studio` an instrument source may read or update. Built from
/// disjoint field borrows so graph compilation can keep iterating the project's
/// tracks while sources are created.
type InstrumentKey = (u64, u64);

impl Studio {
    fn instrument_key(&self, track_id: u64) -> Option<InstrumentKey> {
        let track = self.project.tracks.iter().find(|track| track.id == track_id)?;
        Some((track_id, track.instrument.as_ref()?.uid))
    }

    fn prune_instrument_handles(&mut self) {
        let mut keys: std::collections::HashSet<_> = self.project.tracks.iter()
            .filter_map(|track| Some((track.id, track.instrument.as_ref()?.uid)))
            .collect();
        for track in &self.project.tracks {
            for rack in &track.racks {
                rack.visit_native_instruments(&mut |device| { keys.insert((track.id, device.uid)); });
            }
        }
        self.lnf1_handles.retain(|key, _| keys.contains(key));
        self.native_handles.retain(|key, _| keys.contains(key));
        self.drum_rack_handles.retain(|key, _| keys.contains(key));
        self.sampler_handles.retain(|key, _| keys.contains(key));
        self.multi_handles.retain(|key, _| keys.contains(key));
    }

    fn clear_instrument_handles(&mut self) {
        self.lnf1_handles.clear();
        self.native_handles.clear();
        self.drum_rack_handles.clear();
        self.sampler_handles.clear();
        self.multi_handles.clear();
    }

    fn can_assign_flat_instrument(&mut self, track_id: u64) -> bool {
        let uses_rack = self.project.tracks.iter().find(|track| track.id == track_id)
            .and_then(Self::instrument_rack).is_some();
        if uses_rack {
            self.status = "select a chain inside the instrument rack to choose an instrument".into();
        }
        !uses_rack
    }
}

struct InstrumentSources<'a> {
    sample_rate: u32,
    legacy_syn1_cc74: bool,
    soundfonts: &'a HashMap<String, SoundFontBank>,
    instrument_tones: &'a HashMap<u64, SoundFontTone>,
    lnf1_handles: &'a mut HashMap<InstrumentKey, Lnf1ParamHandle>,
    native_handles: &'a mut HashMap<InstrumentKey, daw_engine::NativeParamHandle>,
    soundfont_handles: &'a mut HashMap<u32, SoundFontHandle>,
    soundfont_error: &'a mut Option<String>,
    /// Decoded or synthesized DRUM RACK / SAMPLER audio, loaded off-thread.
    native_samples: &'a mut NativeSampleCache,
    drum_rack_handles: &'a mut HashMap<InstrumentKey, DrumRackHandle>,
    sampler_handles: &'a mut HashMap<InstrumentKey, SamplerHandle>,
    multi_samples: &'a mut MultiSampleCache,
    multi_handles: &'a mut HashMap<InstrumentKey, MultiSamplerHandle>,
}

impl InstrumentSources<'_> {
    fn build_rack_instrument(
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
                let source = self.build(track.id, device, id, enable_live && device.native_device().is_some());
                let source = match source {
                    Some(source) => source,
                    // This is the flat MIDI instrument's existing live fallback.
                    // Keep the lane running while its real instrument loads.
                    None if enable_live => Source::midi_sine(),
                    None => return Err(format!("could not prepare {} in the rack on '{}'", device.preset, track.name)),
                };
                node.state_key = self.rack_source_state_key(track, device, enable_live);
                node.source = match source {
                    Source::SoundFont { instrument } if device.native_device().is_some() => Source::SoundFont {
                        instrument: daw_engine::instruments::AutomatedInstrument::wrap(device, instrument),
                    },
                    source => source,
                };
            }
            RackInstrument::Plugin(_) => return Err("this rack needs the external plug-in adapter".into()),
            RackInstrument::Rack(_) => unreachable!("nested racks expand before source preparation"),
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

    fn rack_source_state_key(&mut self, track: &Track, device: &BuiltinInstrument, enable_live: bool) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        track.pitch_bend_range.hash(&mut hasher);
        if device.native_device().is_some() {
            hash_native_source(device, self.native_samples, enable_live, &mut hasher);
            if let Some(sfz) = device.multisampler.as_ref().and_then(|state| state.sfz.as_ref()) {
                sfz.hash(&mut hasher);
                let set = self.multi_samples.get(sfz, !enable_live);
                set.map_or(0, |set| Arc::as_ptr(&set) as usize).hash(&mut hasher);
            }
        } else {
            device.bank.hash(&mut hasher);
            device.preset.hash(&mut hasher);
            self.soundfonts.get(&device.bank)
                .map_or(0, |bank| Arc::as_ptr(bank) as usize).hash(&mut hasher);
            let tone = self.instrument_tones.get(&track.id).copied().unwrap_or_default();
            [tone.volume, tone.pan, tone.modulation, tone.sustain, tone.reverb, tone.chorus].hash(&mut hasher);
        }
        nonzero_midi_state_key(hasher.finish())
    }

    /// Build the sound source for one MIDI node of track `track_id`, or `None`
    /// to keep the node's default (the legacy sine voice). `node_id` is the
    /// graph node the source will live in; `enable_live` is false for offline
    /// renders.
    fn build(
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
                    use daw_engine::drum_rack::{DrumLayerAudio, DrumPadAudio, prepare_drum_sample};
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
                                    let frames = self.native_samples.frames(&layer.sample, !enable_live);
                                    let start = (u128::from(layer.start_frame)
                                        * u128::from(self.sample_rate)
                                        / u128::from(DRUM_LAYER_OFFSET_RATE))
                                        .min(u128::from(u64::MAX)) as u64;
                                    let frames = frames.map(|frames| {
                                        prepare_drum_sample(frames, pad, start, self.sample_rate)
                                    });
                                    let start = if pad.has_sample_edits() { 0 } else { start };
                                    Some(DrumLayerAudio::new(
                                        frames, layer.gain, layer.tune_st, start,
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
                        let Some(frames) =
                            self.native_samples.frames(&zone.sample, !enable_live)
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
mod instrument_source_isolation_tests {
    use super::*;

    fn studio_with(instrument: BuiltinInstrument) -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks[0].instrument = Some(instrument);
        studio
    }

    #[test]
    fn same_kind_replacement_has_its_own_state_key_and_live_handle() {
        let kind = daw_engine::NativeKind::Piano;
        let mut studio = studio_with(BuiltinInstrument::native(kind.bank(), "First", kind.default_values()));
        studio.selected_track = Some(1);
        let state_key = |studio: &mut Studio| {
            midi_source_state_key(&studio.project.tracks[0], &mut studio.native_samples, true)
        };
        let _old_graph = studio.compiled_graph_with_live(true).unwrap();
        let old_key = studio.instrument_key(1).unwrap();
        let old_state = state_key(&mut studio);
        let old_handle = studio.native_handles[&old_key].clone();
        let mut values = kind.default_values();
        values[0] = 0.123;
        studio.set_native_values(1, &values, Some("Edited"));
        assert_eq!(studio.instrument_key(1), Some(old_key));
        assert_eq!(state_key(&mut studio), old_state);
        assert_eq!(old_handle.get(0), 0.123);

        studio.assign_native_device(kind, 0);
        let new_key = studio.instrument_key(1).unwrap();
        assert_ne!(new_key, old_key);
        assert_ne!(state_key(&mut studio), old_state);
        let _new_graph = studio.compiled_graph_with_live(true).unwrap();
        assert!(!std::sync::Arc::ptr_eq(&studio.native_handles[&new_key], &old_handle));
        assert_eq!(old_handle.get(0), 0.123);
    }

    #[test]
    fn offline_graphs_do_not_share_or_reset_live_native_handles() {
        let mut lnf = studio_with(BuiltinInstrument::lnf1(*daw_engine::Lnf1Params::default().values()));
        let _live = lnf.compiled_graph_with_live(true).unwrap();
        let handle = lnf.lnf1_handles[&lnf.instrument_key(1).unwrap()].clone();
        let before = std::sync::Arc::strong_count(&handle);
        let _offline = lnf.compiled_graph_with_live(false).unwrap();
        assert_eq!(std::sync::Arc::strong_count(&handle), before);

        let kind = daw_engine::NativeKind::Piano;
        let mut native = studio_with(BuiltinInstrument::native(kind.bank(), "mda Piano", kind.default_values()));
        let _live = native.compiled_graph_with_live(true).unwrap();
        let handle = native.native_handles[&native.instrument_key(1).unwrap()].clone();
        let mut values = kind.default_values();
        values[0] = 0.123;
        handle.set_values(&values);
        let before = std::sync::Arc::strong_count(&handle);
        let _offline = native.compiled_graph_with_live(false).unwrap();
        assert_eq!(std::sync::Arc::strong_count(&handle), before);
        assert_eq!(handle.get(0), 0.123);

        let mut sampler = studio_with(BuiltinInstrument::sampler(SamplerState::default()));
        let _live = sampler.compiled_graph_with_live(true).unwrap();
        let handle = sampler.sampler_handles[&sampler.instrument_key(1).unwrap()].clone();
        let mut params = handle.params();
        params.gain = 0.123;
        handle.set_params(params);
        let before = std::sync::Arc::strong_count(&handle);
        let _offline = sampler.compiled_graph_with_live(false).unwrap();
        assert_eq!(std::sync::Arc::strong_count(&handle), before);
        assert_eq!(handle.params().gain, 0.123);

        let mut drum = studio_with(BuiltinInstrument::drum_rack(daw_core::DrumRackState::default()));
        let _live = drum.compiled_graph_with_live(true).unwrap();
        let handle = drum.drum_rack_handles[&drum.instrument_key(1).unwrap()].clone();
        let mut params = handle.params();
        params.pads[0].gain = 0.123;
        handle.set_params(params);
        let before = std::sync::Arc::strong_count(&handle);
        let _offline = drum.compiled_graph_with_live(false).unwrap();
        assert_eq!(std::sync::Arc::strong_count(&handle), before);
        assert_eq!(handle.params().pads[0].gain, 0.123);
    }

    #[test]
    fn native_instrument_families_render_automation_identically_live_and_offline() {
        use daw_core::{AutomationSegment, rack_params::{DrumField, MultiSamplerParam}, sampler_params::SamplerParam};
        use daw_engine::multisample::ZoneSample;
        let sample_ref = SampleRef::File { path: "native-automation-fixture.wav".into() };
        let sfz = SampleRef::File { path: "native-automation-fixture.sfz".into() };
        let mut drum = daw_core::DrumRackState::default();
        drum.pads[0].sample = Some(sample_ref.clone());
        let mut fixtures: Vec<_> = daw_engine::NativeKind::ALL.into_iter().map(|kind| {
            (BuiltinInstrument::native(kind.bank(), kind.presets()[0].name, kind.default_values()), 0, 60)
        }).collect();
        fixtures.extend([
            (BuiltinInstrument::lnf1(*daw_engine::Lnf1Params::default().values()), daw_engine::Lnf1ParamId::OutputLevel as u16, 60),
            (BuiltinInstrument::sampler(SamplerState { sample: Some(sample_ref.clone()), ..Default::default() }), SamplerParam::Gain as u16, 60),
            (BuiltinInstrument::drum_rack(drum), DrumField::Gain.index(0).unwrap(), daw_core::DRUM_FIRST_NOTE),
            (BuiltinInstrument::multisampler(MultiSamplerState { sfz: Some(sfz.clone()), ..Default::default() }), MultiSamplerParam::Gain as u16, 60),
        ]);
        let pcm: Vec<i16> = (0..24_000).map(|i| (8_000.0 * (i as f32 * 0.057).sin()) as i16).collect();
        let stereo: Arc<[StereoFrame]> = pcm.iter().map(|&sample| {
            let value = f32::from(sample) / 32_768.0;
            StereoFrame { left: value, right: value }
        }).collect::<Vec<_>>().into();
        let regions = daw_core::sfz::parse_sfz("<region> sample=a.wav lokey=0 hikey=127", &mut |_| None)
            .unwrap().regions.into_iter().map(|region| (region, 0)).collect();
        let zone = ZoneSample { path: "a.wav".into(), frames: pcm.len(), data: pcm.into(), channels: 1, rate: 48_000, file_loop: None };
        let multisample = Arc::new(MultiSampleSet::from_parts("populated", regions, vec![zone]));
        let shaped = AutomationSegment::Curve { bend: 0.75.try_into().unwrap() };
        for (instrument, param, pitch) in fixtures {
            let uid = instrument.uid;
            let bank = instrument.bank.clone();
            let mut studio = studio_with(instrument);
            studio.view = View::Arrangement;
            studio.project.metronome_enabled = false;
            studio.project.tracks.truncate(1);
            studio.native_samples.set_rate(48_000);
            studio.native_samples.slots.insert(sample_ref.clone(), NativeSampleSlot::Ready(NativeSample {
                frames: stereo.clone(), peaks: native_sample_peaks(&stereo),
            }));
            studio.multi_samples.slots.insert(sfz.clone(), MultiSlot::Ready(multisample.clone()));
            let track = &mut studio.project.tracks[0];
            let track_id = track.id;
            track.muted = false;
            track.clips = vec![Clip {
                id: 713, start: MusicalTime::ZERO, duration: MusicalTime::from_ticks(PPQ),
                kind: ClipKind::Midi(MidiClip::new(vec![MidiNote { expression: None,
                    step: Default::default(),
                    pitch, start: MusicalTime::ZERO, duration: MusicalTime::from_ticks(PPQ), velocity: 100, muted: false,
                }])), scale_override: None, envelopes: Vec::new(), session_capture: None, take_id: None, groove: None,
                color: None,
            }];
            track.automation.clear();
            studio.show_native_instrument_lane(&egui::Context::default(), track_id, uid, param);
            let points = [(0, 0.98, shaped), (17, 0.15, AutomationSegment::Hold),
                (43, 0.8, shaped), (77, 0.3, AutomationSegment::Linear)];
            let lane = &mut studio.project.track_mut(track_id).unwrap().automation[0];
            for (tick, value, segment) in points {
                let index = lane.set_point(MusicalTime::from_ticks(tick), value);
                lane.points[index].segment = segment;
            }
            let schedule = studio.compiled_arrangement_schedule();
            assert_eq!(schedule.curves().len(), 1, "{bank}");
            let frame_count = studio.tick_to_frame(100);
            let render = |graph, schedule: &ArrangementSchedule| {
                let mut graph: daw_engine::AudioGraph = graph;
                graph.set_sequencer(ArrangementSequencer::new(schedule));
                let mut exported = Vec::new();
                daw_engine::offline::render_offline(graph, frame_count, &[], |chunk| {
                    exported.extend_from_slice(chunk);
                    Ok::<(), ()>(())
                }).unwrap();
                exported
            };
            let exported = render(studio.compiled_graph_with_live(false).unwrap(), &schedule);
            assert!(exported.iter().any(|sample| sample.abs() > 0.0001), "{bank} rendered silence");
            studio.project.track_mut(track_id).unwrap().automation[0].enabled = false;
            let manual = studio.compiled_arrangement_schedule();
            assert!(manual.curves().is_empty());
            assert_ne!(exported, render(studio.compiled_graph_with_live(false).unwrap(), &manual), "{bank} automation produced manual PCM");
            studio.project.track_mut(track_id).unwrap().automation[0].enabled = true;
            let mut graph = studio.compiled_graph_with_live(true).unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&schedule));
            let (mut controller, mut engine) = daw_engine::create_engine(graph);
            controller.seek_arrangement(0, 1).unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            let mut block = [0.0; 257 * 2];
            for (at, expected) in exported.chunks(block.len()).enumerate() {
                engine.process_interleaved(&mut block[..expected.len()], 2);
                for (offset, (&expected, &actual)) in expected.iter().zip(&block).enumerate() {
                    assert_eq!(expected.to_bits(), actual.to_bits(), "{bank} sample {}: {expected} vs {actual}", at * block.len() + offset);
                }
            }
        }
    }

    #[test]
    fn offline_multisampler_does_not_share_the_live_handle() {
        let sfz = SampleRef::File { path: "isolated-fixture.sfz".into() };
        let state = MultiSamplerState { sfz: Some(sfz.clone()), ..Default::default() };
        let mut studio = studio_with(BuiltinInstrument::multisampler(state));
        studio.multi_samples.slots.insert(sfz, MultiSlot::Ready(std::sync::Arc::new(MultiSampleSet::default())));
        let _live = studio.compiled_graph_with_live(true).unwrap();
        let handle = studio.multi_handles[&studio.instrument_key(1).unwrap()].clone();
        let before = std::sync::Arc::strong_count(&handle);
        let _offline = studio.compiled_graph_with_live(false).unwrap();
        assert_eq!(std::sync::Arc::strong_count(&handle), before);
    }
}
