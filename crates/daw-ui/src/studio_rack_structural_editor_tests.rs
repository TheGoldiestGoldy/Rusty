// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use daw_core::device_rack::{DeviceRack, RackChain, RackDevice, RackKind};

trait RackDeviceBuiltin {
    fn builtin(&self) -> Option<&BuiltinEffect>;
}
impl RackDeviceBuiltin for RackDevice {
    fn builtin(&self) -> Option<&BuiltinEffect> {
        match self {
            RackDevice::Builtin(effect) => Some(effect),
            _ => None,
        }
    }
}

fn text_center(output: &egui::FullOutput, label: &str) -> Pos2 {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing rack text {label:?}"))
}

fn has_text(output: &egui::FullOutput, label: &str) -> bool {
    output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::epaint::Shape::Text(text) if text.galley.text() == label)
        })
}

fn knob_center_above_label(output: &egui::FullOutput, label: &str) -> Pos2 {
    let label_pos = text_center(output, label);
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Circle(circle)
                if (circle.center.x - label_pos.x).abs() < 2.0 && circle.center.y < label_pos.y =>
            {
                Some(circle.center)
            }
            _ => None,
        })
        .min_by(|a, b| (label_pos.y - a.y).total_cmp(&(label_pos.y - b.y)))
        .unwrap_or_else(|| panic!("missing knob above rack label {label:?}"))
}

#[test]
fn rack_gate_child_exposes_a_structural_lookahead_control() {
    let ctx = eg_test_context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut rack = DeviceRack {
        uid: 1,
        kind: RackKind::Audio,
        selector: 0,
        chains: vec![RackChain::new(2)],
        macros: Default::default(),
    };
    let mut gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
    gate.uid = 3;
    gate.dynamics.gate_lookahead = 1.0;
    rack.chains[0]
        .devices
        .push(RackDevice::Builtin(Box::new(gate)));
    let effect = rack.chains[0].devices[0].builtin().unwrap();
    let mut edit = None;
    let screen_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0));
    let header_output = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen_rect),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, true, &mut edit);
            });
        },
    );
    let header_pos = text_center(&header_output, "gate");
    let header_button = |pressed| egui::Event::PointerButton {
        pos: header_pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen_rect),
            events: vec![egui::Event::PointerMoved(header_pos), header_button(true)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, true, &mut edit);
            });
        },
    );
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen_rect),
            events: vec![egui::Event::PointerMoved(header_pos), header_button(false)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, true, &mut edit);
            });
        },
    );
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen_rect),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, true, &mut edit);
            });
        },
    );
    assert!(has_text(&output, "lookahead"));
    // The painted knob centre is also the centre of its allocated response
    // rectangle. Use that geometry instead of estimating from font metrics.
    let knob_pos = knob_center_above_label(&output, "lookahead");
    assert!(screen_rect.contains(knob_pos));
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen_rect),
            events: vec![egui::Event::PointerMoved(knob_pos)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, true, &mut edit);
            });
        },
    );
    edit = None;
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen_rect),
            events: vec![
                egui::Event::PointerMoved(knob_pos),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: Vec2::new(0.0, 3.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, true, &mut edit);
            });
        },
    );
    let (param, value) = match edit {
        Some(RackEdit::EffectStructural { uid, param, value }) => {
            assert_eq!(uid, 3);
            (param, value)
        }
        _ => panic!("changing gate lookahead must emit a structural edit"),
    };
    assert_eq!(param, daw_core::EffectParam::GateLookahead as u16);
    assert!(value > 1.0 && value <= 5.0);

    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks.clear();
    let mut track = Track::new(1, "Gate", TrackKind::Audio);
    track.racks.push(rack);
    track.device_chain = Some(daw_core::TrackDeviceChain {
        effects: vec![daw_core::TrackEffectRef::Rack(1)],
        ..Default::default()
    });
    studio.project.tracks.push(track);
    studio.selected_track = Some(1);
    studio
        .apply_rack_edit(
            1,
            1,
            RackEdit::EffectStructural {
                uid: 3,
                param,
                value,
            },
        )
        .unwrap();
    assert!(studio.fx_rebuild_pending, "structural rack edit rebuilds");
    assert_eq!(
        studio.project.tracks[0].racks[0]
            .audio_effect(3)
            .expect("rack gate")
            .dynamics
            .gate_lookahead,
        value
    );
}

