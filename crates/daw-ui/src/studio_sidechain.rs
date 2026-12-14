// SPDX-License-Identifier: GPL-3.0-or-later
// Sidechain keys: which track keys which COMP, cycle checks, and the graph
// routes they compile to. The engine side lives in daw-engine graph.rs
// (`GraphBuilder::sidechain_slot`) and effects.rs (`KeyPath`).

/// The key slot of an external insert, or `None` for the instrument and for
/// inserts past the eighth keyed effect. Built-in COMP slots stay 0..8; plug-in
/// slots live at 8..16 so both can be keyed on the same track.
fn plugin_key_slot(track: &daw_core::Track, index: usize) -> Option<usize> {
    if Some(index) == track.live_instrument_index() {
        return None;
    }
    let ordinal = track
        .effect_slots()
        .into_iter()
        .filter_map(|slot| match slot {
            daw_core::TrackEffectSlot::Plugin(i) => Some(i),
            daw_core::TrackEffectSlot::Builtin(_) | daw_core::TrackEffectSlot::Rack(_) => None,
        })
        .position(|i| i == index)?;
    (ordinal < daw_engine::effects::PLUGIN_KEY_SLOTS)
        .then_some(daw_engine::effects::BUILTIN_KEY_SLOTS + ordinal)
}

/// Every enabled, keyed effect in the project as
/// `(keyed track, key slot, source track)`, in track and chain order.
/// Built-in COMP slots are their effect-list positions; external plug-in slots
/// are offset into the second half of `KeyInputs`.
fn project_sidechains(project: &daw_core::Project) -> Vec<(u64, usize, u64)> {
    project
        .tracks
        .iter()
        .flat_map(|track| {
            let builtins = track
                .effects
                .iter()
                .take(daw_engine::effects::BUILTIN_KEY_SLOTS)
                .enumerate()
                .filter(|(_, effect)| {
                    effect.enabled && matches!(effect.kind,BuiltinEffectKind::Compressor | BuiltinEffectKind::Gate)
                })
                .filter_map(move |(slot, effect)| {
                    effect
                        .sidechain
                        .as_ref()
                        .map(|key| (track.id, slot, key.source_track))
                });
            let plugins = track
                .live_inserts
                .iter()
                .enumerate()
                .filter(|(_, insert)| insert.enabled)
                .filter_map(move |(index, insert)| {
                    let slot = plugin_key_slot(track, index)?;
                    insert
                        .sidechain
                        .as_ref()
                        .map(|key| (track.id, slot, key.source_track))
                });
            builtins.chain(plugins)
        })
        .collect()
}

/// True when keying `to` from `from` would make the graph loop: `to`
/// already feeds `from` through group routing or other accepted keys.
/// Self-keys count as loops.
fn sidechain_would_cycle(
    project: &daw_core::Project,
    accepted: &[(u64, u64)],
    from: u64,
    to: u64,
) -> bool {
    project.routing_reaches(to, from, accepted)
}

/// Track-level key routes that are safe to compile, as
/// `(keyed track, slot, source track)`. Missing sources, self-keys and keys
/// that would loop are dropped, so those compressors fall back to self-key.
fn resolved_sidechains(project: &daw_core::Project) -> Vec<(u64, usize, u64)> {
    let mut accepted_pairs: Vec<(u64, u64)> = Vec::new();
    let mut resolved = Vec::new();
    for (keyed, slot, source) in project_sidechains(project) {
        let source_ok = project
            .tracks
            .iter()
            .any(|t| t.id == source && sidechain_source_kind(t.kind));
        if !source_ok {
            continue;
        }
        let known = accepted_pairs.contains(&(source, keyed));
        if !known && sidechain_would_cycle(project, &accepted_pairs, source, keyed) {
            continue;
        }
        if !known {
            accepted_pairs.push((source, keyed));
        }
        resolved.push((keyed, slot, source));
    }
    resolved
}

fn sidechain_source_kind(kind: TrackKind) -> bool {
    matches!(kind, TrackKind::Audio | TrackKind::Midi | TrackKind::Group)
}

