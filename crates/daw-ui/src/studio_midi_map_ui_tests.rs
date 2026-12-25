// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn studio() -> Studio {
    Studio::with_sample_rate(48_000)
}

fn selected_midi_track(studio: &Studio) -> u64 {
    studio
        .project
        .tracks
        .iter()
        .find(|track| track.kind == TrackKind::Midi)
        .expect("demo has a MIDI track")
        .id
}

fn volume_mapping(port: &str, channel: Option<u8>) -> MidiMapping {
    MidiMapping {
        port: port.into(),
        channel,
        control: MidiControl::Cc(7),
        mode: MidiLearnMode::Absolute,
        min: 0.0,
        max: 1.0,
        takeover: MidiTakeover::Jump,
        target: MidiTarget::Param(AutomationTarget::Volume),
    }
}

fn cc(channel: u8, value: u8) -> MidiInputEvent {
    MidiInputEvent::ControlChange {
        channel,
        controller: 7,
        value,
    }
}

#[test]
fn a_remote_cc_tracks_the_selected_track_volume() {
    let mut studio = studio();
    let id = selected_midi_track(&studio);
    studio.selected_track = Some(id);
    studio.midi_ports.insert(
        "Keys".into(),
        MidiPortSetting {
            remote: true,
            ..Default::default()
        },
    );
    studio
        .project
        .midi_mappings
        .push(volume_mapping("Keys", None));
    studio.midi_remote_event("Keys", cc(3, 127));
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == id)
        .unwrap();
    assert_eq!(track.volume, 2.0);
    studio.midi_remote_event("Keys", cc(3, 0));
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == id)
        .unwrap();
    assert_eq!(track.volume, 0.0);
}

#[test]
fn mappings_ignore_other_ports_and_channels() {
    let mut studio = studio();
    let id = selected_midi_track(&studio);
    studio.selected_track = Some(id);
    studio.midi_ports.insert(
        "Keys".into(),
        MidiPortSetting {
            remote: true,
            ..Default::default()
        },
    );
    studio
        .project
        .midi_mappings
        .push(volume_mapping("Keys", Some(2)));
    studio.midi_remote_event("Keys", cc(3, 127));
    assert_eq!(
        studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap()
            .volume,
        1.0
    );
    studio.midi_remote_event("Other", cc(2, 127));
    assert_eq!(
        studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap()
            .volume,
        1.0
    );
    studio.midi_remote_event("Keys", cc(2, 127));
    assert_eq!(
        studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap()
            .volume,
        2.0
    );
    // A port without REMOTE is ignored even with a matching mapping.
    studio.midi_ports.insert(
        "Keys".into(),
        MidiPortSetting {
            track: true,
            ..Default::default()
        },
    );
    studio.midi_remote_event("Keys", cc(2, 0));
    assert_eq!(
        studio
            .project
            .tracks
            .iter()
            .find(|track| track.id == id)
            .unwrap()
            .volume,
        2.0
    );
}

#[test]
fn learning_captures_the_next_remote_control_on_its_port_and_channel() {
    let mut studio = studio();
    studio.midi_ports.insert(
        "Keys".into(),
        MidiPortSetting {
            remote: true,
            ..Default::default()
        },
    );
    studio.midi_map.learn = Some(MidiLearnArm {
        target: MidiTarget::Param(AutomationTarget::Pan),
        edit: None,
        global: false,
    });
    studio.midi_remote_event("Keys", cc(5, 64));
    assert_eq!(studio.project.midi_mappings.len(), 1);
    let mapping = &studio.project.midi_mappings[0];
    assert_eq!(mapping.port, "Keys");
    assert_eq!(mapping.channel, Some(5));
    assert_eq!(mapping.control, MidiControl::Cc(7));
    assert_eq!(mapping.target, MidiTarget::Param(AutomationTarget::Pan));
    assert!(studio.midi_map.learn.is_none());
    // The learned control does not also write its target on the same message.
    assert_eq!(
        studio
            .project
            .tracks
            .iter()
            .find(|track| track.kind == TrackKind::Midi)
            .unwrap()
            .pan,
        0.0
    );
}