#[test]
fn rack_flanger_child_exposes_a_structural_through_zero_control() {
    let ctx = eg_test_context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut rack = DeviceRack {
        uid: 1,
        kind: RackKind::Audio,
        selector: 0,
        chains: vec![RackChain::new(2)],
        macros: Default::default(),
    };
    let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
    flanger.uid = 3;
    rack.chains[0]
        .devices
        .push(RackDevice::Builtin(Box::new(flanger)));
    let chain = &rack.chains[0];
    let effect = chain.devices[0].builtin().unwrap();

    let mut edit = None;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, true, &mut edit);
            });
        },
    );
    let pos = text_center(&output, "FLANGER");
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
            events: vec![egui::Event::PointerMoved(pos), button(true)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, true, &mut edit);
            });
        },
    );
    let _ = output;
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
            events: vec![egui::Event::PointerMoved(pos), button(false)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, true, &mut edit);
            });
        },
    );
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, true, &mut edit);
            });
        },
    );
    assert!(
        has_text(&output, "through zero"),
        "rack child must expose the structural through-zero control"
    );
    let key_pos = text_center(&output, "through zero");
    let button = |pressed| egui::Event::PointerButton {
        pos: key_pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
            events: vec![egui::Event::PointerMoved(key_pos), button(true)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, true, &mut edit);
            });
        },
    );
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
            events: vec![egui::Event::PointerMoved(key_pos), button(false)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, true, &mut edit);
            });
        },
    );
    match edit {
        Some(RackEdit::EffectStructural { uid, param, value }) => {
            assert_eq!(uid, 3);
            assert_eq!(param, daw_core::EffectParam::FlangerThroughZero as u16);
            assert_eq!(value, 1.0);
        }
        _ => panic!("clicking through zero must emit a structural edit"),
    }

    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks.clear();
    let mut track = Track::new(1, "Mod", TrackKind::Audio);
    track.racks.push(rack);
    track.device_chain = Some(daw_core::TrackDeviceChain {
        effects: vec![daw_core::TrackEffectRef::Rack(1)],
        ..Default::default()
    });
    studio.project.tracks.push(track);
    studio.selected_track = Some(1);
    studio
        .apply_rack_edit(
            1,
            1,
            RackEdit::EffectStructural {
                uid: 3,
                param: daw_core::EffectParam::FlangerThroughZero as u16,
                value: 1.0,
            },
        )
        .unwrap();
    assert!(studio.fx_rebuild_pending, "structural rack edit rebuilds");
    let effect = studio.project.tracks[0].racks[0]
        .audio_effect(3)
        .expect("rack flanger");
    assert!(effect.beat.flanger.through_zero);
    studio.compiled_graph_with_live(false).unwrap();
}

#[test]
fn disabled_rack_structural_key_does_not_emit_an_edit() {
    let ctx = eg_test_context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut rack = DeviceRack {
        uid: 1,
        kind: RackKind::Audio,
        selector: 0,
        chains: vec![RackChain::new(2)],
        macros: Default::default(),
    };
    let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
    flanger.uid = 3;
    rack.chains[0]
        .devices
        .push(RackDevice::Builtin(Box::new(flanger)));
    let chain = &rack.chains[0];
    let effect = chain.devices[0].builtin().unwrap();
    let mut edit = None;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, false, &mut edit);
            });
        },
    );
    let header = text_center(&output, "FLANGER");
    let press = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
            events: vec![egui::Event::PointerMoved(header), press(header, true)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, false, &mut edit);
            });
        },
    );
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
            events: vec![egui::Event::PointerMoved(header), press(header, false)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, false, &mut edit);
            });
        },
    );
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, false, &mut edit);
            });
        },
    );
    assert!(has_text(&output, "through zero"));
    let key = text_center(&output, "through zero");
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
            events: vec![egui::Event::PointerMoved(key), press(key, true)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, false, &mut edit);
            });
        },
    );
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0))),
            events: vec![egui::Event::PointerMoved(key), press(key, false)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, false, &mut edit);
            });
        },
    );
    assert!(
        edit.is_none(),
        "disabled structural key must not emit an edit"
    );
}