/// Add the key routes for every resolved sidechain. `nodes` maps each track
/// to the graph nodes that carry its effect rack (audio clips, MIDI nodes,
/// group bus); every source node feeds every keyed node.
fn add_sidechain_routes(
    builder: &mut GraphBuilder,
    project: &daw_core::Project,
    nodes: &HashMap<u64, Vec<u32>>,
    plugin_nodes: &HashMap<u64, Vec<u32>>,
    rack_keys: Vec<RackKeyRoute>,
) {
    let flat = resolved_sidechains(project);
    // A source with external inserts renders its plug-ins on the bus node;
    // tapping the monitor node would key from a pre-plug-in signal.
    let sources_for = |id: &u64| {
        plugin_nodes
            .get(id)
            .filter(|nodes| !nodes.is_empty())
            .or_else(|| nodes.get(id))
    };
    let mut accepted: Vec<_> = flat
        .iter()
        .map(|&(track, _, source)| (source, track))
        .collect();
    for (keyed, slot, source) in flat {
        // Native COMP keys land on the node holding the built-in rack; plug-in
        // keys land on the node holding that track's external insert rack.
        let targets_for = |id: &u64| {
            if slot < daw_engine::effects::BUILTIN_KEY_SLOTS {
                nodes.get(id)
            } else {
                plugin_nodes.get(id).or_else(|| nodes.get(id))
            }
        };
        let (Some(sources), Some(targets)) = (sources_for(&source), targets_for(&keyed)) else {
            continue;
        };
        for &from in sources {
            for &to in targets {
                builder.sidechain_slot(from, to, slot);
            }
        }
    }
    for key in rack_keys {
        if !project
            .tracks
            .iter()
            .any(|track| track.id == key.source && sidechain_source_kind(track.kind))
        {
            continue;
        }
        let Some(sources) = sources_for(&key.source) else {
            continue;
        };
        let pair = (key.source, key.track);
        if !accepted.contains(&pair) {
            if sidechain_would_cycle(project, &accepted, key.source, key.track) {
                continue;
            }
            accepted.push(pair);
        }
        for &source in sources {
            builder.sidechain_slot(source, key.node, key.slot);
        }
    }
}

const KEY_HPF_HELP: &str = "cuts lows from the key so only punches duck. double-click: off.";
const LISTEN_HELP: &str = "hear the filtered key instead, to tune the hpf.";
const KEY_SOURCE_HELP: &str = "track that drives this COMP. none uses itself.";
const KEY_GAIN_HELP: &str = "key level into the detector. double-click resets.";

/// One entry of a COMP's KEY selector.
#[derive(Clone, Debug, PartialEq)]
struct KeyChoice {
    track_id: u64,
    name: String,
    /// Picking it would make the graph loop; shown disabled.
    loops: bool,
}

/// KEY selector entries for the COMP at `slot` on `track_id`: every other
/// audio, MIDI or group track, flagged when keying from it would loop given
/// the project's other keys.
fn sidechain_choices(project: &daw_core::Project, track_id: u64, slot: usize) -> Vec<KeyChoice> {
    let others: Vec<(u64, u64)> = project_sidechains(project)
        .into_iter()
        .filter(|(keyed, other_slot, _)| !(*keyed == track_id && *other_slot == slot))
        .map(|(keyed, _, source)| (source, keyed))
        .collect();
    project
        .tracks
        .iter()
        .filter(|t| t.id != track_id && sidechain_source_kind(t.kind))
        .map(|t| KeyChoice {
            track_id: t.id,
            name: t.name.to_uppercase(),
            loops: sidechain_would_cycle(project, &others, t.id, track_id),
        })
        .collect()
}

impl Studio {
    /// Latest loudest key level reaching any keyed COMP on this track,
    /// as linear peak, for the KEY LED.
    fn track_key_level(&self, track_id: u64) -> f32 {
        let (Some(driver), Some(track)) = (
            self.driver.as_ref(),
            self.project.tracks.iter().find(|t| t.id == track_id),
        ) else {
            return 0.0;
        };
        let telemetry = driver.telemetry();
        Self::track_meter_nodes(track, self.playback_view)
            .into_iter()
            .filter_map(|node| telemetry.node_key_level.peak_of(node))
            .filter(|level| level.is_finite())
            .fold(0.0_f32, f32::max)
    }

