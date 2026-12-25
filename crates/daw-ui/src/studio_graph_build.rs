// SPDX-License-Identifier: GPL-3.0-or-later
// One build of the audio graph. `Studio::compiled_export_routing` runs the
// steps in this order: `begin_graph`, `build_buses`, the MIDI and audio
// tracks, `build_input_taps`, `build_sends`, `finish_graph`. The order in
// which nodes and routes are added decides the order of the graph, so a step
// must not move. `studio_graph_build_tests.rs` checks it.

use super::*;

/// The unfinished graph and what its steps tell each other. Only
/// `finish_graph` hands routes and readers to `Studio`, so a build
/// that stops early leaves the playing routes alone.
///
/// Fields drop from top to bottom. The builder must come before
/// `previous_runtimes`, so that a refused graph lets go of its plug-in effects
/// before the workers that no insert took over.
pub(super) struct GraphBuild {
    live_pad_routes: Vec<LivePadRoute>,
    live_routes: Vec<LiveRoute>,
    /// The inlet of a bus whose rack runs before its fader. The fader keeps
    /// its ID for sends, meters and selection.
    rack_bus_inputs: HashMap<u32, u32>,
    /// `(node, pad, source track, destination track)`.
    pad_output_routes: Vec<(u32, u8, u64, u64)>,
    /// In project order: route order decides the graph's node order.
    return_nodes: Vec<(u64, u32)>,
    /// Post-fader endpoints for each channel. Audio tracks may have two
    /// source nodes (clip/session lane and input monitor) or one shared
    /// plug-in bus; both cases feed returns without duplicating sound.
    pub(super) send_nodes: HashMap<u64, Vec<u32>>,
    /// Mixed audio racks run on the shared bus. Keep separate source nodes
    /// for pre-FX input taps, but route sidechain keys via the rack.
    pub(super) shared_effect_nodes: HashMap<u64, Vec<u32>>,
    pub(super) rack_key_routes: Vec<RackKeyRoute>,
    /// External inserts live on a different node than built-in effects on
    /// some audio tracks; their keys need their own target list.
    pub(super) plugin_key_nodes: HashMap<u64, Vec<u32>>,
    /// Nodes carrying each track's effect rack: sidechain sources and targets.
    pub(super) key_nodes: HashMap<u64, Vec<u32>>,
    pub(super) routes: Vec<(u32, u32)>,
    pub(super) builder: GraphBuilder,
    pub(super) trace_readers: Vec<(u64, SessionTraceReader)>,
    pub(super) clock: Option<Arc<daw_engine::session::SessionClock>>,
    /// Running workers an unchanged insert may take over.
    pub(super) previous_runtimes: HashMap<u64, LivePluginRuntime>,
    // Offline nodes for a track share a graph-private parameter bank.
    // They must never publish into the live UI/audio handles.
    offline_multi_handles: HashMap<InstrumentKey, MultiSamplerHandle>,
    offline_sampler_handles: HashMap<InstrumentKey, SamplerHandle>,
    offline_drum_handles: HashMap<InstrumentKey, DrumRackHandle>,
    offline_native_handles: HashMap<InstrumentKey, daw_engine::NativeParamHandle>,
    offline_lnf1_handles: HashMap<InstrumentKey, Lnf1ParamHandle>,
    pub(super) spatial_budget: SpatialBuildBudget,
    opening_meter: TimeSignature,
    pub(super) rack_tempo: daw_engine::beat_effects::RackTempo,
    plugin_mode: PluginGraphMode,
    adopt: bool,
    session: bool,
}