#[test]
fn disabled_rack_numeric_structural_knob_does_not_emit_an_edit() {
    let ctx = eg_test_context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut rack = DeviceRack {
        uid: 1,
        kind: RackKind::Audio,
        selector: 0,
        chains: vec![RackChain::new(2)],
        macros: Default::default(),
    };
    let mut gate = BuiltinEffect::new(BuiltinEffectKind::Gate);
    gate.uid = 3;
    gate.dynamics.gate_lookahead = 1.0;
    rack.chains[0]
        .devices
        .push(RackDevice::Builtin(Box::new(gate)));
    let effect = rack.chains[0].devices[0].builtin().unwrap();
    let mut edit = None;
    let screen_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(760.0, 520.0));
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen_rect),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, false, &mut edit);
            });
        },
    );
    let header = text_center(&output, "gate");
    let press = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen_rect),
            events: vec![egui::Event::PointerMoved(header), press(header, true)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, false, &mut edit);
            });
        },
    );
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen_rect),
            events: vec![egui::Event::PointerMoved(header), press(header, false)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, false, &mut edit);
            });
        },
    );
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen_rect),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, false, &mut edit);
            });
        },
    );
    assert!(has_text(&output, "lookahead"));
    let knob_pos = knob_center_above_label(&output, "lookahead");
    assert!(screen_rect.contains(knob_pos));
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen_rect),
            events: vec![egui::Event::PointerMoved(knob_pos)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, false, &mut edit);
            });
        },
    );
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen_rect),
            events: vec![
                egui::Event::PointerMoved(knob_pos),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: Vec2::new(0.0, 3.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rack_child_editor(ui, &rack, effect, false, &mut edit);
            });
        },
    );
    assert!(
        edit.is_none(),
        "disabled structural knob must not emit an edit"
    );
}

fn legacy_structural_rack(
    kind: BuiltinEffectKind,
    param: u16,
    nested: bool,
) -> (DeviceRack, u64, MacroMapping) {
    let mut outer = DeviceRack {
        uid: 10,
        kind: RackKind::Audio,
        selector: 0,
        chains: vec![RackChain::new(11)],
        macros: Default::default(),
    };
    let mut effect = BuiltinEffect::new(kind);
    effect.uid = if nested { 15 } else { 12 };
    let mapping = MacroMapping {
        target: MacroTarget::Native {
            uid: effect.uid,
            param,
        },
        min: 0.25,
        max: 0.75,
    };
    if nested {
        let mut inner = DeviceRack {
            uid: 13,
            kind: RackKind::Audio,
            selector: 0,
            chains: vec![RackChain::new(14)],
            macros: Default::default(),
        };
        inner.chains[0]
            .devices
            .push(RackDevice::Builtin(Box::new(effect)));
        inner.macros[0].value = 0.4;
        inner.macros[0].mappings.push(mapping);
        outer.chains[0]
            .devices
            .push(RackDevice::Rack(Box::new(inner)));
    } else {
        outer.chains[0]
            .devices
            .push(RackDevice::Builtin(Box::new(effect)));
        outer.macros[0].value = 0.4;
        outer.macros[0].mappings.push(mapping);
    }
    (outer, mapping.target.target_uid(), mapping)
}

trait MacroTargetUid {
    fn target_uid(self) -> u64;
}
impl MacroTargetUid for MacroTarget {
    fn target_uid(self) -> u64 {
        match self {
            MacroTarget::Native { uid, .. } | MacroTarget::Plugin { uid, .. } => uid,
        }
    }
}

fn assert_structural_edit_and_preserved_mapping(
    studio: &mut Studio,
    track_id: u64,
    rack_uid: u64,
    uid: u64,
    param: u16,
    value: f32,
    mapping: MacroMapping,
) {
    studio.fx_rebuild_pending = false;
    studio.dirty = false;
    studio
        .apply_rack_edit(
            track_id,
            rack_uid,
            RackEdit::EffectStructural { uid, param, value },
        )
        .expect("legacy inert structural mapping must not block a direct edit");
    assert!(
        studio.dirty,
        "direct structural edit marks the project dirty"
    );
    assert!(
        studio.fx_rebuild_pending,
        "direct structural edit requests a graph rebuild"
    );
    let track = studio
        .project
        .tracks
        .iter()
        .find(|track| track.id == track_id)
        .expect("edited track");
    let rack = track
        .racks
        .iter()
        .find(|rack| rack.uid == rack_uid)
        .expect("edited rack");
    let (mapping_owner, stored) = if rack.macros[0].mappings.is_empty() {
        let nested = rack
            .nested_racks()
            .next()
            .expect("nested rack with legacy mapping");
        (nested, &nested.macros[0].mappings[0])
    } else {
        (rack, &rack.macros[0].mappings[0])
    };
    assert_eq!(*stored, mapping, "legacy mapping must be preserved");
    assert_eq!(mapping_owner.macros[0].value, 0.4);
    let effect = rack.audio_effect(uid).expect("edited effect");
    match param {
        60 => assert!(
            (effect.dynamics.gate_lookahead - value).abs() < 1e-6,
            "Gate lookahead applies"
        ),
        90 => assert!(effect.beat.flanger.through_zero, "Through Zero applies"),
        other => panic!("unexpected structural param {other}"),
    }
    assert!(
        mapping_owner.macro_destinations(0).is_empty(),
        "legacy structural mapping remains inert in compiled destinations"
    );
}