    /// KEY row of a COMP card: source selector, HPF, key gain, LISTEN and the
    /// key LED. `choices` comes from [`sidechain_choices`]. Returns true when
    /// a setting changed.
    fn draw_comp_key_row(
        ui: &mut egui::Ui,
        choices: &[KeyChoice],
        track_id: u64,
        index: usize,
        sidechain: &mut Option<daw_core::SidechainConfig>,
        key_level: f32,
        enabled: bool,
    ) -> bool {
        let mut changed = false;
        let current = sidechain.as_ref().map(|key| key.source_track);
        let current_choice = current.and_then(|id| choices.iter().find(|c| c.track_id == id));
        let missing = current.is_some() && current_choice.is_none();
        let looped = current_choice.is_some_and(|choice| choice.loops);
        let current_name = current.map(|_| {
            current_choice.map_or_else(|| "MISSING · SELF".to_owned(), |c| c.name.clone())
        });
        ui.add_space(2.0);
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    let title = egui::RichText::new("SIDECHAIN KEY")
                        .font(eg_mono(9.0))
                        .color(EG_ASH);
                    ui.label(title).help(
                        "SIDECHAIN KEY",
                        "which track drives this detector.",
                    );
                    // Key LED: lit when key signal reaches the detector.
                    let lit = enabled && current.is_some() && key_level > 0.003;
                    let (led, led_response) =
                        ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
                    eg_led(ui.painter(), led.center(), lit, EG_EMBER);
                    led_response.help("KEY LED", "lights while key signal reaches the detector.");
                });
                egui::ComboBox::from_id_salt(("comp-key", track_id, index))
                    .width(132.0)
                    .selected_text(
                        egui::RichText::new(current_name.as_deref().unwrap_or("NONE · SELF"))
                            .font(eg_mono(10.0))
                            .color(if current.is_some() { EG_EMBER } else { EG_BONE }),
                    )
                    .show_ui(ui, |ui| { eg_menu_body(ui);
                        if ui
                            .selectable_label(current.is_none(), eg_legend("NONE · SELF"))
                            .help("KEY", "detect from this track's own signal.")
                            .clicked()
                        {
                            *sidechain = None;
                            changed = true;
                        }
                        for choice in choices {
                            let response = ui
                                .add_enabled(
                                    !choice.loops,
                                    egui::Button::selectable(
                                        current == Some(choice.track_id),
                                        choice.name.as_str(),
                                    ),
                                )
                                .help("KEY SOURCE", "duck this track whenever that track plays.")
                                .on_disabled_hover_text(
                                    "not available: this key would feed back into itself.",
                                );
                            if response.clicked() {
                                match sidechain.as_mut() {
                                    Some(key) => key.source_track = choice.track_id,
                                    None => {
                                        let key = daw_core::SidechainConfig::new(choice.track_id);
                                        *sidechain = Some(key);
                                    }
                                }
                                changed = true;
                            }
                        }
                    })
                    .response
                    .help("SIDECHAIN KEY", KEY_SOURCE_HELP);
                if let Some(key) = sidechain.as_mut() {
                    let listen = eg_key(
                        ui,
                        ("comp-listen", track_id, index),
                        Vec2::new(54.0, 22.0),
                        "LISTEN",
                        key.listen,
                        EgKeyStyle::Toggle,
                    )
                    .help("LISTEN", LISTEN_HELP);
                    if listen.clicked() {
                        key.listen = !key.listen;
                        changed = true;
                    }
                }
                if looped {
                    ui.label(
                        egui::RichText::new("KEY LOOP · USING SELF KEY")
                            .font(eg_mono(9.0))
                            .color(EG_EMBER_HI),
                    );
                } else if missing {
                    ui.label(
                        egui::RichText::new("KEY TRACK GONE · USING SELF KEY")
                            .font(eg_mono(9.0))
                            .color(EG_EMBER_HI),
                    );
                }
            });
            if let Some(key) = sidechain.as_mut() {
                ui.add_space(8.0);
                // 0 on the HPF knob means off; anything above snaps into 30..500 Hz.
                changed |= eg_device_knob(
                    ui,
                    ("comp-key-hpf", track_id, index),
                    "KEY HPF",
                    &mut key.hpf_hz,
                    0.0..=500.0,
                    0.0,
                    |v| {
                        if v < 30.0 {
                            "OFF".to_owned()
                        } else {
                            format!("{v:.0} Hz")
                        }
                    },
                    KEY_HPF_HELP,
                );
                if key.hpf_hz > 0.0 && key.hpf_hz < 30.0 {
                    key.hpf_hz = if key.hpf_hz < 15.0 { 0.0 } else { 30.0 };
                }
                changed |= eg_device_knob(
                    ui,
                    ("comp-key-gain", track_id, index),
                    "KEY GAIN",
                    &mut key.key_gain_db,
                    -24.0..=24.0,
                    0.0,
                    |v| format!("{v:+.1} dB"),
                    KEY_GAIN_HELP,
                );
            }
        });
        changed
    }

    /// KEY row for an external plug-in card. Only the source is meaningful:
    /// the key reaches the plug-in's own second input unchanged, so host-side
    /// HPF/gain/listen would be a different effect from a native COMP.
    fn draw_plugin_key_row(
        ui: &mut egui::Ui,
        choices: &[KeyChoice],
        track_id: u64,
        index: usize,
        sidechain: &mut Option<daw_core::SidechainConfig>,
    ) -> bool {
        let mut changed = false;
        let current = sidechain.as_ref().map(|key| key.source_track);
        let current_choice = current.and_then(|id| choices.iter().find(|c| c.track_id == id));
        let missing = current.is_some() && current_choice.is_none();
        let looped = current_choice.is_some_and(|choice| choice.loops);
        let current_name = current.map(|_| {
            current_choice.map_or_else(|| "MISSING · SILENCE".to_owned(), |c| c.name.clone())
        });
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("SIDECHAIN KEY")
                    .font(eg_mono(9.0))
                    .color(EG_ASH),
            )
            .help("SIDECHAIN KEY", "feeds the plug-in's second audio input.");
            egui::ComboBox::from_id_salt(("plugin-key", track_id, index))
                .width(132.0)
                .selected_text(
                    egui::RichText::new(current_name.as_deref().unwrap_or("NONE · SELF"))
                        .font(eg_mono(10.0))
                        .color(if current.is_some() { EG_EMBER } else { EG_BONE }),
                )
                .show_ui(ui, |ui| { eg_menu_body(ui);
                    if ui
                        .selectable_label(current.is_none(), eg_legend("NONE · SELF"))
                        .help("KEY", "no key: the second input receives silence.")
                        .clicked()
                    {
                        *sidechain = None;
                        changed = true;
                    }
                    for choice in choices {
                        let response = ui
                            .add_enabled(
                                !choice.loops,
                                egui::Button::selectable(
                                    current == Some(choice.track_id),
                                    choice.name.as_str(),
                                ),
                            )
                            .help(
                                "KEY SOURCE",
                                "send this track's post-effects signal to the plug-in's key input.",
                            )
                            .on_disabled_hover_text(
                                "not available: this key would feed back into itself.",
                            );
                        if response.clicked() {
                            match sidechain.as_mut() {
                                Some(key) => key.source_track = choice.track_id,
                                None => {
                                    *sidechain =
                                        Some(daw_core::SidechainConfig::new(choice.track_id));
                                }
                            }
                            changed = true;
                        }
                    }
                })
                .response
                .help("SIDECHAIN KEY", KEY_SOURCE_HELP);
            if looped {
                ui.label(
                    egui::RichText::new("KEY LOOP · USING SILENCE")
                        .font(eg_mono(9.0))
                        .color(EG_EMBER_HI),
                );
            } else if missing {
                ui.label(
                    egui::RichText::new("KEY TRACK GONE · USING SILENCE")
                        .font(eg_mono(9.0))
                        .color(EG_EMBER_HI),
                );
            }
        });
        changed
    }
}