impl Studio {
    /// Start a graph with the project's timeline and the metronome.
    pub(super) fn begin_graph(
        &self,
        plugin_mode: PluginGraphMode,
        adopt: bool,
        session: bool,
        spatial_budget: SpatialBuildBudget,
        previous_runtimes: HashMap<u64, LivePluginRuntime>,
        clock: Option<Arc<daw_engine::session::SessionClock>>,
    ) -> Result<GraphBuild, String> {
        let mut builder = GraphBuilder::new(self.sample_rate);
        let click_source = builder
            .project_timeline(
                &self.project.tempo_map,
                self.project.time_signature,
                &self.project.meter_changes,
            )
            .map_err(|err| format!("cannot compile project timeline: {err:?}"))?;
        let bpm = self
            .project
            .tempo_map
            .tempo_at(MusicalTime::ZERO)
            .map_or(120.0, |tempo| tempo.bpm());
        // DELAY and FILTER LFO sync to the opening tempo; a tempo change
        // rebuilds the graph.
        let opening_meter = self.opening_time_signature();
        let rack_tempo = daw_engine::beat_effects::RackTempo {
            bpm: bpm as f32,
            quarters_per_bar: opening_meter.numerator as f32 * 4.0
                / opening_meter.denominator.max(1) as f32,
        };
        let mut click = NodeSpec::audio(METRONOME_ID, click_source);
        click.gain = if self.project.metronome_enabled {
            self.project.metronome_volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        builder.add_node(click);
        Ok(GraphBuild {
            live_pad_routes: Vec::new(),
            live_routes: Vec::new(),
            rack_bus_inputs: HashMap::new(),
            pad_output_routes: Vec::new(),
            return_nodes: Vec::new(),
            send_nodes: HashMap::new(),
            shared_effect_nodes: HashMap::new(),
            rack_key_routes: Vec::new(),
            plugin_key_nodes: HashMap::new(),
            key_nodes: HashMap::new(),
            routes: vec![(METRONOME_ID, MASTER_ID)],
            builder,
            trace_readers: Vec::new(),
            clock,
            previous_runtimes,
            offline_multi_handles: HashMap::new(),
            offline_sampler_handles: HashMap::new(),
            offline_drum_handles: HashMap::new(),
            offline_native_handles: HashMap::new(),
            offline_lnf1_handles: HashMap::new(),
            spatial_budget,
            opening_meter,
            rack_tempo,
            plugin_mode,
            adopt,
            session,
        })
    }

    /// Group buses and return channels compile alike: a bus node with the
    /// channel's effects and plug-ins, routed to a parent bus or master.
    pub(super) fn build_buses(&mut self, build: &mut GraphBuild) -> Result<(), String> {
        let enable_live = build.plugin_mode == PluginGraphMode::Realtime;
        let enable_plugins = build.plugin_mode != PluginGraphMode::Disabled;
        for group in self
            .project
            .tracks
            .iter()
            .filter(|t| matches!(t.kind, TrackKind::Group | TrackKind::Return))
        {
            let node_id = if group.kind == TrackKind::Return {
                Self::return_node(group.id)?
            } else {
                Self::group_node(group.id)?
            };
            let mut bus = NodeSpec::returns(node_id);
            bus.gain = self.project.source_gain(group);
            bus.pan = group.pan;
            let expanded_rack = rack_uses_expanded_graph(group);
            let serial_effects = (!group.racks.is_empty() && !expanded_rack)
                .then(|| flatten_native_rack_chain(group));
            if expanded_rack {
                let input = compile_native_rack_bus(
                    &mut build.builder,
                    group,
                    &mut self.effect_params,
                    self.sample_rate,
                    build.rack_tempo,
                    enable_live,
                    node_id,
                    &mut build.spatial_budget,
                    &mut RackPluginBuild {
                        mode: build.plugin_mode,
                        rate: self.sample_rate,
                        adopt: build.adopt,
                        primary: true,
                        keys: &mut build.rack_key_routes,
                        warm: &mut self.plugin_starts,
                        planned: &mut self.planned_live_adoptions,
                        previous: &mut build.previous_runtimes,
                        runtimes: &mut self.live_plugin_runtimes,
                        controls: &mut self.live_plugin_controls,
                        manager: &mut self.plugin_manager,
                        error: &mut self.error,
                    },
                )?;
                build.rack_bus_inputs.insert(node_id, input);
            } else {
                bus.effects = effect_rack(
                    &mut self.effect_params,
                    enable_live,
                    group.id,
                    serial_effects.as_deref().unwrap_or(&group.effects),
                    self.sample_rate,
                    build.rack_tempo,
                    &mut build.spatial_budget,
                )?;
            }
            if enable_plugins {
                let mut latency = 0;
                for (index, insert) in group.live_inserts.iter().enumerate() {
                    if !insert.enabled
                        || self.plugin_manager.blocked_reason(&insert.bundle).is_some()
                    {
                        continue;
                    }
                    let prepared = if build.plugin_mode == PluginGraphMode::Offline {
                        Self::prepare_offline_insert(
                            insert,
                            group.id,
                            index,
                            node_id,
                            false,
                            self.sample_rate,
                        )
                    } else {
                        Self::prepare_live_insert(
                            &mut self.plugin_starts,
                            &mut build.previous_runtimes,
                            insert,
                            group.id,
                            index,
                            node_id,
                            false,
                            self.sample_rate,
                            build.adopt,
                        )
                    };
                    match prepared {
                        Ok((mut effect, _, runtime)) => {
                            latency += effect.declared_latency_samples();
                            Self::register_live_insert(
                                &mut self.live_plugin_runtimes,
                                &mut self.live_plugin_controls,
                                group.id,
                                index,
                                runtime,
                                true,
                            );
                            if insert.sidechain.is_some()
                                && let Some(slot) = plugin_key_slot(group, index)
                            {
                                effect.set_sidechain_slot(slot);
                            }
                            bus.effects.add_live(effect);
                        }
                        Err(err) => {
                            if build.plugin_mode == PluginGraphMode::Offline {
                                return Err(format!(
                                    "offline export could not load plug-in on '{}': {err}",
                                    group.name
                                ));
                            }
                            eprintln!("Rusty skipped unavailable group plug-in: {err}");
                            self.plugin_manager
                                .record_activation_failure(&insert.bundle, &err);
                            self.live_plugin_errors
                                .insert((group.id, insert.uid), err.message);
                        }
                    }
                }
                bus.latency_samples = latency;
            }
            if serial_effects.is_none()
                && let Some(chain) = &group.device_chain
            {
                bus.effects.reorder_effects(&chain.effects);
            }
            build.builder.add_node(bus);
            build.key_nodes.entry(group.id).or_default().push(node_id);
            build
                .plugin_key_nodes
                .entry(group.id)
                .or_default()
                .push(node_id);
            if group.kind == TrackKind::Return {
                build.return_nodes.push((group.id, node_id));
            } else {
                build.send_nodes.insert(group.id, vec![node_id]);
            }
            let destination = self
                .project
                .group_of(group)
                .map(|parent| Self::group_node(parent.id))
                .transpose()?
                .unwrap_or(MASTER_ID);
            build.routes.push((node_id, destination));
        }
        Ok(())
    }

    /// A MIDI track: the live monitor node and, with a clock, a node that
    /// plays its Session clips. `lane` is the track's place in the project.
    pub(super) fn build_midi_track(
        &mut self,
        build: &mut GraphBuild,
        lane: usize,
        destination: u32,
    ) -> Result<(), String> {
        let plugin_mode = build.plugin_mode;
        let enable_live = plugin_mode == PluginGraphMode::Realtime;
        let enable_plugins = plugin_mode != PluginGraphMode::Disabled;
        let adopt = build.adopt;
        let session = build.session;
        let track = &self.project.tracks[lane];
        // The track node is the dedicated live-MIDI monitor. In
        // Session one more node, the lane, plays every slot clip
        // of the track with one instrument and one effect chain.
        let mut nodes = vec![(Self::track_midi_node(track.id)?, None)];
        if session
            && let Some(clock) = &build.clock
            && !track.session_slots.is_empty()
        {
            let pads = track_pad_grooves(track);
            let voices = track
                .session_slots
                .iter()
                .map(|(&scene, clip)| {
                    let groove = self.clip_groove_plan(clip);
                    let (launch, row, scene) = self.session_launch_of(clip, scene);
                    daw_engine::session::SessionVoice::new_grooved(
                        clip,
                        groove.as_ref(),
                        pads.as_ref(),
                        &self.project.tempo_map,
                    )
                    .with_launch(launch, row, scene)
                    .with_envelopes(self.session_clip_envelopes(track, clip))
                })
                .collect();
            let mut session_lane = Self::session_lane(
                &mut self.session_meters,
                self.session_active
                    .get(&track.id)
                    .map(|&clip| (clip, self.playhead_frame)),
                clock,
                lane,
                voices,
                self.project.follow_seed(),
            );
            if enable_live {
                build
                    .trace_readers
                    .push((track.id, session_lane.enable_performance_trace()));
            }
            nodes.push((Self::session_midi_node(track.id)?, Some(session_lane)));
        } else if let Some(clock) = &build.clock
            && !session
        {
            let clips = self.performance_clips(track);
            if !clips.is_empty() {
                let pads = track_pad_grooves(track);
                let voices = clips
                    .iter()
                    .map(|clip| {
                        let groove = self.clip_groove_plan(clip);
                        daw_engine::session::SessionVoice::new_grooved(
                            clip,
                            groove.as_ref(),
                            pads.as_ref(),
                            &self.project.tempo_map,
                        )
                        .with_envelopes(self.session_clip_envelopes(track, clip))
                    })
                    .collect();
                let replay = self.performance_replay_cues(&clips);
                let lane =
                    daw_engine::session::SessionLane::new(Arc::clone(clock), lane, voices, None)
                        .with_performance_replay(replay);
                nodes.push((Self::session_midi_node(track.id)?, Some(lane)));
            }
        }
        for (id, session_lane) in nodes {
            // The monitor owns plug-in state capture; the lane's
            // instances restore the same saved state independently.
            let primary = session_lane.is_none();
            let rack = Self::instrument_rack(track);
            let mut spec = if rack.is_some() {
                NodeSpec::rack_midi(id)
            } else {
                NodeSpec::midi(id)
            };
            if !track.midi_effects.is_empty() {
                spec.midi_fx = Some(Box::new(
                    daw_engine::MidiFxChain::from_effects_with_clock_and_scale(
                        &track.midi_effects,
                        self.project.midi_fx_seed(),
                        self.sample_rate,
                        build.rack_tempo.bpm,
                        self.project.global_scale,
                    )
                    .with_time_signature(build.opening_meter),
                ));
            }
            spec.gain = self.project.source_gain(track);
            spec.session = session_lane;
            spec.pan = track.pan;
            spec.session_fader_audible = self.project.track_audible(track);
            let legacy_syn1_cc74 = !self.midi_mpe_recording;
            let mut sources = InstrumentSources {
                sample_rate: self.sample_rate,
                legacy_syn1_cc74,
                soundfonts: &self.soundfonts,
                instrument_tones: &self.instrument_tones,
                lnf1_handles: if enable_live {
                    &mut self.lnf1_handles
                } else {
                    &mut build.offline_lnf1_handles
                },
                native_handles: if enable_live {
                    &mut self.native_handles
                } else {
                    &mut build.offline_native_handles
                },
                soundfont_handles: &mut self.soundfont_handles,
                soundfont_error: &mut self.soundfont_error,
                native_samples: &mut self.native_samples,
                multi_samples: &mut self.multi_samples,
                multi_handles: if enable_live {
                    &mut self.multi_handles
                } else {
                    &mut build.offline_multi_handles
                },
                drum_rack_handles: if enable_live {
                    &mut self.drum_rack_handles
                } else {
                    &mut build.offline_drum_handles
                },
                sampler_handles: if enable_live {
                    &mut self.sampler_handles
                } else {
                    &mut build.offline_sampler_handles
                },
            };
            if let Some(rack) = rack {
                let mut fader = NodeSpec::returns(Self::rack_midi_fader_node(track, id));
                fader.gain = spec.gain;
                fader.pan = spec.pan;
                fader.session_fader_audible = spec.session_fader_audible;
                spec.state_key = midi_source_state_key(
                    track,
                    sources.native_samples,
                    sources.soundfonts,
                    sources.instrument_tones,
                    enable_live,
                );
                build.builder.add_node(spec);
                let rack_plugins = std::cell::RefCell::new(RackPluginBuild {
                    mode: plugin_mode,
                    rate: self.sample_rate,
                    adopt,
                    primary,
                    keys: &mut build.rack_key_routes,
                    warm: &mut self.plugin_starts,
                    planned: &mut self.planned_live_adoptions,
                    previous: &mut build.previous_runtimes,
                    runtimes: &mut self.live_plugin_runtimes,
                    controls: &mut self.live_plugin_controls,
                    manager: &mut self.plugin_manager,
                    error: &mut self.error,
                });
                let expanded = build.builder.add_instrument_rack(
                    id,
                    rack,
                    &mut |instrument, node_id| match instrument {
                        RackInstrument::Plugin(insert) => rack_plugins
                            .borrow_mut()
                            .prepare(track, insert, node_id, true),
                        native => {
                            let node = sources.build_rack_instrument(
                                track,
                                native,
                                node_id,
                                enable_live,
                            )?;
                            if let RackInstrument::Native(device) = native
                                && device.bank == DRUM_RACK_BANK
                                && let Some(rack) = &device.drum_rack
                                && matches!(node.source, Source::SoundFont { .. })
                            {
                                build.pad_output_routes.extend(rack.pad_outputs.iter().map(
                                    |(&pad, &destination)| (node_id, pad, track.id, destination),
                                ));
                            }
                            Ok(node)
                        }
                    },
                    &mut |device, node_id| {
                        let effect = match device {
                            RackDevice::Builtin(effect) => effect,
                            RackDevice::Plugin(insert) => {
                                return rack_plugins
                                    .borrow_mut()
                                    .prepare(track, insert, node_id, false);
                            }
                            RackDevice::Rack(_) => {
                                unreachable!("nested racks expand before insert preparation")
                            }
                        };
                        let mut node = NodeSpec::returns(node_id);
                        node.effects = effect_rack(
                            &mut self.effect_params,
                            enable_live,
                            track.id,
                            std::slice::from_ref(effect),
                            self.sample_rate,
                            build.rack_tempo,
                            &mut build.spatial_budget,
                        )?;
                        Ok(node)
                    },
                )?;
                let mut rack_plugins = rack_plugins.into_inner();
                rack_plugins.record_keys(track, rack, &expanded);
                let output = compile_native_rack_chain(
                    &mut build.builder,
                    track,
                    &mut self.effect_params,
                    self.sample_rate,
                    build.rack_tempo,
                    enable_live,
                    id,
                    expanded.output,
                    &mut build.spatial_budget,
                    &mut rack_plugins,
                )?;
                let fader_id = fader.id;
                build
                    .builder
                    .add_node(fader)
                    .route(output, fader_id, 1.0)
                    .gate_with_midi_rack(id, fader_id);
                let pre_fx = if session
                    && self.project.tracks.iter().any(|listener| {
                        listener.input_tap
                            == Some(AudioInputTap::Track {
                                track_id: track.id,
                                stage: TrackTapStage::PreFx,
                            })
                    }) {
                    let tap = GraphBuilder::rack_instrument_pre_fx_node(id, rack.uid);
                    build
                        .builder
                        .add_node(NodeSpec::returns(tap))
                        .route(expanded.output, tap, 1.0)
                        .gate_with_midi_rack(id, tap);
                    tap
                } else {
                    expanded.output
                };
                build.rack_bus_inputs.insert(fader_id, pre_fx);
                build.key_nodes.entry(track.id).or_default().push(fader_id);
                build.send_nodes.entry(track.id).or_default().push(fader_id);
                build.routes.push((fader_id, destination));
                continue;
            }
            spec.effects = effect_rack(
                &mut self.effect_params,
                enable_live,
                track.id,
                &track.effects,
                self.sample_rate,
                build.rack_tempo,
                &mut build.spatial_budget,
            )?;
            let mut uses_live_instrument = false;
            let instrument_index = track.live_instrument_index();
            if enable_plugins
                && let Some(index) = instrument_index
                && let Some(insert) = track.live_inserts.get(index)
                && insert.enabled
                && self.plugin_manager.blocked_reason(&insert.bundle).is_none()
            {
                let prepared = if plugin_mode == PluginGraphMode::Offline {
                    Self::prepare_offline_insert(
                        insert,
                        track.id,
                        index,
                        id,
                        true,
                        self.sample_rate,
                    )
                } else {
                    Self::prepare_live_insert(
                        &mut self.plugin_starts,
                        &mut build.previous_runtimes,
                        insert,
                        track.id,
                        index,
                        id,
                        true,
                        self.sample_rate,
                        adopt,
                    )
                };
                match prepared {
                    Ok((mut instrument, _, runtime)) => {
                        // The external plugin is the sound source: no doubled sine.
                        spec.source = Source::Silence;
                        uses_live_instrument = true;
                        spec.latency_samples = instrument.declared_latency_samples();
                        // State capture addresses the track's monitor
                        // instance; transient Session voices restore the
                        // same saved state independently.
                        Self::register_live_insert(
                            &mut self.live_plugin_runtimes,
                            &mut self.live_plugin_controls,
                            track.id,
                            index,
                            runtime,
                            primary,
                        );
                        spec.effects
                            .set_input_instrument(instrument, spec.latency_samples);
                    }
                    Err(err) => {
                        if plugin_mode == PluginGraphMode::Offline {
                            return Err(format!(
                                "offline export could not load instrument on '{}': {err}",
                                track.name
                            ));
                        }
                        eprintln!("Rusty skipped unavailable instrument: {err}");
                        self.plugin_manager
                            .record_activation_failure(&insert.bundle, &err);
                        self.live_plugin_errors
                            .insert((track.id, insert.uid), err.message);
                    }
                }
            }
            // Plug-in effects after the instrument, in order.
            if enable_plugins {
                for (index, insert) in track.live_inserts.iter().enumerate() {
                    if Some(index) == instrument_index
                        || !insert.enabled
                        || self.plugin_manager.blocked_reason(&insert.bundle).is_some()
                    {
                        continue;
                    }
                    let prepared = if plugin_mode == PluginGraphMode::Offline {
                        Self::prepare_offline_insert(
                            insert,
                            track.id,
                            index,
                            id,
                            false,
                            self.sample_rate,
                        )
                    } else {
                        Self::prepare_live_insert(
                            &mut self.plugin_starts,
                            &mut build.previous_runtimes,
                            insert,
                            track.id,
                            index,
                            id,
                            false,
                            self.sample_rate,
                            adopt,
                        )
                    };
                    match prepared {
                        Ok((mut effect, _, runtime)) => {
                            spec.latency_samples += effect.declared_latency_samples();
                            Self::register_live_insert(
                                &mut self.live_plugin_runtimes,
                                &mut self.live_plugin_controls,
                                track.id,
                                index,
                                runtime,
                                primary,
                            );
                            if insert.sidechain.is_some()
                                && let Some(slot) = plugin_key_slot(track, index)
                            {
                                effect.set_sidechain_slot(slot);
                            }
                            spec.effects.add_live(effect);
                        }
                        Err(err) => {
                            if plugin_mode == PluginGraphMode::Offline {
                                return Err(format!(
                                    "offline export could not load plug-in on '{}': {err}",
                                    track.name
                                ));
                            }
                            eprintln!("rusty skipped unavailable plug-in effect: {err}");
                            self.plugin_manager
                                .record_activation_failure(&insert.bundle, &err);
                            self.live_plugin_errors
                                .insert((track.id, insert.uid), err.message);
                        }
                    }
                }
            }
            build.plugin_key_nodes.entry(track.id).or_default().push(id);
            if let Some(chain) = &track.device_chain {
                spec.effects.reorder_effects(&chain.effects);
            }
            // Native devices and SoundFont presets share one factory
            // (studio_instrument_sources.rs). Preset changes swap in
            // through lock-free handles without a rebuild.
            if !uses_live_instrument
                && let Some(instrument) = track.instrument.as_ref()
                && let Some(source) = sources.build(track.id, instrument, id, enable_live)
            {
                spec.source = match source {
                    Source::SoundFont { instrument: voice }
                        if instrument.native_device().is_some() =>
                    {
                        Source::SoundFont {
                            instrument: daw_engine::instruments::AutomatedInstrument::wrap(
                                instrument, voice,
                            ),
                        }
                    }
                    source => source,
                };
            }
            if !uses_live_instrument
                && legacy_syn1_cc74
                && track
                    .instrument
                    .as_ref()
                    .is_some_and(|device| device.bank == daw_core::SYN1_BANK)
            {
                spec.set_legacy_syn1_cc74(true);
            }
            if let Some(rack) = track
                .instrument
                .as_ref()
                .filter(|device| device.bank == DRUM_RACK_BANK)
                .and_then(|device| device.drum_rack.as_ref())
                && matches!(spec.source, Source::SoundFont { .. })
            {
                build.pad_output_routes.extend(
                    rack.pad_outputs
                        .iter()
                        .map(|(&pad, &destination)| (id, pad, track.id, destination)),
                );
            }
            let mut channels = note_expression_channels(track);
            if track.pitch_bend_range != daw_core::DEFAULT_PITCH_BEND_RANGE {
                channels[0] = true;
            }
            if self.midi_mpe_recording {
                channels[1..].fill(true);
            }
            for (channel, enabled) in channels.into_iter().enumerate() {
                if enabled {
                    spec.apply_pitch_bend_range_on_channel(channel as u8, track.pitch_bend_range);
                }
            }
            // A Session lane adds its clips to this key (graph build).
            spec.state_key = if uses_live_instrument {
                daw_engine::graph::STATE_KEY_NEVER
            } else {
                midi_source_state_key(
                    track,
                    &mut self.native_samples,
                    &self.soundfonts,
                    &self.instrument_tones,
                    enable_live,
                )
            };
            build.builder.add_node(spec);
            build.key_nodes.entry(track.id).or_default().push(id);
            build.send_nodes.entry(track.id).or_default().push(id);
            build.routes.push((id, destination));
        }
        Ok(())
    }

    /// Tracks that record or monitor another track's signal.
    pub(super) fn build_input_taps(&self, build: &mut GraphBuild) -> Result<(), String> {
        for track in &self.project.tracks {
            if !build.session && track.frozen.is_some() {
                continue;
            }
            let Some(AudioInputTap::Track { track_id, stage }) = track.input_tap else {
                continue;
            };
            let tap_node = Self::tap_input_node(track.id)?;
            build.builder.add_node(NodeSpec::returns(tap_node));
            let Some(source) = self
                .project
                .tracks
                .iter()
                .find(|source| source.id == track_id)
            else {
                continue; // An unresolved saved source stays silent.
            };
            let monitor = Self::monitor_node(track.id)?;
            build.builder.route(tap_node, monitor, 1.0);
            let mixed = stage == TrackTapStage::PostMixer
                || (stage == TrackTapStage::PostFx
                    && source.kind == TrackKind::Audio
                    && Self::audio_uses_insert_bus(source));
            let nodes = if mixed && source.kind != TrackKind::Return {
                &build.send_nodes
            } else {
                &build.key_nodes
            };
            // The live input of a tapped track passes only while its own MON
            // is on. The route always exists, so MON moves a gain here too and
            // a running graph never needs a rebuild to go silent.
            let monitor_source = (source.kind == TrackKind::Audio)
                .then(|| Self::monitor_node(source.id))
                .transpose()?;
            for &node in nodes.get(&source.id).into_iter().flatten() {
                let inlet = if stage == TrackTapStage::PreFx {
                    build.rack_bus_inputs.get(&node).copied().unwrap_or(node)
                } else {
                    node
                };
                let mut gain = 1.0;
                if Some(node) == monitor_source {
                    gain = f32::from(self.input_monitors.live(source));
                    build.live_routes.push(LiveRoute {
                        from: inlet,
                        to: tap_node,
                        send: None,
                        tap_source: Some(source.id),
                        gain,
                        pre_fader: false,
                        automation_audible: None,
                        session_audible: None,
                    });
                }
                match stage {
                    TrackTapStage::PreFx => build.builder.route_pre_fx_gain(inlet, tap_node, gain),
                    TrackTapStage::PostFx => build.builder.route_pre_fader(node, tap_node, gain),
                    TrackTapStage::PostMixer => build.builder.route(node, tap_node, gain),
                };
            }
        }
        Ok(())
    }

    /// Every channel that can send gets a route to every return, silent
    /// until its send knob is turned, so knob moves never recompile
    /// (SetRouteGain ramps them). A pre-fader send taps the post-effects,
    /// pre-fader signal of the nodes that carry the track's effects.
    pub(super) fn build_sends(&self, build: &mut GraphBuild) {
        for track in &self.project.tracks {
            if !sends_to_returns(track.kind) {
                continue;
            }
            for &(return_id, destination) in &build.return_nodes {
                let destination = build
                    .rack_bus_inputs
                    .get(&destination)
                    .copied()
                    .unwrap_or(destination);
                let pre_fader = track
                    .sends
                    .iter()
                    .any(|send| send.return_id == return_id && send.pre_fader);
                let sources = if pre_fader
                    && !(track.kind == TrackKind::Audio && Self::audio_uses_insert_bus(track))
                {
                    build.key_nodes.get(&track.id)
                } else {
                    build.send_nodes.get(&track.id)
                };
                for &source in sources.into_iter().flatten() {
                    let gain = Self::send_route_gain(
                        &self.project,
                        &self.input_monitors,
                        track,
                        return_id,
                        source,
                    );
                    build.live_routes.push(LiveRoute {
                        from: source,
                        to: destination,
                        send: Some((track.id, return_id)),
                        tap_source: None,
                        gain,
                        pre_fader,
                        automation_audible: None,
                        session_audible: None,
                    });
                    if pre_fader {
                        build.builder.route_pre_fader(source, destination, gain);
                    } else {
                        build.builder.route(source, destination, gain);
                    }
                }
            }
        }
    }

    /// Add the master and the remaining routes, build the graph, and only then
    /// hand its routes and readers to the studio.
    pub(super) fn finish_graph(
        &mut self,
        mut build: GraphBuild,
        export_channel: Option<u64>,
    ) -> Result<daw_engine::AudioGraph, String> {
        let enable_live = build.plugin_mode == PluginGraphMode::Realtime;
        let mut master = NodeSpec::master(MASTER_ID);
        master.gain = master_gain(&self.project.master);
        master.effects = effect_rack(
            &mut self.effect_params,
            enable_live,
            MASTER_CHANNEL_KEY,
            &self.project.master.effects,
            self.sample_rate,
            build.rack_tempo,
            &mut build.spatial_budget,
        )?;
        build.builder.add_node(master);
        self.route_channels(&mut build, export_channel);
        self.route_drum_pads(&mut build)?;
        build.key_nodes.extend(build.shared_effect_nodes);
        add_sidechain_routes(
            &mut build.builder,
            &self.project,
            &build.key_nodes,
            &build.plugin_key_nodes,
            build.rack_key_routes,
        );
        let mut graph = build
            .builder
            .build()
            .map_err(|err| format!("cannot compile audio graph: {err:?}"))?;
        if build.session {
            for route in &mut build.live_routes {
                if route.send.is_some() && route.pre_fader {
                    let audible = route.send_audible(&self.project, &self.input_monitors);
                    graph.set_session_send_audible(route.from, route.to, audible);
                    route.session_audible = Some(audible);
                }
            }
        }
        if self.view == View::Arrangement {
            for route in &mut build.live_routes {
                if route.send_lane(&self.project).is_some() {
                    let audible = route.send_audible(&self.project, &self.input_monitors);
                    graph.gate_route(route.from, route.to, audible);
                    route.automation_audible = Some(audible);
                }
            }
        }
        if let Some((_, error)) = graph.impulse_response_error() {
            if build.plugin_mode == PluginGraphMode::Offline {
                return Err(error.to_string());
            }
            if enable_live {
                self.error = Some(error.to_string());
            }
        }
        graph.set_spatial_reservation(build.spatial_budget.reserved);
        if enable_live {
            self.session_trace_readers = build.trace_readers;
            self.session_mix_reader = build.session.then(|| graph.enable_session_mix_trace());
            self.live_routes = build.live_routes;
            self.live_pad_routes = build.live_pad_routes;
        } else {
            self.offline_routes = build.live_routes;
        }
        if enable_live
            && self.media_loader.streaming_enabled()
            && let Some((_, transport)) = &self.media_transport
        {
            graph.set_media_underruns(transport.underrun_counter());
        }
        Ok(graph)
    }

    /// Each channel's path to its bus, the master or a hardware output.
    fn route_channels(&self, build: &mut GraphBuild, export_channel: Option<u64>) {
        let hardware_nodes = if build.plugin_mode == PluginGraphMode::Realtime {
            self.hardware_outputs.compile(
                &mut build.builder,
                &build.send_nodes,
                &build.return_nodes,
            )
        } else {
            HashMap::new()
        };
        // A soloed return (and no soloed track) cuts the channels' direct
        // path to the master; their sends keep feeding the return.
        let cut = self.project.direct_outputs_cut();
        let exported_nodes = export_channel.map(|id| {
            build
                .return_nodes
                .iter()
                .find(|&&(track, _)| track == id)
                .map(|&(_, node)| vec![node])
                .unwrap_or_else(|| build.send_nodes.get(&id).cloned().unwrap_or_default())
        });
        if let Some(nodes) = &exported_nodes {
            for &node in nodes {
                if !build.routes.contains(&(node, MASTER_ID)) {
                    build.routes.push((node, MASTER_ID));
                }
            }
        }
        for (from, destination) in std::mem::take(&mut build.routes) {
            let to = hardware_nodes.get(&from).copied().unwrap_or(destination);
            let direct = (to == MASTER_ID || to != destination)
                && from != METRONOME_ID
                && !build.return_nodes.iter().any(|&(_, node)| node == from);
            let gain = match &exported_nodes {
                Some(nodes) if to == MASTER_ID => {
                    f32::from(nodes.contains(&from) && !(cut && direct))
                }
                _ if cut && direct => 0.0,
                _ => 1.0,
            };
            if direct {
                build.live_routes.push(LiveRoute {
                    from,
                    to,
                    send: None,
                    tap_source: None,
                    gain,
                    pre_fader: false,
                    automation_audible: None,
                    session_audible: None,
                });
            }
            let inlet = build.rack_bus_inputs.get(&to).copied().unwrap_or(to);
            build.builder.route(from, inlet, gain);
        }
    }

    /// Drum pads with an output of their own go straight to that bus.
    fn route_drum_pads(&self, build: &mut GraphBuild) -> Result<(), String> {
        for (from, pad, source, destination) in std::mem::take(&mut build.pad_output_routes) {
            if usize::from(pad) >= daw_core::drum_rack::DRUM_TOTAL_PADS {
                continue;
            }
            let Some(track) = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == destination)
            else {
                continue;
            };
            let bus = match track.kind {
                TrackKind::Group => Self::group_node(track.id)?,
                TrackKind::Return => Self::return_node(track.id)?,
                _ => continue,
            };
            let inlet = build.rack_bus_inputs.get(&bus).copied().unwrap_or(bus);
            let audible = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == source)
                .is_some_and(|source| self.project.drum_pad_output_audible(source, track));
            build
                .builder
                .route_drum_pad(from, pad, inlet, f32::from(audible));
            build.live_pad_routes.push(LivePadRoute {
                from,
                pad,
                source,
                destination,
                audible,
            });
        }
        Ok(())
    }
}