#[test]
fn a_transport_mapping_presses_once_per_button_edge() {
    let mut studio = studio();
    studio.midi_ports.insert(
        "Pads".into(),
        MidiPortSetting {
            remote: true,
            ..Default::default()
        },
    );
    studio.midi_map.global.push(MidiMapping {
        port: "Pads".into(),
        channel: None,
        control: MidiControl::Note(36),
        mode: MidiLearnMode::Toggle,
        min: 0.0,
        max: 1.0,
        takeover: MidiTakeover::Jump,
        target: MidiTarget::Transport(TransportAction::Metronome),
    });
    let enabled = studio.project.metronome_enabled;
    let on = MidiInputEvent::NoteOn {
        channel: 0,
        note: 36,
        velocity: 100,
    };
    let off = MidiInputEvent::NoteOff {
        channel: 0,
        note: 36,
    };
    studio.midi_remote_event("Pads", on);
    assert_ne!(studio.project.metronome_enabled, enabled);
    studio.midi_remote_event("Pads", on);
    assert_ne!(
        studio.project.metronome_enabled, enabled,
        "held pad does not repeat"
    );
    studio.midi_remote_event("Pads", off);
    studio.midi_remote_event("Pads", on);
    assert_eq!(studio.project.metronome_enabled, enabled);
}

/// Latency of the graph a rebuild would publish and of the export graph.
fn compiled_latency(studio: &mut Studio) -> (Option<u64>, u64) {
    let live = studio
        .compiled_graph_with_live(true)
        .unwrap()
        .node_output_latency(MASTER_ID);
    let export = studio
        .compiled_plugin_export_graph()
        .unwrap()
        .latency_frames;
    (live, export)
}

fn gate_mapping(device_uid: u64, master: bool, param: u16, cc: u8) -> MidiMapping {
    let target = if master {
        AutomationTarget::MasterDevice { device_uid, param }
    } else {
        AutomationTarget::DeviceParam { device_uid, param }
    };
    MidiMapping {
        port: "Keys".into(),
        channel: None,
        control: MidiControl::Cc(cc),
        mode: MidiLearnMode::Absolute,
        min: 0.0,
        max: 1.0,
        takeover: MidiTakeover::Jump,
        target: MidiTarget::Param(target),
    }
}

fn mapped(cc: u8, value: u8) -> MidiInputEvent {
    MidiInputEvent::ControlChange {
        channel: 0,
        controller: cc,
        value,
    }
}

#[test]
fn disjoint_midi_frames_preserve_the_drag_and_earlier_save_snapshot() {
    let mut studio = studio();
    let id = selected_midi_track(&studio);
    studio.selected_track = Some(id);
    studio.midi_map.global.clear();
    studio.midi_ports.insert(
        "Keys".into(),
        MidiPortSetting {
            remote: true,
            ..Default::default()
        },
    );
    let return_id = 90_000;
    studio
        .project
        .tracks
        .push(Track::new(return_id, "A Return", TrackKind::Return));
    let threshold = daw_core::EffectParam::Threshold as u16;
    let gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
    let master_gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
    let preset = &BuiltinKind::Fm.presets()[0];
    let instrument =
        BuiltinInstrument::native(BuiltinKind::Fm.bank(), preset.name, preset.values.to_vec());
    studio.project.midi_mappings.extend([
        MidiMapping {
            target: MidiTarget::Param(AutomationTarget::Pan),
            ..volume_mapping("Keys", None)
        },
        MidiMapping {
            target: MidiTarget::Param(AutomationTarget::Send { return_id }),
            control: MidiControl::Cc(8),
            ..volume_mapping("Keys", None)
        },
        gate_mapping(gate.uid, false, threshold, 9),
        gate_mapping(master_gate.uid, true, threshold, 10),
        gate_mapping(instrument.uid, false, 0, 11),
    ]);
    studio.project.master.effects.push(master_gate);
    let track = studio.project.track_mut(id).unwrap();
    track.effects.push(gate);
    track.instrument = Some(instrument);
    let initial = studio.project.clone();
    let mut expected = vec![initial.clone()];
    studio.history = ProjectHistory::new(&initial);
    let selection = studio.editor_selection();
    studio.project.master.volume = 1.53;
    studio.project.track_mut(id).unwrap().volume = 0.39;
    studio
        .history
        .observe(&mut studio.project, selection.clone(), true);
    let in_flight = studio.history.snapshot(&mut studio.project);
    let saved = studio.project.clone();
    for raw in [17, 91] {
        for cc in 7..=11 {
            studio.midi_remote_event("Keys", mapped(cc, raw));
        }
        studio.finish_mapped_controls();
        assert!(studio.history.pending.is_some());
        let mut midi_only = studio.project.clone();
        midi_only.master.volume = initial.master.volume;
        let track = midi_only.track_mut(id).unwrap();
        track.volume = initial.tracks.iter().find(|t| t.id == id).unwrap().volume;
        assert_eq!(
            track
                .sends
                .iter()
                .find(|s| s.return_id == return_id)
                .unwrap()
                .level,
            f32::from(raw) / 127.0
        );
        let native = track
            .instrument
            .as_ref()
            .unwrap()
            .native_params
            .as_ref()
            .unwrap();
        assert_eq!(&native[1..], &preset.values[1..]);
        assert_ne!(
            midi_only.master.effects,
            expected.last().unwrap().master.effects
        );
        expected.push(midi_only);
    }
    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    assert_eq!(studio.history.position(), 3);
    expected.push(studio.project.clone());
    for project in expected[..3].iter().rev() {
        studio
            .history
            .undo(&mut studio.project, selection.clone())
            .unwrap();
        assert_eq!(&studio.project, project);
    }
    for project in &expected[1..] {
        studio
            .history
            .redo(&mut studio.project, selection.clone())
            .unwrap();
        assert_eq!(&studio.project, project);
    }
    assert_eq!(in_flight.to_project(), saved);
}