#[cfg(test)]
mod sidechain_tests {
    use super::*;

    fn comp_keyed_by(source: u64) -> BuiltinEffect {
        let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
        comp.sidechain = Some(daw_core::SidechainConfig::new(source));
        comp
    }

    #[test]
    fn loops_self_keys_and_missing_sources_are_dropped() {
        let mut project = daw_core::Project::new("keys", daw_core::time::Tempo::default());
        let mut group = Track::new(10, "Bus", TrackKind::Group);
        let kick = Track::new(1, "Kick", TrackKind::Audio);
        let mut bass = Track::new(2, "Bass", TrackKind::Audio);
        bass.group_id = Some(10);
        bass.effects.push(comp_keyed_by(1));
        let mut pad = Track::new(3, "Pad", TrackKind::Midi);
        pad.effects.push(comp_keyed_by(99)); // missing
        pad.effects.push(comp_keyed_by(3)); // self
        // The bus keyed from its own child is fine: bass renders first anyway.
        group.effects.push(comp_keyed_by(2));
        project.tracks.extend([kick, bass, pad, group]);
        assert!(!sidechain_would_cycle(&project, &[], 1, 2));
        assert!(
            sidechain_would_cycle(&project, &[], 10, 2),
            "child keyed from its own bus"
        );
        assert!(
            !sidechain_would_cycle(&project, &[], 2, 10),
            "bus keyed from its child"
        );
        assert!(sidechain_would_cycle(&project, &[(1, 2)], 2, 1));
        assert_eq!(
            resolved_sidechains(&project),
            vec![(2, 0, 1), (10, 0, 2)],
            "missing source and self-key fall back to self"
        );
        // A key pair that loops (only reachable by editing the file, the KEY
        // selector disables it) resolves in track order: the earlier track's
        // key stands and the later one self-keys. Never a graph error.
        project.tracks[0].effects.push(comp_keyed_by(2));
        assert_eq!(resolved_sidechains(&project), vec![(1, 0, 2), (10, 0, 2)]);
        assert!(
            sidechain_choices(&project, 2, 0)
                .iter()
                .any(|c| c.track_id == 1 && c.loops)
        );
        assert!(
            sidechain_choices(&project, 2, 0)
                .iter()
                .all(|c| c.track_id != 2)
        );
    }

