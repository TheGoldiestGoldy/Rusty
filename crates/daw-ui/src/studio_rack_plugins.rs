// SPDX-License-Identifier: GPL-3.0-or-later
// The rack is still an ordinary compile-time graph. Its child workers use
// their persisted device IDs and the same isolated host as flat inserts.

#[derive(Clone, Copy)]
struct RackKeyRoute {
    track: u64,
    source: u64,
    node: u32,
    slot: usize,
}

struct RackPluginBuild<'a> {
    mode: PluginGraphMode,
    rate: u32,
    adopt: bool,
    primary: bool,
    keys: &'a mut Vec<RackKeyRoute>,
    planned: &'a mut Vec<u64>,
    previous: &'a mut HashMap<u64, LivePluginRuntime>,
    runtimes: &'a mut HashMap<u64, LivePluginRuntime>,
    controls: &'a mut HashMap<(u64, u64), u64>,
    manager: &'a mut PluginManager,
    error: &'a mut Option<String>,
}

impl RackPluginBuild<'_> {
    fn prepare(
        &mut self,
        track: &Track,
        insert: &ClapLiveInsert,
        id: u32,
        instrument: bool,
    ) -> Result<NodeSpec, String> {
        let mut node = if instrument {
            NodeSpec::midi(id)
        } else {
            NodeSpec::returns(id)
        };
        let apply_range = |node: &mut NodeSpec| {
            if instrument && track.pitch_bend_range != daw_core::DEFAULT_PITCH_BEND_RANGE {
                for channel in 0..16 {
                    node.apply_pitch_bend_range_on_channel(channel, track.pitch_bend_range);
                }
            }
        };
        if self.mode == PluginGraphMode::Disabled || !insert.enabled {
            apply_range(&mut node);
            return Ok(node);
        }
        if let Some(reason) = self.manager.blocked_reason(&insert.bundle) {
            if self.mode == PluginGraphMode::Offline {
                return Err(format!(
                    "offline export could not load a rack plug-in on '{}': {reason}",
                    track.name
                ));
            }
            apply_range(&mut node);
            return Ok(node);
        }
        let key = rack_live_adoption_key(insert, track.id, id, self.rate, instrument);
        let prepared = self.prepare_worker(insert, key, instrument);
        match prepared {
            Ok((mut effect, mut runtime)) => {
                node.latency_samples = effect.declared_latency_samples();
                if instrument {
                    node.source = Source::Silence;
                    node.state_key = runtime.rack_worker;
                    node.effects
                        .set_input_instrument(effect, node.latency_samples);
                } else {
                    if insert.sidechain.is_some() {
                        effect.set_sidechain_slot(daw_engine::effects::BUILTIN_KEY_SLOTS);
                    }
                    node.effects.add_live(effect);
                }
                runtime.adoption_key = key;
                runtime.track = track.id;
                runtime.rack_uid = Some(insert.uid);
                self.runtimes.insert(key, runtime);
                if self.primary && self.mode == PluginGraphMode::Realtime {
                    self.controls.insert((track.id, insert.uid), key);
                }
            }
            Err(error) if self.mode == PluginGraphMode::Offline => {
                return Err(format!(
                    "offline export could not load a rack plug-in on '{}': {error}",
                    track.name
                ));
            }
            Err(error) => {
                self.manager
                    .record_activation_failure(&insert.bundle, &error);
                *self.error = Some(format!("rack plug-in on '{}': {error}", track.name));
            }
        }
        // The live rack instrument now exists on `node.effects`; deliver the
        // configured RPN range after installing it instead of into the
        // temporary MidiSine that is discarded on the successful path.
        apply_range(&mut node);
        Ok(node)
    }

    fn record_keys(
        &mut self,
        track: &Track,
        rack: &DeviceRack,
        prepared: &daw_engine::graph::PreparedRack,
    ) {
        let mut keys = HashMap::new();
        rack.visit_audio_effects(&mut |effect| {
            if effect.enabled
                && matches!(effect.kind,BuiltinEffectKind::Compressor | BuiltinEffectKind::Gate)
                && let Some(key) = &effect.sidechain
            {
                keys.insert(effect.uid, (key.source_track, 0));
            }
        });
        rack.visit_plugins(&mut |insert, instrument| {
            if !instrument
                && insert.enabled
                && self.mode != PluginGraphMode::Disabled
                && let Some(key) = &insert.sidechain
            {
                keys.insert(
                    insert.uid,
                    (key.source_track, daw_engine::effects::BUILTIN_KEY_SLOTS),
                );
            }
        });
        self.keys
            .extend(prepared.insert_nodes.iter().filter_map(|insert| {
                let &(source, slot) = keys.get(&insert.device)?;
                Some(RackKeyRoute {
                    track: track.id,
                    source,
                    node: insert.node,
                    slot,
                })
            }));
    }

    fn prepare_worker(
        &mut self,
        insert: &ClapLiveInsert,
        key: u64,
        instrument: bool,
    ) -> Result<(LivePluginEffect, LivePluginRuntime), PluginActivationFailure> {
        if self.adopt
            && let Some(runtime) = self.previous.remove(&key)
            && !runtime.bridge.is_finished()
        {
            self.planned.push(key);
            let effect = live_adoption_placeholder(
                runtime.rack_worker,
                insert.uid,
                runtime.control.latency_samples(),
                runtime.bridge_delay_blocks,
            );
            return Ok((effect, runtime));
        }
        let offline = self.mode == PluginGraphMode::Offline;
        let (mut effect, _, mut runtime) =
            prepare_live_plugin_with_transport(insert, self.rate, instrument, offline, false)?;
        // The lookup key identifies the saved placement. A different worker
        // must never inherit an old graph's voice state at that placement.
        static WORKERS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        runtime.rack_worker = WORKERS.fetch_add(1, Ordering::Relaxed);
        effect.set_runtime_key(runtime.rack_worker);
        Ok((effect, runtime))
    }
}