#[test]
fn held_fader_still_owns_its_midi_mapping_after_crossing_the_start() {
    let mut studio = studio();
    studio.midi_map.global.clear();
    studio.midi_ports.insert(
        "Keys".into(),
        MidiPortSetting {
            remote: true,
            ..Default::default()
        },
    );
    studio.project.midi_mappings.push(MidiMapping {
        target: MidiTarget::Param(AutomationTarget::MasterVolume),
        ..volume_mapping("Keys", None)
    });
    let initial = studio.project.clone();
    studio.history = ProjectHistory::new(&initial);
    let selection = studio.editor_selection();
    for value in [1.73, initial.master.volume] {
        studio.project.master.volume = value;
        studio
            .history
            .observe(&mut studio.project, selection.clone(), true);
    }
    studio.midi_remote_event("Keys", mapped(7, 127));
    studio.finish_mapped_controls();
    assert_eq!(studio.history.position(), 0);
    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    assert_eq!(studio.project.master.volume, 4.0);
    assert_eq!(studio.history.position(), 1);
    studio.history.undo(&mut studio.project, selection).unwrap();
    assert_eq!(studio.project, initial);
}

/// A MIDI-mapped GATE lookahead is structural: it must reach the live
/// graph through the existing off-callback rebuild, on a track and on
/// the master, while ordinary mapped knobs stay on the live banks.
#[test]
fn mapped_gate_lookahead_rebuilds_live_delay_on_track_and_master() {
    let lookahead = daw_core::EffectParam::GateLookahead as u16;
    let threshold = daw_core::EffectParam::Threshold as u16;
    for master in [false, true] {
        for (enabled, wet) in [(true, 1.0), (true, 0.0), (false, 1.0)] {
            let case = format!("master {master} enabled {enabled} wet {wet}");
            let mut studio = studio();
            let id = selected_midi_track(&studio);
            studio.selected_track = Some(id);
            studio.project.metronome_enabled = false;
            let mut gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
            gate.enabled = enabled;
            gate.wet = wet;
            let uid = gate.uid;
            if master {
                studio.project.master.effects.push(gate);
            } else {
                studio.project.track_mut(id).unwrap().effects.push(gate);
            }
            studio.midi_ports.insert(
                "Keys".into(),
                MidiPortSetting {
                    remote: true,
                    ..Default::default()
                },
            );
            studio
                .project
                .midi_mappings
                .push(gate_mapping(uid, master, lookahead, 20));
            studio
                .project
                .midi_mappings
                .push(gate_mapping(uid, master, threshold, 21));
            studio.compiled_graph().unwrap();
            studio.fx_rebuild_pending = false;
            let gate = |studio: &Studio| {
                let effects = if master {
                    &studio.project.master.effects
                } else {
                    &studio
                        .project
                        .tracks
                        .iter()
                        .find(|t| t.id == id)
                        .unwrap()
                        .effects
                };
                effects
                    .iter()
                    .find(|effect| effect.uid == uid)
                    .unwrap()
                    .clone()
            };
            let expected = |ms: f32| {
                if enabled {
                    (48_000.0 * ms / 1000.0) as u64
                } else {
                    0
                }
            };
            assert_eq!(compiled_latency(&mut studio), (Some(0), 0), "{case}");
            // 0 -> 5 -> 5 (repeated) -> 0 ms; 5 ms is 240 frames at 48 kHz.
            for (value, ms, rebuild) in [(127, 5.0, true), (127, 5.0, false), (0, 0.0, true)] {
                studio.midi_remote_event("Keys", mapped(20, value));
                assert_eq!(gate(&studio).dynamics.gate_lookahead, ms, "{case}: stored");
                assert_eq!(
                    studio.fx_rebuild_pending,
                    rebuild,
                    "{case}: {ms} ms must {}request the rebuild",
                    if rebuild { "" } else { "not " }
                );
                studio.fx_rebuild_pending = false;
                let latency = expected(ms);
                assert_eq!(
                    compiled_latency(&mut studio),
                    (Some(latency), latency),
                    "{case}"
                );
            }
            // An ordinary mapped knob stays live: bank updated, no rebuild.
            studio.midi_remote_event("Keys", mapped(21, 64));
            assert!(!studio.fx_rebuild_pending, "{case}: threshold is live");
            if enabled {
                let key = (if master { MASTER_CHANNEL_KEY } else { id }, uid);
                assert_eq!(
                    studio.effect_params[&key].get(usize::from(threshold)),
                    gate(&studio).param_values()[usize::from(threshold)],
                    "{case}: threshold reached the live bank"
                );
            }
            assert_eq!(
                studio.project.midi_mappings.len(),
                2,
                "{case}: mappings kept"
            );
        }
    }
}

