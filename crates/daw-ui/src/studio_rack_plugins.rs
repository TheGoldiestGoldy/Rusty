// SPDX-License-Identifier: GPL-3.0-or-later
// The rack is still an ordinary compile-time graph. Its child workers use
// their persisted device IDs and the same isolated host as flat inserts.

struct RackPluginBuild<'a> {
    mode: PluginGraphMode,
    rate: u32,
    adopt: bool,
    primary: bool,
    planned: &'a mut Vec<u64>,
    previous: &'a mut HashMap<u64, LivePluginRuntime>,
    runtimes: &'a mut HashMap<u64, LivePluginRuntime>,
    controls: &'a mut HashMap<(u64, u64), u64>,
    manager: &'a mut PluginManager,
    error: &'a mut Option<String>,
}

impl RackPluginBuild<'_> {
    fn prepare_effect(
        &mut self,
        track: &Track,
        insert: &ClapLiveInsert,
        id: u32,
    ) -> Result<NodeSpec, String> {
        let mut node = NodeSpec::returns(id);
        if self.mode == PluginGraphMode::Disabled || !insert.enabled {
            return Ok(node);
        }
        if let Some(reason) = self.manager.blocked_reason(&insert.bundle) {
            if self.mode == PluginGraphMode::Offline {
                return Err(format!(
                    "offline export could not load a rack plug-in on '{}': {reason}",
                    track.name
                ));
            }
            return Ok(node);
        }
        let key = rack_live_adoption_key(insert, track.id, id, self.rate, false);
        let adopting = self.adopt
            && self
                .previous
                .get(&key)
                .is_some_and(|runtime| !runtime.bridge.is_finished());
        let prepared = if self.mode == PluginGraphMode::Offline {
            prepare_offline_plugin(insert, self.rate, false).map_err(PluginActivationFailure::from)
        } else {
            Studio::prepare_live_insert_with_key(
                self.previous,
                insert,
                key,
                false,
                self.rate,
                self.adopt,
            )
        };
        match prepared {
            Ok((mut effect, _, mut runtime)) => {
                if adopting {
                    self.planned.push(key);
                }
                node.latency_samples = effect.declared_latency_samples();
                node.effects.add_live(effect);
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
        Ok(node)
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
}