#[cfg(test)]
mod rack_plugin_studio_tests {
    use super::*;
    use daw_core::device_rack::{MacroMapping, RackChain};

    #[test]
    fn saved_rack_plugin_macro_uses_the_worker_and_the_compensated_export() {
        super::plugin_param_tests::with_fixture(|bundle| {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.view = View::Arrangement;
            studio.project = Project::new("External rack", Tempo::default());
            studio.project.metronome_enabled = false;
            let mut track = Track::new(1, "Plugin branch", TrackKind::Audio);
            let mut insert = super::plugin_param_tests::fixture_insert(bundle);
            insert.uid = 12;
            let mut wet = RackChain::new(11);
            wet.devices.push(RackDevice::Plugin(Box::new(insert)));
            let mut rack = DeviceRack {
                uid: 10,
                kind: RackKind::Audio,
                selector: 0,
                chains: vec![wet, RackChain::new(13)],
                macros: Default::default(),
            };
            rack.macros[0].mappings.push(MacroMapping {
                target: MacroTarget::Plugin { uid: 12, param: 7 },
                min: 0.5,
                max: 1.0,
            });
            let step_ticks = daw_core::time::PPQ / 2;
            let mut lane = daw_core::AutomationLane::new(AutomationTarget::DeviceParam {
                device_uid: 10,
                param: 0,
            });
            lane.set_point(MusicalTime::ZERO, 0.0);
            lane.set_point(MusicalTime::from_ticks(step_ticks), 0.0);
            lane.set_point(MusicalTime::from_ticks(step_ticks + 1), 1.0);
            track.automation.push(lane);
            track.racks.push(rack);
            track.device_chain = Some(daw_core::TrackDeviceChain {
                effects: vec![TrackEffectRef::Rack(10)],
                ..Default::default()
            });
            studio.project.tracks.push(track);
            studio.project = daw_core::load_project_bytes(
                &daw_core::project_to_json(&studio.project, true).unwrap(),
            )
            .unwrap()
            .project;

            let compiled = studio.compiled_plugin_export_graph().unwrap();
            assert_eq!(compiled.runtimes.len(), 1);
            assert_eq!(
                compiled.runtimes.values().next().unwrap().rack_uid,
                Some(12)
            );
            let delay = daw_engine::live_plugin::LIVE_DELAY as u64;
            assert_eq!(compiled.latency_frames, delay);
            assert_eq!(compiled.graph.node_output_latency(MASTER_ID), Some(delay));
            let schedule = studio.compiled_arrangement_schedule();
            let step = studio.tick_to_frame(step_ticks + 1);
            let mut samples = Vec::new();
            stream_export(compiled, &schedule, 0, step + 512, true, |part| {
                samples.extend_from_slice(part);
                Ok(())
            })
            .unwrap();
            let (before, after) = samples.split_at(step as usize * 2);
            assert!(before.iter().all(|sample| sample.abs() < 1e-6));
            assert!(after.iter().all(|sample| *sample > 0.5));
        });
    }

