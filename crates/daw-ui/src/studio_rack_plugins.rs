// SPDX-License-Identifier: GPL-3.0-or-later
// The rack is still an ordinary compile-time graph. Its child workers use
// their persisted device IDs and the same isolated host as flat inserts.

use super::*;

#[derive(Clone, Copy)]
pub(super) struct RackKeyRoute {
    pub(super) track: u64,
    pub(super) source: u64,
    pub(super) node: u32,
    pub(super) slot: usize,
}

pub(super) struct RackPluginBuild<'a> {
    pub(super) mode: PluginGraphMode,
    pub(super) rate: u32,
    pub(super) adopt: bool,
    pub(super) primary: bool,
    pub(super) keys: &'a mut Vec<RackKeyRoute>,
    pub(super) warm: &'a mut PluginStarts,
    pub(super) planned: &'a mut Vec<u64>,
    pub(super) previous: &'a mut HashMap<u64, LivePluginRuntime>,
    pub(super) runtimes: &'a mut HashMap<u64, LivePluginRuntime>,
    pub(super) controls: &'a mut HashMap<(u64, u64), u64>,
    pub(super) manager: &'a mut PluginManager,
    pub(super) error: &'a mut Option<String>,
}

impl RackPluginBuild<'_> {
    pub(super) fn prepare(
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
        let prepared = self.prepare_worker(track.id, insert, key, instrument);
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

    pub(super) fn record_keys(
        &mut self,
        track: &Track,
        rack: &DeviceRack,
        prepared: &daw_engine::graph::PreparedRack,
    ) {
        let mut keys = HashMap::new();
        rack.visit_audio_effects(&mut |effect| {
            if effect.enabled
                && matches!(
                    effect.kind,
                    BuiltinEffectKind::Compressor | BuiltinEffectKind::Gate
                )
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
        track: u64,
        insert: &ClapLiveInsert,
        key: u64,
        instrument: bool,
    ) -> Result<(LivePluginEffect, LivePluginRuntime), PluginActivationFailure> {
        if self.adopt
            && let Some(runtime) = self.previous.remove(&key)
            && !runtime.bridge.is_finished()
        {
            self.planned.push(key);
            runtime.continues.replace(insert.state.clone());
            let effect = live_adoption_placeholder(
                runtime.rack_worker,
                insert.uid,
                runtime.control.latency_samples(),
                runtime.bridge_delay_blocks,
            );
            return Ok((effect, runtime));
        }
        let offline = self.mode == PluginGraphMode::Offline;
        let identity = plugin_identity(insert, track, None, instrument, self.rate);
        let started = if offline {
            let values = self.warm.kept.values(track, insert);
            prepare_offline_plugin_with(insert, self.rate, instrument, values)
        } else {
            self.warm.take(identity, insert).unwrap_or_else(|| {
                prepare_live_plugin_with_transport(
                    insert,
                    self.rate,
                    instrument,
                    false,
                    false,
                    plugin_limits_on(),
                )
            })
        };
        let (mut effect, _, mut runtime) = started?;
        runtime.identity = identity;
        runtime.continues.replace(insert.state.clone());
        if !offline {
            runtime.hand_over(self.warm.kept.values(track, insert));
        }
        // The lookup key identifies the saved placement. A different worker
        // must never inherit an old graph's voice state at that placement.
        static WORKERS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        runtime.rack_worker = WORKERS.fetch_add(1, Ordering::Relaxed);
        effect.set_runtime_key(runtime.rack_worker);
        Ok((effect, runtime))
    }
}

#[cfg(test)]
#[path = "studio_rack_plugin_studio_tests.rs"]
mod rack_plugin_studio_tests;