#[test]
fn legacy_port_file_loads_by_stable_identity_and_preserves_opt_outs() {
    let dir = std::env::temp_dir().join(format!("rusty-midi-ports-legacy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(MIDI_PORTS_FILE),
        "UX18 virtual A:Keys 128:0\t1\t0\t0\n\
             UX18 virtual A:Keys 129:0\t1\t0\t0\n\
             UX18 virtual B:Keys 128:0\t1\t1\t1\n\
             UX18 virtual B:Keys 130:0\t0\t0\t0\n",
    )
    .unwrap();
    let loaded = load_midi_ports(Some(&dir));
    assert_eq!(
        loaded.get("UX18 virtual A:Keys"),
        Some(&MidiPortSetting {
            track: true,
            remote: false,
            sync: false
        }),
        "both lines enabled track: the user policy follows the renumbered device"
    );
    assert_eq!(
        loaded.get("UX18 virtual B:Keys"),
        Some(&MidiPortSetting::default()),
        "a stale enabled line can never re-enable an opt-out"
    );
    assert!(!loaded.keys().any(|key| key.contains("128:0")));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn toggling_writes_the_stable_port_and_applies_after_renumbering() {
    let dir = std::env::temp_dir().join(format!("rusty-midi-ports-toggle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.settings.config_dir = Some(dir.clone());
    studio.midi_set_port_flag("UX18 virtual A:Keys 128:0", true, false, false);
    let text = std::fs::read_to_string(dir.join(MIDI_PORTS_FILE)).unwrap();
    assert_eq!(text, "UX18 virtual A:Keys\t1\t0\t0\n");
    let reloaded = load_midi_ports(Some(&dir));
    assert!(reloaded.get("UX18 virtual A:Keys").unwrap().track);
    assert!(!reloaded.get("UX18 virtual A:Keys").unwrap().remote);
    // The reconnected device with a new ALSA address sees the policy.
    studio.midi_set_port_flag("UX18 virtual A:Keys 133:1", false, false, false);
    let text = std::fs::read_to_string(dir.join(MIDI_PORTS_FILE)).unwrap();
    assert_eq!(text, "UX18 virtual A:Keys\t0\t0\t0\n");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn learned_and_reconnected_controls_map_through_the_stable_identity() {
    let mut studio = Studio::with_sample_rate(48_000);
    let id = selected_midi_track(&studio);
    studio.selected_track = Some(id);
    studio.midi_ports.insert(
        "UX18 virtual A:Keys".into(),
        MidiPortSetting {
            remote: true,
            ..Default::default()
        },
    );
    studio.midi_map.learn = Some(MidiLearnArm {
        target: MidiTarget::Param(AutomationTarget::Pan),
        edit: None,
        global: false,
    });
    studio.midi_remote_event("UX18 virtual A:Keys 128:0", cc(3, 64));
    assert_eq!(studio.project.midi_mappings.len(), 1);
    assert_eq!(studio.project.midi_mappings[0].port, "UX18 virtual A:Keys");
    assert_eq!(studio.project.midi_mappings[0].channel, Some(3));
    // The newly learned mapping takes over by pickup: a move away from the
    // current pan is ignored until the control crosses it.
    studio.midi_remote_event("UX18 virtual A:Keys 133:1", cc(3, 127));
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == id)
        .unwrap();
    assert_eq!(track.pan, 0.0, "pickup does not jump");
    studio.midi_remote_event("UX18 virtual A:Keys 133:1", cc(3, 0));
    studio.midi_remote_event("UX18 virtual A:Keys 133:1", cc(3, 64));
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == id)
        .unwrap();
    assert!(
        track.pan > 0.0,
        "crossing the current value tracks, pan={}",
        track.pan
    );
    // A project saved by older code carried the live address; it still matches.
    studio.project.midi_mappings[0].port = "UX18 virtual A:Keys 127:0".into();
    studio.midi_remote_event("UX18 virtual A:Keys 133:1", cc(3, 0));
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == id)
        .unwrap();
    assert_eq!(track.pan, -1.0);
    // A different controller with a similar name does not reach the mapping.
    studio.midi_remote_event("UX18 virtual B:Keys 133:1", cc(3, 127));
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == id)
        .unwrap();
    assert_eq!(track.pan, -1.0);
}

#[test]
fn sustain_pedal_can_be_learned_and_drives_a_parameter_as_cc64() {
    let mut studio = studio();
    let id = selected_midi_track(&studio);
    studio.selected_track = Some(id);
    studio.midi_ports.insert(
        "Pedals".into(),
        MidiPortSetting {
            remote: true,
            ..Default::default()
        },
    );
    studio.midi_map.arm(MidiLearnArm {
        target: MidiTarget::Param(AutomationTarget::Volume),
        edit: None,
        global: false,
    });
    studio.midi_remote_event(
        "Pedals 12:0",
        MidiInputEvent::Sustain {
            channel: 4,
            value: 127,
        },
    );
    assert_eq!(studio.project.midi_mappings.len(), 1);
    let mapping = &studio.project.midi_mappings[0];
    assert_eq!(mapping.control, MidiControl::Cc(64));
    assert_eq!(mapping.port, "Pedals");
    assert_eq!(mapping.channel, Some(4));
    assert!(studio.midi_map.confirmed.as_ref().unwrap().contains("CC64"));
    // Newly learned project mappings take over by pickup.
    studio.midi_remote_event(
        "Pedals 12:0",
        MidiInputEvent::Sustain {
            channel: 4,
            value: 0,
        },
    );
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == id)
        .unwrap();
    assert_eq!(track.volume, 1.0, "pickup waits for a crossing");
    studio.midi_remote_event(
        "Pedals 12:0",
        MidiInputEvent::Sustain {
            channel: 4,
            value: 64,
        },
    );
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == id)
        .unwrap();
    assert!(track.volume > 1.0, "crossing starts tracking the pedal");
    studio.midi_remote_event(
        "Pedals 12:0",
        MidiInputEvent::Sustain {
            channel: 4,
            value: 127,
        },
    );
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == id)
        .unwrap();
    assert_eq!(track.volume, 2.0);
    studio.midi_remote_event(
        "Pedals 12:0",
        MidiInputEvent::Sustain {
            channel: 4,
            value: 0,
        },
    );
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == id)
        .unwrap();
    assert_eq!(track.volume, 0.0);
}