#[test]
fn legacy_saved_project_structural_mapping_allows_direct_edit_and_rebuild() {
    for (kind, param, value, nested) in [
        (BuiltinEffectKind::Gate, 60_u16, 2.5_f32, false),
        (BuiltinEffectKind::Flanger, 90_u16, 1.0_f32, false),
        (BuiltinEffectKind::Gate, 60_u16, 3.0_f32, true),
    ] {
        let (rack, uid, mapping) = legacy_structural_rack(kind, param, nested);
        let mut project = Project::new("legacy structural", Tempo::default());
        let mut track = Track::new(1, "Audio", TrackKind::Audio);
        track.device_chain = Some(daw_core::TrackDeviceChain {
            effects: vec![daw_core::TrackEffectRef::Rack(10)],
            ..Default::default()
        });
        track.racks.push(rack);
        project.tracks.push(track);
        let saved = daw_core::project_to_json(&project, false).expect("legacy project saves");
        let loaded = load_project_bytes(&saved).expect("legacy project loads");
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = loaded.project;
        studio.selected_track = Some(1);
        assert_structural_edit_and_preserved_mapping(
            &mut studio,
            1,
            10,
            uid,
            param,
            value,
            mapping,
        );
    }
}

#[test]
fn legacy_rack_preset_structural_mapping_round_trip_allows_direct_edit_and_rebuild() {
    for (kind, param, value) in [
        (BuiltinEffectKind::Gate, 60_u16, 2.25_f32),
        (BuiltinEffectKind::Flanger, 90_u16, 1.0_f32),
    ] {
        let (rack, _, mapping) = legacy_structural_rack(kind, param, false);
        let preset = daw_core::preset::rack_preset(&rack, "legacy structural rack");
        let bytes = serde_json::to_vec(&preset).expect("rack preset serializes");
        let loaded: daw_core::DevicePreset =
            serde_json::from_slice(&bytes).expect("rack preset loads");
        assert_eq!(
            loaded.validate().unwrap(),
            daw_core::preset::PresetFamily::Rack(RackKind::Audio)
        );
        let mut project = Project::new("preset structural", Tempo::default());
        let mut track = Track::new(1, "Audio", TrackKind::Audio);
        track.device_chain = Some(daw_core::TrackDeviceChain::default());
        project.tracks.push(track);
        let rack_uid = project
            .insert_rack_preset(1, loaded.rack.as_ref().expect("rack payload"))
            .expect("legacy rack preset inserts");
        let saved = daw_core::project_to_json(&project, false).expect("project resaves");
        let reloaded = load_project_bytes(&saved).expect("resaved project loads");
        let inserted = &reloaded.project.tracks[0].racks[0];
        let remapped = inserted.macros[0].mappings[0];
        let uid = remapped.target.target_uid();
        assert_ne!(
            uid,
            mapping.target.target_uid(),
            "preset target is remapped"
        );
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = reloaded.project;
        studio.selected_track = Some(1);
        assert_structural_edit_and_preserved_mapping(
            &mut studio,
            1,
            rack_uid,
            uid,
            param,
            value,
            remapped,
        );
    }
}

#[test]
fn active_macro_mapping_still_owns_live_parameter_values() {
    let (rack, uid, _) = legacy_structural_rack(
        BuiltinEffectKind::Flanger,
        daw_core::EffectParam::FlangerDelay as u16,
        false,
    );
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks.clear();
    let mut track = Track::new(1, "Mapped", TrackKind::Audio);
    track.device_chain = Some(daw_core::TrackDeviceChain {
        effects: vec![daw_core::TrackEffectRef::Rack(10)],
        ..Default::default()
    });
    track.racks.push(rack);
    studio.project.tracks.push(track);
    studio.selected_track = Some(1);
    let before = studio.project.tracks[0].racks[0]
        .audio_effect(uid)
        .unwrap()
        .beat
        .flanger
        .delay_ms;
    let error = studio
        .apply_rack_edit(
            1,
            10,
            RackEdit::EffectValue {
                uid,
                param: daw_core::EffectParam::FlangerDelay as u16,
                value: 0.5,
            },
        )
        .expect_err("active macro mapping remains protected");
    assert_eq!(error, "the macro owns this parameter");
    assert_eq!(
        studio.project.tracks[0].racks[0]
            .audio_effect(uid)
            .unwrap()
            .beat
            .flanger
            .delay_ms,
        before
    );
}