    #[test]
    fn external_instrument_rack_filters_notes_and_only_inherits_its_running_worker() {
        let Some((_worker, bundle)) = super::live_clap_tests::lv2_fixture() else {
            eprintln!("skipped: the LV2 fixture needs the worker and development headers");
            return;
        };
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("External instrument rack", Tempo::default());
        studio.project.metronome_enabled = false;
        let mut track = Track::new(1, "Keys", TrackKind::Midi);
        let mut chain = RackChain::new(11);
        chain.key_zone = Some([61, 127]);
        chain.velocity_zone = Some([80, 127]);
        chain.instrument = Some(RackInstrument::Plugin(Box::new(ClapLiveInsert {
            uid: 12,
            bundle,
            class_id: "urn:rusty:test:lv2:instrument".into(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        })));
        track.racks.push(DeviceRack {
            uid: 10,
            kind: RackKind::Instrument,
            selector: 0,
            chains: vec![chain],
            macros: Default::default(),
        });
        track.device_chain = Some(daw_core::TrackDeviceChain {
            instrument_rack: Some(10),
            ..Default::default()
        });
        let spacing = PPQ / 8;
        let note = |pitch, velocity, index| daw_core::MidiNote { expression: None,
            step: Default::default(),
            pitch,
            velocity,
            start: MusicalTime::from_ticks(spacing * index),
            duration: MusicalTime::from_ticks(spacing),
            muted: false,
        };
        track.clips.push(Clip {
            id: 2,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(spacing * 4),
            kind: ClipKind::Midi(daw_core::MidiClip::new(vec![
                note(56, 100, 0),
                note(72, 60, 1),
                note(74, 100, 2),
            ])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.project.tracks.push(track);
        let compiled = studio.compiled_plugin_export_graph().unwrap();
        assert_eq!(compiled.runtimes.len(), 1);
        assert!(compiled.runtimes.values().next().unwrap().instrument);
        let schedule = studio.compiled_arrangement_schedule();
        let frames = studio.tick_to_frame(spacing * 4);
        let mut samples = Vec::new();
        stream_export(compiled, &schedule, 0, frames, true, |part| {
            samples.extend_from_slice(part);
            Ok(())
        })
        .unwrap();
        let at = |i| studio.tick_to_frame(spacing * i) as usize * 2;
        assert!(samples[..at(2)].iter().all(|sample| sample.abs() < 1e-6));
        assert!(samples[at(2)..at(3)].iter().all(|sample| *sample > 0.1));
        assert!(samples[at(3)..].iter().all(|sample| sample.abs() < 1e-6));

        let first = studio.compiled_graph().unwrap();
        let graph_keys = first.node_keys();
        let key = studio.live_rack_plugin_controls[&(1, 12)];
        let instance = studio.live_plugin_runtimes[&key].rack_worker;
        let successor = studio
            .compiled_graph_with_plugins(PluginGraphMode::Realtime, true)
            .unwrap();
        assert_eq!(studio.planned_live_adoptions, vec![key]);
        assert_eq!(studio.live_plugin_runtimes[&key].rack_worker, instance);
        assert_eq!(successor.node_keys(), graph_keys);
        let (mut control, mut engine) = daw_engine::create_engine(first);
        assert!(control.replace_graph_live(successor, 1).is_ok());
        engine.process_interleaved(&mut [0.0; 1024], 2);
        assert!(!studio.live_plugin_runtimes[&key].bridge.is_finished());

        let replacement = studio.compiled_graph().unwrap();
        assert_ne!(studio.live_plugin_runtimes[&key].rack_worker, instance);
        assert_ne!(replacement.node_keys(), graph_keys);
        assert!(control.replace_graph_live(replacement, 2).is_ok());
        engine.process_interleaved(&mut [0.0; 1024], 2);
        drop(engine);
        drop(control);
        let _ = finish_offline_plugins(std::mem::take(&mut studio.live_plugin_runtimes));
    }

    #[test]
    fn external_rack_preset_restores_state_and_missing_bundle_recall_is_atomic() {
        super::plugin_param_tests::with_fixture(|bundle| {
            let mut insert = super::plugin_param_tests::fixture_insert(bundle.clone());
            insert.uid = 12;
            let (mut effect, control, runtime) =
                prepare_offline_plugin(&insert, 48_000, false).unwrap();
            let bytes = capture_after_parameter_replay(
                &mut effect,
                &control,
                runtime.bridge_delay_blocks,
                &[(7, 1.0)],
                Duration::from_secs(2),
            )
            .unwrap();
            drop(effect);
            runtime.bridge.join().unwrap();
            let state = daw_core::plugin_state::PluginStateBlob::from_bytes(
                FORMAT_CLAP,
                insert.class_id.clone(),
                48_000,
                &bytes,
            )
            .unwrap();
            insert.state = Some(state.clone());
            let mut chain = RackChain::new(11);
            chain.devices.push(RackDevice::Plugin(Box::new(insert)));
            let rack = DeviceRack {
                uid: 10,
                kind: RackKind::Audio,
                selector: 0,
                chains: vec![chain],
                macros: Default::default(),
            };
            let mut studio = Studio::with_sample_rate(48_000);
            studio.view = View::Arrangement;
            studio.project = Project::new("External rack preset", Tempo::default());
            studio.project.metronome_enabled = false;
            studio
                .project
                .tracks
                .push(Track::new(1, "Audio", TrackKind::Audio));
            studio.selected_track = Some(1);
            studio
                .insert_rack_from_library(
                    &daw_core::preset::rack_preset(&rack, "Saved plug-in"),
                    "worker preset".into(),
                    None,
                )
                .unwrap();
            let recalled = &studio.project.tracks[0].racks[0];
            let rack_uid = recalled.uid;
            let RackDevice::Plugin(child) = &recalled.chains[0].devices[0] else {
                panic!("a recalled plug-in")
            };
            assert_ne!(child.uid, 12);
            assert_eq!(child.state.as_ref(), Some(&state));
            let compiled = studio.compiled_plugin_export_graph().unwrap();
            let schedule = studio.compiled_arrangement_schedule();
            stream_export(compiled, &schedule, 0, 256, true, |samples| {
                assert!(samples.iter().all(|sample| *sample > 0.5));
                Ok(())
            })
            .unwrap();

            let before = daw_core::project_to_json(&studio.project, false).unwrap();
            let mut unresolved = rack;
            let RackDevice::Plugin(child) = &mut unresolved.chains[0].devices[0] else {
                panic!("a saved plug-in")
            };
            child.bundle = bundle.with_extension("missing.clap");
            studio.dirty = false;
            studio.fx_rebuild_pending = false;
            let error = studio
                .insert_rack_from_library(
                    &daw_core::preset::rack_preset(&unresolved, "Missing plug-in"),
                    "missing worker preset".into(),
                    None,
                )
                .unwrap_err();
            assert!(error.contains("rack preset needs the plug-in"), "{error}");
            assert_eq!(
                daw_core::project_to_json(&studio.project, false).unwrap(),
                before
            );
            assert_eq!(
                studio.presets.current[&PresetTarget::Rack {
                    track: 1,
                    uid: rack_uid
                }
                .key()]
                    .id,
                "worker preset"
            );
            assert!(!studio.dirty && !studio.fx_rebuild_pending);
        });
    }

    #[test]
    fn channel_plugin_picker_targets_the_rack_branch_and_maps_the_child() {
        super::plugin_param_tests::with_fixture(|bundle| {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project = Project::new("Channel rack", Tempo::default());
            studio
                .project
                .tracks
                .push(Track::new(1, "Audio", TrackKind::Audio));
            let rack_uid = studio
                .project
                .insert_rack_preset(
                    1,
                    &DeviceRack {
                        uid: 10,
                        kind: RackKind::Audio,
                        selector: 0,
                        chains: vec![RackChain::new(11)],
                        macros: Default::default(),
                    },
                )
                .unwrap();
            let chain = studio.project.tracks[0].racks[0].chains[0].uid;
            studio
                .apply_rack_edit(
                    1,
                    rack_uid,
                    RackEdit::ChoosePlugin {
                        chain,
                        instrument: false,
                    },
                )
                .unwrap();
            let target = studio.plugin_windows.picker_rack.unwrap();
            assert_eq!(target.track_id, 1);
            assert!(studio.plugin_windows.picker && !studio.dirty && !studio.fx_rebuild_pending);
            let class = PluginClass {
                id: "org.rusty.test.dc-param".into(),
                name: "Fixture".into(),
                vendor: "Rusty".into(),
                version: "1".into(),
                category: "audio-effect".into(),
            };
            studio.insert_plugin_class(target, bundle, &class);
            assert!(studio.dirty && studio.fx_rebuild_pending);
            assert!(studio.project.tracks[0].live_inserts.is_empty());
            let RackDevice::Plugin(plugin) =
                &studio.project.tracks[0].racks[0].chains[0].devices[0]
            else {
                panic!("a branch plug-in")
            };
            let uid = plugin.uid;
            let mapped = MacroTarget::Plugin { uid, param: 7 };
            studio
                .apply_rack_edit(
                    1,
                    rack_uid,
                    RackEdit::Assign {
                        control: 0,
                        target: mapped,
                    },
                )
                .unwrap();
            assert_eq!(
                studio.project.tracks[0].racks[0].macros[0].mappings[0].target,
                mapped
            );
            let compiled = studio.compiled_plugin_export_graph().unwrap();
            assert_eq!(
                compiled.runtimes.values().next().unwrap().rack_uid,
                Some(uid)
            );
            discard_plugin_export(compiled);
        });
    }

    #[test]
    fn nested_external_key_is_sample_aligned_and_reverse_cycle_is_dropped() {
        super::plugin_param_tests::with_fixture(|bundle| {
            let root = std::env::temp_dir().join(format!("rusty-rack-key-{}", std::process::id()));
            fs::create_dir_all(&root).unwrap();
            let pulses = [20, 200, 300];
            let write = |name, left, right| {
                let path = root.join(name);
                let mut file = hound::WavWriter::create(
                    &path,
                    hound::WavSpec {
                        channels: 2,
                        sample_rate: 48_000,
                        bits_per_sample: 32,
                        sample_format: hound::SampleFormat::Float,
                    },
                )
                .unwrap();
                for frame in 0..512 {
                    for sample in [left, right] {
                        file.write_sample(if pulses.contains(&frame) {
                            sample
                        } else {
                            0.0_f32
                        })
                        .unwrap();
                    }
                }
                file.finalize().unwrap();
                path
            };
            let mut studio = Studio::with_sample_rate(48_000);
            studio.view = View::Arrangement;
            studio.project = Project::new("Keyed rack", Tempo::default());
            studio.project.metronome_enabled = false;
            studio.add_audio(write("target.wav", 0.125, 0.0));
            let target = studio.selected_track.unwrap();
            studio.add_audio(write("key.wav", 0.0, 0.25));
            let key = studio.selected_track.unwrap();
            studio.project.track_mut(key).unwrap().muted = true;
            let mut insert = super::plugin_param_tests::fixture_insert(bundle);
            insert.uid = 12;
            insert.class_id = "org.rusty.test.sidechain".into();
            insert.sidechain = Some(daw_core::SidechainConfig::new(key));
            let rack = |uid, chain, device| {
                let mut chain = RackChain::new(chain);
                chain.devices.push(device);
                DeviceRack {
                    uid,
                    kind: RackKind::Audio,
                    selector: 0,
                    chains: vec![chain],
                    macros: Default::default(),
                }
            };
            let nested = rack(13, 14, RackDevice::Plugin(Box::new(insert)));
            let target_track = studio.project.track_mut(target).unwrap();
            target_track
                .racks
                .push(rack(10, 11, RackDevice::Rack(Box::new(nested))));
            target_track.device_chain = Some(daw_core::TrackDeviceChain {
                effects: vec![TrackEffectRef::Rack(10)],
                ..Default::default()
            });
            studio.project = daw_core::load_project_bytes(
                &daw_core::project_to_json(&studio.project, false).unwrap(),
            )
            .unwrap()
            .project;
            let compiled = studio.compiled_plugin_export_graph().unwrap();
            let schedule = studio.compiled_arrangement_schedule();
            let mut samples = Vec::new();
            stream_export(compiled, &schedule, 0, 512, true, |part| {
                samples.extend_from_slice(part);
                Ok(())
            })
            .unwrap();
            for (frame, sample) in samples.chunks_exact(2).enumerate() {
                if pulses.contains(&frame) {
                    assert!(
                        (sample[0] - 0.125).abs() < 1e-5,
                        "main {sample:?} at {frame}"
                    );
                    assert!((sample[1] - 0.5).abs() < 1e-5, "key {sample:?} at {frame}");
                } else {
                    assert_eq!(sample, [0.0, 0.0]);
                }
            }

            let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
            comp.uid = 22;
            comp.sidechain = Some(daw_core::SidechainConfig::new(target));
            let key_track = studio.project.track_mut(key).unwrap();
            key_track
                .racks
                .push(rack(20, 21, RackDevice::Builtin(Box::new(comp))));
            key_track.device_chain = Some(daw_core::TrackDeviceChain {
                effects: vec![TrackEffectRef::Rack(20)],
                ..Default::default()
            });
            let compiled = studio.compiled_plugin_export_graph().unwrap();
            let target_bus = Studio::live_audio_bus_node(target).unwrap();
            let key_bus = Studio::live_audio_bus_node(key).unwrap();
            assert!(
                compiled
                    .graph
                    .has_sidechain(key_bus, GraphBuilder::rack_insert_node(target_bus, 12))
            );
            assert!(
                !compiled
                    .graph
                    .has_sidechain(target_bus, GraphBuilder::rack_insert_node(key_bus, 22))
            );
            discard_plugin_export(compiled);
            fs::remove_dir_all(root).unwrap();
        });
    }
}