#[test]
fn learning_a_used_control_requires_an_explicit_conflict_choice() {
    let mut studio = studio();
    let id = selected_midi_track(&studio);
    studio.selected_track = Some(id);
    studio.midi_ports.insert(
        "Keys".into(),
        MidiPortSetting {
            remote: true,
            ..Default::default()
        },
    );
    studio
        .project
        .midi_mappings
        .push(volume_mapping("Keys", None));
    studio.midi_map.arm(MidiLearnArm {
        target: MidiTarget::Param(AutomationTarget::Pan),
        edit: None,
        global: false,
    });
    studio.midi_remote_event("Keys", cc(3, 64));
    assert_eq!(
        studio.project.midi_mappings.len(),
        1,
        "existing mapping is untouched"
    );
    assert_eq!(
        studio.project.midi_mappings[0].target,
        MidiTarget::Param(AutomationTarget::Volume)
    );
    let conflict = studio.midi_map.conflict.clone().expect("conflict surfaced");
    assert_eq!(conflict.existing.len(), 1);
    assert!(!conflict.existing[0].0, "project mapping");
    assert_eq!(
        conflict.existing[0].1.target,
        MidiTarget::Param(AutomationTarget::Volume)
    );
    studio.midi_resolve_conflict(MidiConflictChoice::Cancel);
    assert!(studio.midi_map.conflict.is_none());
    assert_eq!(studio.project.midi_mappings.len(), 1);

    studio.midi_map.arm(MidiLearnArm {
        target: MidiTarget::Param(AutomationTarget::Pan),
        edit: None,
        global: false,
    });
    studio.midi_remote_event("Keys", cc(3, 64));
    studio.midi_resolve_conflict(MidiConflictChoice::AddAlongside);
    assert_eq!(studio.project.midi_mappings.len(), 2);
    assert!(
        studio
            .project
            .midi_mappings
            .iter()
            .any(|m| m.target == MidiTarget::Param(AutomationTarget::Volume))
    );
    assert!(
        studio
            .project
            .midi_mappings
            .iter()
            .any(|m| m.target == MidiTarget::Param(AutomationTarget::Pan))
    );

    studio.midi_map.arm(MidiLearnArm {
        target: MidiTarget::Param(AutomationTarget::MasterVolume),
        edit: None,
        global: false,
    });
    studio.midi_remote_event("Keys", cc(3, 64));
    assert_eq!(studio.midi_map.conflict.as_ref().unwrap().existing.len(), 2);
    studio.midi_resolve_conflict(MidiConflictChoice::Replace);
    assert_eq!(studio.project.midi_mappings.len(), 1);
    assert_eq!(
        studio.project.midi_mappings[0].target,
        MidiTarget::Param(AutomationTarget::MasterVolume)
    );
}