    fn keyed_insert(source: u64) -> daw_core::ClapLiveInsert {
        daw_core::ClapLiveInsert {
            uid: 7,
            bundle: std::path::PathBuf::from("key-fixture.clap"),
            class_id: "key".into(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: Some(daw_core::SidechainConfig::new(source)),
        }
    }

    #[test]
    fn external_insert_key_routes_compile_and_feedback_is_rejected() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        let mut project = daw_core::Project::new("plug-in keys", daw_core::time::Tempo::default());
        // The source track has its own external insert, so a post-effects key
        // must tap its insert bus, not the pre-plug-in monitor node.
        let mut source = Track::new(10, "Source", TrackKind::Audio);
        source.live_inserts.push(keyed_insert(2));
        let mut target = Track::new(2, "Target", TrackKind::Audio);
        target.live_inserts.push(keyed_insert(10));
        project.tracks.extend([source, target]);
        studio.project = project;

        assert_eq!(
            resolved_sidechains(&studio.project),
            vec![(10, daw_engine::effects::BUILTIN_KEY_SLOTS, 2)]
        );
        let graph = studio.compiled_graph_with_live(false).unwrap();
        assert!(graph.has_sidechain(
            Studio::live_audio_bus_node(2).unwrap(),
            Studio::live_audio_bus_node(10).unwrap()
        ));

        // Both inserts key each other: the choice is disabled as a feedback
        // loop, and the later key is dropped rather than closing a cycle.
        assert!(
            sidechain_choices(&studio.project, 10, daw_engine::effects::BUILTIN_KEY_SLOTS)
                .iter()
                .find(|choice| choice.track_id == 2)
                .is_some_and(|choice| choice.loops)
        );

        // Removing the source is the dry/reload case: the graph still builds,
        // but no key route remains.
        studio.project.tracks.remove(0);
        assert!(resolved_sidechains(&studio.project).is_empty());
        let dry = studio.compiled_graph_with_live(false).unwrap();
        assert!(!dry.has_sidechain(
            Studio::live_audio_bus_node(2).unwrap(),
            Studio::live_audio_bus_node(10).unwrap()
        ));
    }

