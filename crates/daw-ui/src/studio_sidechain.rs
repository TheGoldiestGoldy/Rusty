// SPDX-License-Identifier: GPL-3.0-or-later
// Sidechain keys: which track keys which COMP, cycle checks, and the graph
// routes they compile to. The engine side lives in daw-engine graph.rs
// (`GraphBuilder::sidechain_slot`) and effects.rs (`KeyPath`).

use super::*;

/// The key slot of an external insert, or `None` for the instrument and for
/// inserts past the eighth keyed effect. Built-in COMP slots stay 0..8; plug-in
/// slots live at 8..16 so both can be keyed on the same track.
pub(super) fn plugin_key_slot(track: &daw_core::Track, index: usize) -> Option<usize> {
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
                    effect.enabled
                        && matches!(
                            effect.kind,
                            BuiltinEffectKind::Compressor | BuiltinEffectKind::Gate
                        )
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
pub(super) fn resolved_sidechains(project: &daw_core::Project) -> Vec<(u64, usize, u64)> {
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
pub(super) fn add_sidechain_routes(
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
pub(super) struct KeyChoice {
    pub(super) track_id: u64,
    pub(super) name: String,
    /// Picking it would make the graph loop; shown disabled.
    loops: bool,
}

/// KEY selector entries for the COMP at `slot` on `track_id`: every other
/// audio, MIDI or group track, flagged when keying from it would loop given
/// the project's other keys.
pub(super) fn sidechain_choices(
    project: &daw_core::Project,
    track_id: u64,
    slot: usize,
) -> Vec<KeyChoice> {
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
    pub(super) fn track_key_level(&self, track_id: u64) -> f32 {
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
    pub(super) fn draw_comp_key_row(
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
                    ui.label(title)
                        .help("SIDECHAIN KEY", "which track drives this detector.");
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
                    .show_ui(ui, |ui| {
                        eg_menu_body(ui);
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
    pub(super) fn draw_plugin_key_row(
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
                .show_ui(ui, |ui| {
                    eg_menu_body(ui);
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
#[path = "studio_sidechain_tests.rs"]
mod sidechain_tests;