#[test]
fn replace_conflict_recomputes_rows_after_an_earlier_mapping_is_unlearned() {
    let mut studio = studio();
    let id = selected_midi_track(&studio);
    studio.selected_track = Some(id);
    studio.midi_ports.insert(
        "Keys".into(),
        MidiPortSetting {
            remote: true,
            ..Default::default()
        },
    );
    let make = |controller: u8, target: AutomationTarget| MidiMapping {
        port: "Keys".into(),
        channel: None,
        control: MidiControl::Cc(controller),
        mode: MidiLearnMode::Absolute,
        min: 0.0,
        max: 1.0,
        takeover: MidiTakeover::Jump,
        target: MidiTarget::Param(target),
    };
    studio
        .project
        .midi_mappings
        .push(make(1, AutomationTarget::Volume));
    studio
        .project
        .midi_mappings
        .push(make(7, AutomationTarget::Pan));
    studio
        .project
        .midi_mappings
        .push(make(8, AutomationTarget::MasterVolume));
    studio.midi_map.arm(MidiLearnArm {
        target: MidiTarget::Param(AutomationTarget::Volume),
        edit: None,
        global: false,
    });
    studio.midi_remote_event("Keys", cc(3, 64));
    assert!(studio.midi_map.conflict.is_some());
    // While the conflict is pending, unlearn the first row. A stored
    // index would now point at the unrelated CC8 MasterVolume mapping.
    studio.project.midi_mappings.remove(0);
    assert_eq!(studio.project.midi_mappings.len(), 2);
    studio.midi_resolve_conflict(MidiConflictChoice::Replace);
    assert_eq!(studio.project.midi_mappings.len(), 2);
    let controls: Vec<(u8, MidiTarget)> = studio
        .project
        .midi_mappings
        .iter()
        .map(|m| {
            (
                match m.control {
                    MidiControl::Cc(n) => n,
                    _ => 99,
                },
                m.target,
            )
        })
        .collect();
    assert!(
        controls.contains(&(8, MidiTarget::Param(AutomationTarget::MasterVolume))),
        "the unrelated mapping survives: {controls:?}"
    );
    assert_eq!(
        controls
            .iter()
            .filter(
                |(cc, target)| *cc == 7 && *target == MidiTarget::Param(AutomationTarget::Volume)
            )
            .count(),
        1,
        "the new mapping is added: {controls:?}"
    );
    assert!(
        !controls.contains(&(7, MidiTarget::Param(AutomationTarget::Pan))),
        "the conflicting CC7 mapping is replaced, not left double-triggering: {controls:?}"
    );
}

#[test]
fn relearn_second_identical_mapping_preserves_first() {
    let mut studio = studio();
    let original = volume_mapping("Keys", None);
    studio.project.midi_mappings = vec![original.clone(), original.clone()];
    let arm = MidiLearnArm {
        target: original.target,
        edit: Some(MidiEditRow::capture(&studio.project.midi_mappings, 1)),
        global: false,
    };
    studio.midi_learn_capture(arm, "Keys", MidiControl::Cc(9), 2);
    assert_eq!(studio.project.midi_mappings[0], original);
    assert_eq!(studio.project.midi_mappings[1].control, MidiControl::Cc(9));
}