    #[test]
    fn changing_an_external_key_swaps_the_route_but_adopts_the_worker() {
        super::plugin_param_tests::with_fixture(|bundle| {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.view = View::Arrangement;
            let mut project =
                daw_core::Project::new("keyed swap", daw_core::time::Tempo::default());
            let mut first = keyed_insert(10);
            first.bundle = bundle;
            first.class_id = "org.rusty.test.dc-param".into();
            let mut target = Track::new(2, "Target", TrackKind::Audio);
            target.live_inserts.push(first);
            project.tracks.extend([
                Track::new(10, "Bus A", TrackKind::Group),
                Track::new(20, "Bus B", TrackKind::Group),
                target,
            ]);
            studio.project = project;

            let before = studio
                .compiled_graph_with_plugins(PluginGraphMode::Realtime, false)
                .unwrap();
            let bus = Studio::live_audio_bus_node(2).unwrap();
            assert!(before.has_sidechain(Studio::group_node(10).unwrap(), bus));
            let pid = studio
                .live_plugin_runtimes
                .values()
                .next()
                .expect("a running worker")
                .pid
                .load(std::sync::atomic::Ordering::Relaxed);
            assert_ne!(pid, 0);

            studio.project.tracks[2].live_inserts[0].sidechain =
                Some(daw_core::SidechainConfig::new(20));
            let after = studio
                .compiled_graph_with_plugins(PluginGraphMode::Realtime, true)
                .unwrap();
            assert!(!after.has_sidechain(Studio::group_node(10).unwrap(), bus));
            assert!(after.has_sidechain(Studio::group_node(20).unwrap(), bus));
            assert_eq!(
                studio
                    .live_plugin_runtimes
                    .values()
                    .next()
                    .unwrap()
                    .pid
                    .load(std::sync::atomic::Ordering::Relaxed),
                pid,
                "the second port stays negotiated across the graph swap"
            );

            // Reload from the saved project: a fresh worker must get the key
            // route back from the persisted field, not from live state.
            let saved = serde_json::to_string(&studio.project).unwrap();
            studio.project = serde_json::from_str(&saved).unwrap();
            studio.live_plugin_runtimes.clear();
            let reloaded = studio
                .compiled_graph_with_plugins(PluginGraphMode::Realtime, false)
                .unwrap();
            assert!(reloaded.has_sidechain(Studio::group_node(20).unwrap(), bus));
            assert_ne!(
                studio
                    .live_plugin_runtimes
                    .values()
                    .next()
                    .unwrap()
                    .pid
                    .load(std::sync::atomic::Ordering::Relaxed),
                pid,
                "reload spawned a fresh worker"
            );
        });
    }