#[test]
fn compact_rack_add_reaches_last_effect_on_second_chain() {
    for scale in [1.0, 2.0] {
        exercise_rack_menu(scale, true, false);
        exercise_rack_menu(scale, true, true);
        exercise_rack_menu(scale, false, false);
    }
}

fn exercise_rack_menu(scale: f32, enabled: bool, choose_plugin: bool) {
    let ctx = eg_test_context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut rack = DeviceRack {
        uid: 1,
        kind: RackKind::Audio,
        selector: 0,
        chains: vec![RackChain::new(2), RackChain::new(3)],
        macros: Default::default(),
    };
    rack.chains[1].name = "Second".into();
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0) / scale);
    let mut time = 0.0;
    let mut frame = |events| {
        time += 0.05;
        let mut edit = None;
        let mut input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(time),
            events,
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(scale);
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                edit = rack_editor(ui, &rack, enabled, |_| None);
            });
        });
        (output, edit)
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    let (mut output, _) = frame(vec![]);
    for label in [rack.chains[1].name.as_str(), "add effect"] {
        let pos = text_center(&output, label);
        frame(vec![egui::Event::PointerMoved(pos), click(pos, true)]);
        assert!(frame(vec![click(pos, false)]).1.is_none());
        output = frame(vec![]).0;
    }
    if !enabled {
        assert!(!has_text(&output, "plug-in…"));
        assert!(!has_text(&output, BuiltinEffectKind::Eq3.label()));
        return;
    }
    let pos = text_center(&output, BuiltinEffectKind::Eq3.label());
    frame(vec![
        egui::Event::PointerMoved(pos),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -800.0),
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    for _ in 0..10 {
        output = frame(vec![]).0;
    }
    let last = text_center(&output, BuiltinEffectKind::Tuner.label());
    assert!(screen.contains(last), "{last:?}");
    if choose_plugin {
        frame(vec![
            egui::Event::PointerMoved(last),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, 800.0),
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        for _ in 0..10 {
            output = frame(vec![]).0;
        }
        let first = text_center(&output, "plug-in…");
        assert!(screen.contains(first));
        frame(vec![egui::Event::PointerMoved(first), click(first, true)]);
        assert!(matches!(
            frame(vec![click(first, false)]).1,
            Some(RackEdit::ChoosePlugin {
                chain: 3,
                instrument: false
            })
        ));
        assert!(!has_text(&frame(vec![]).0, "plug-in…"));
        return;
    }
    frame(vec![egui::Event::PointerMoved(last), click(last, true)]);
    let action = frame(vec![click(last, false)]).1;
    assert!(matches!(
        action,
        Some(RackEdit::AddEffect {
            chain: 3,
            kind: BuiltinEffectKind::Tuner
        })
    ));

    let mut studio = Studio::with_sample_rate(48_000);
    studio.project = Project::new("Compact rack", Tempo::default());
    let mut track = Track::new(10, "Audio", TrackKind::Audio);
    track.device_chain = Some(daw_core::TrackDeviceChain {
        effects: vec![daw_core::TrackEffectRef::Rack(1)],
        ..Default::default()
    });
    track.racks.push(rack);
    studio.project.tracks.push(track);
    studio.history = ProjectHistory::new(&studio.project);
    let before = studio.project.clone();
    studio.apply_rack_edit(10, 1, action.unwrap()).unwrap();
    let selection = EditorSelection::default();
    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    assert_eq!(studio.history.undo_len(), 1);
    let after = studio.project.clone();
    let chains = &after.tracks[0].racks[0].chains;
    assert_eq!(chains[0], before.tracks[0].racks[0].chains[0]);
    assert_eq!(chains[1].devices.len(), 1);
    assert!(studio.fx_rebuild_pending && studio.dirty);
    studio
        .history
        .undo(&mut studio.project, selection.clone())
        .unwrap();
    assert_eq!(studio.project, before);
    studio.history.redo(&mut studio.project, selection).unwrap();
    assert_eq!(studio.project, after);
    let saved = daw_core::project_to_json(&after, false).unwrap();
    assert_eq!(load_project_bytes(&saved).unwrap().project, after);
}