#[test]
fn duplicate_relearn_resolves_before_removing_conflicts_or_cancels_on_list_changes() {
    for choice in [
        MidiConflictChoice::Replace,
        MidiConflictChoice::AddAlongside,
    ] {
        for changed in [false, true] {
            let mut studio = studio();
            let original = volume_mapping("Keys", None);
            let mut other = original.clone();
            other.control = MidiControl::Cc(9);
            studio.project.midi_mappings = vec![other.clone(), original.clone(), original.clone()];
            let arm = MidiLearnArm {
                target: original.target,
                edit: Some(MidiEditRow::capture(&studio.project.midi_mappings, 2)),
                global: false,
            };
            studio.midi_learn_capture(arm, "Keys", other.control, 2);
            assert!(studio.midi_map.conflict.is_some());
            if changed {
                studio.project.midi_mappings.remove(1);
            }
            let before = studio.project.midi_mappings.clone();
            studio.midi_resolve_conflict(choice);
            let rows = &studio.project.midi_mappings;
            if changed {
                assert_eq!(*rows, before);
            } else {
                let offset = usize::from(choice == MidiConflictChoice::AddAlongside);
                assert_eq!(rows.len(), 2 + offset);
                assert_eq!(rows[offset], original);
                assert_eq!(rows[1 + offset].control, other.control);
                assert_eq!(rows[1 + offset].channel, Some(2));
            }
        }
    }
}

#[test]
fn relearn_row_is_found_by_value_after_an_earlier_row_is_removed_while_waiting() {
    let mut studio = studio();
    let id = selected_midi_track(&studio);
    studio.selected_track = Some(id);
    studio.midi_ports.insert(
        "Keys".into(),
        MidiPortSetting {
            remote: true,
            ..Default::default()
        },
    );
    let first = volume_mapping("Keys", None);
    let mut second = volume_mapping("Keys", None);
    second.control = MidiControl::Cc(9);
    second.target = MidiTarget::Param(AutomationTarget::Pan);
    studio.project.midi_mappings.push(first);
    studio.project.midi_mappings.push(second.clone());
    studio.midi_map.arm(MidiLearnArm {
        target: second.target,
        edit: Some(MidiEditRow::capture(&studio.project.midi_mappings, 1)),
        global: false,
    });
    // The armed row was second; removing the first row makes index 1 out
    // of range. The row is found by its original value and updated.
    studio.project.midi_mappings.remove(0);
    studio.midi_remote_event("Keys", cc(2, 100));
    assert!(studio.midi_map.conflict.is_none());
    assert_eq!(studio.project.midi_mappings.len(), 1);
    let mapping = &studio.project.midi_mappings[0];
    assert_eq!(mapping.target, MidiTarget::Param(AutomationTarget::Pan));
    assert_eq!(mapping.control, MidiControl::Cc(7));
    assert_eq!(mapping.channel, Some(2));
}