    fn write_sine_wav(path: &std::path::Path, freq: f32, amp: f32, frames: usize) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut wav = hound::WavWriter::create(path, spec).unwrap();
        for i in 0..frames {
            let x = (std::f32::consts::TAU * freq * i as f32 / 48_000.0).sin() * amp;
            wav.write_sample(x).unwrap();
        }
        wav.finalize().unwrap();
    }

    fn audio_track(id: u64, clip_id: u64, name: &str, source: std::path::PathBuf) -> Track {
        let mut track = Track::new(id, name, TrackKind::Audio);
        track.clips.push(Clip {
            id: clip_id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ * 4),
            kind: ClipKind::Audio(AudioClip {
                source,
                warped: false,
                warp: None,
                source_offset_frames: 0,
                placement_offset_ns: 0,
                gain: 1.0,
                fade_in_ms: 0,
                fade_out_ms: 0,
                reversed: false,
                pitch_semitones: 0.0,
                fine_cents: 0.0,
                crossfade_in_ms: None,
                crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
            }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        track
    }

    #[test]
    fn dynamics_gate_uses_filtered_external_key_and_falls_back_to_self() {
        let dir = std::env::temp_dir().join(format!("rusty-gate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        write_sine_wav(&dir.join("kick.wav"), 50., 0.9, 96000);
        write_sine_wav(&dir.join("pad.wav"), 110., 0.05, 96000);
        let mut studio = Studio::with_sample_rate(48000);
        studio.view = View::Arrangement;
        studio.project = Project::new("Gate", Tempo::default());
        let mut kick = audio_track(1, 11, "Kick", dir.join("kick.wav"));
        kick.muted = true;
        let mut pad = audio_track(2, 21, "Pad", dir.join("pad.wav"));
        let mut gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
        gate.threshold_db = -12.;
        gate.sidechain = Some(daw_core::SidechainConfig::new(1));
        pad.effects.push(gate);
        studio.project.tracks.extend([kick, pad]);
        let energy = |studio: &mut Studio| {
            let mut g = studio.compiled_graph_with_live(false).unwrap();
            (0..24000)
                .map(|i| g.render_frame(i).left)
                .skip(12000)
                .map(|v| v * v)
                .sum::<f32>()
        };
        let open = energy(&mut studio);
        assert!(open > 1.);
        studio.project.tracks[1].effects[0]
            .sidechain
            .as_mut()
            .unwrap()
            .hpf_hz = 500.;
        assert!(energy(&mut studio) < open * 0.01);
        studio.project.tracks.remove(0);
        assert_eq!(energy(&mut studio), 0.);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ghost_kick_ducks_the_bass_in_the_compiled_and_exported_graph() {
        let dir = std::env::temp_dir().join(format!("rusty-sidechain-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let kick_wav = dir.join("kick.wav");
        let bass_wav = dir.join("bass.wav");
        write_sine_wav(&kick_wav, 50.0, 0.9, 96_000);
        write_sine_wav(&bass_wav, 110.0, 0.05, 96_000);

        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = daw_core::Project::new("Ducking", daw_core::time::Tempo::default());
        let mut kick = audio_track(1, 11, "Kick", kick_wav);
        kick.muted = true; // ghost kick: keys pre-fader, never heard
        let mut bass = audio_track(2, 21, "Bass", bass_wav);
        let mut comp = BuiltinEffect::new(BuiltinEffectKind::Compressor);
        comp.threshold_db = -30.0;
        comp.ratio = 10.0;
        comp.attack_ms = 2.0;
        bass.effects.push(comp);
        let mut synth = Track::new(3, "Pad", TrackKind::Midi);
        synth.effects.push(comp_keyed_by(1));
        studio.project.tracks.extend([kick, bass, synth]);
        studio.next_id = 100;

        let bass_energy = |studio: &mut Studio| {
            let mut graph = studio.compiled_graph_with_live(false).unwrap();
            (0..48_000_u64)
                .map(|frame| graph.render_frame(frame).left)
                .skip(24_000)
                .map(|x| x * x)
                .sum::<f32>()
        };
        let self_keyed = bass_energy(&mut studio);
        studio.project.tracks[1].effects[0].sidechain = Some(daw_core::SidechainConfig::new(1));
        let graph = studio.compiled_graph_with_live(false).unwrap();
        let kick_node = Studio::track_audio_node(1).unwrap();
        assert!(graph.has_sidechain(kick_node, Studio::track_audio_node(2).unwrap()));
        assert!(graph.has_sidechain(kick_node, Studio::track_midi_node(3).unwrap()));
        let ducked = bass_energy(&mut studio);
        let reduction_db = 10.0 * (self_keyed / ducked).log10();
        assert!(reduction_db > 15.0, "bass ducked by {reduction_db} dB");

        // Offline export renders the same keyed graph.
        let path = dir.join("mix.wav");
        let peak = render_mix_to_wav(
            studio.compiled_graph_with_live(false).unwrap(),
            &ArrangementSchedule::default(),
            48_000,
            &path,
            48_000,
        )
        .unwrap();
        assert!(peak > 0.0 && peak < 0.05 * 0.5, "exported bass peak {peak}");

        // Deleting the key track falls back to self-key without a graph error.
        studio.project.tracks.remove(0);
        assert!((bass_energy(&mut studio) - self_keyed).abs() <= self_keyed * 1e-6);
        let _ = std::fs::remove_dir_all(dir);
    }
}