#[test]
fn global_transport_learn_saves_in_the_app_file_and_conflicts_across_scopes() {
    let dir = std::env::temp_dir().join(format!("rusty-midi-global-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut studio = studio();
    studio.settings.config_dir = Some(dir.clone());
    studio.midi_ports.insert(
        "Pads".into(),
        MidiPortSetting {
            remote: true,
            ..Default::default()
        },
    );
    studio.midi_map.arm(MidiLearnArm {
        target: MidiTarget::Transport(TransportAction::Play),
        edit: None,
        global: true,
    });
    studio.midi_remote_event(
        "Pads 12:0",
        MidiInputEvent::NoteOn {
            channel: 0,
            note: 36,
            velocity: 100,
        },
    );
    assert!(studio.project.midi_mappings.is_empty());
    assert_eq!(studio.midi_map.global.len(), 1);
    assert_eq!(studio.midi_map.global[0].port, "Pads");
    assert_eq!(
        studio.midi_map.global[0].target,
        MidiTarget::Transport(TransportAction::Play)
    );
    assert_eq!(
        load_global_midi_mappings(Some(&dir)),
        studio.midi_map.global
    );

    studio.midi_map.arm(MidiLearnArm {
        target: MidiTarget::Param(AutomationTarget::Volume),
        edit: None,
        global: false,
    });
    studio.midi_remote_event(
        "Pads 12:0",
        MidiInputEvent::NoteOn {
            channel: 0,
            note: 36,
            velocity: 100,
        },
    );
    assert_eq!(studio.midi_map.conflict.as_ref().unwrap().existing.len(), 1);
    assert!(
        studio.midi_map.conflict.as_ref().unwrap().existing[0].0,
        "global mapping"
    );
    studio.midi_resolve_conflict(MidiConflictChoice::Replace);
    assert!(studio.midi_map.global.is_empty());
    assert_eq!(load_global_midi_mappings(Some(&dir)), Vec::new());
    assert_eq!(studio.project.midi_mappings.len(), 1);
    assert_eq!(
        studio.project.midi_mappings[0].target,
        MidiTarget::Param(AutomationTarget::Volume)
    );

    studio.midi_map.arm(MidiLearnArm {
        target: MidiTarget::Transport(TransportAction::Stop),
        edit: None,
        global: true,
    });
    studio.midi_remote_event(
        "Pads 12:0",
        MidiInputEvent::NoteOn {
            channel: 0,
            note: 37,
            velocity: 100,
        },
    );
    assert_eq!(studio.midi_map.global.len(), 1);
    assert_eq!(
        load_global_midi_mappings(Some(&dir)),
        studio.midi_map.global
    );
    studio.midi_unlearn_all(true);
    assert!(studio.midi_map.global.is_empty());
    assert_eq!(
        studio.project.midi_mappings.len(),
        1,
        "project scope untouched"
    );
    studio.midi_unlearn_all(false);
    assert!(studio.project.midi_mappings.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn port_flags_round_trip_through_the_config_file() {
    let dir = std::env::temp_dir().join(format!("rusty-midi-ports-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let mut ports = BTreeMap::new();
    ports.insert(
        "Keys with spaces".to_owned(),
        MidiPortSetting {
            track: true,
            remote: true,
            sync: false,
        },
    );
    ports.insert(
        "Pads".to_owned(),
        MidiPortSetting {
            track: false,
            remote: true,
            sync: true,
        },
    );
    let mut text = String::new();
    for (port, setting) in &ports {
        text.push_str(&setting.line(port));
    }
    write_pref(Some(&dir), MIDI_PORTS_FILE, &text).unwrap();
    assert_eq!(load_midi_ports(Some(&dir)), ports);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disconnect_detaches_without_leaving_held_notes() {
    let mut studio = studio();
    studio.midi_ports.insert(
        "Keys".into(),
        MidiPortSetting {
            track: true,
            ..Default::default()
        },
    );
    studio
        .midi_port_targets
        .insert("Keys".into(), Arc::new(Mutex::new([(88, 8); 16])));
    studio.midi_held.insert((Arc::from("Keys"), 0, 60), 88);
    studio.midi_disconnect_port("Keys", true);
    assert!(studio.midi_held.is_empty());
    assert!(!studio.midi_port_targets.contains_key("Keys"));
    assert!(!studio.midi_connections.contains_key("Keys"));
}

#[test]
fn closing_outputs_clears_external_note_ownership() {
    let mut studio = studio();
    test_hardware_begin();
    studio
        .midi_external_held
        .insert((Arc::from("Keys"), 0, 60), ("Synth".into(), 2));
    studio.midi_close_outputs();
    assert!(studio.midi_external_held.is_empty());
    assert!(studio.midi_pending_output_panics.is_empty());
}

#[test]
fn project_mappings_survive_save_and_reload() {
    let mut project = Project::new("Mapped", Tempo::default());
    project.midi_mappings.push(volume_mapping("Keys", Some(1)));
    let json = serde_json::to_string(&project).unwrap();
    let back: Project = serde_json::from_str(&json).unwrap();
    assert_eq!(back.midi_mappings, project.midi_mappings);
    // A project written before mappings existed loads with an empty list.
    let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
    value.as_object_mut().unwrap().remove("midi_mappings");
    let old: Project = serde_json::from_value(value).unwrap();
    assert!(old.midi_mappings.is_empty());
}

#[test]
fn a_new_project_keeps_the_whole_midi_map_state() {
    let mut studio = studio();
    let arm = MidiLearnArm {
        target: MidiTarget::Param(AutomationTarget::Pan),
        edit: None,
        global: false,
    };
    studio.midi_map.arm(arm.clone());
    studio.midi_map.conflict = Some(MidiLearnConflict {
        arm,
        port: "Keys".into(),
        channel: 0,
        control: MidiControl::Cc(7),
        existing: Vec::new(),
    });
    studio.midi_map.confirmed = Some("learned".into());
    studio.midi_map.toggle_panel();
    studio
        .midi_map
        .states
        .insert((true, 0), MidiMappingState::default());
    studio.midi_map.global = vec![volume_mapping("Keys", None)];
    let project = studio.project.clone();
    studio.install_project(
        std::path::PathBuf::from("next.rusty"),
        project,
        HashMap::new(),
        Vec::new(),
    );
    assert!(studio.midi_map.panel_open());
    assert!(studio.midi_map.armed().is_some());
    assert!(studio.midi_map.conflict().is_some());
    assert_eq!(studio.midi_map.confirmed(), Some("learned"));
    assert_eq!(studio.midi_map.states.len(), 1);
    assert_eq!(studio.midi_map.global().len(), 1);
}
