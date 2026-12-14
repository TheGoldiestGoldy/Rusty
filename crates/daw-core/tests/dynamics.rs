// SPDX-License-Identifier: GPL-3.0-or-later
use daw_core::{BuiltinEffect, BuiltinEffectKind::*, SidechainConfig, preset::*};

#[test]
fn dynamics_save_and_preset_round_trip() {
    let old = BuiltinEffect::new(Compressor);
    assert!(!serde_json::to_string(&old).unwrap().contains("dynamics"));
    for kind in [Gate, Transient, Glue, Multiband, DeEss] {
        let mut fx = BuiltinEffect::new(kind);
        if kind == Gate {
            fx.sidechain = Some(SidechainConfig::new(42));
        }
        let mut target = fx.clone();
        for info in daw_core::params::effect_param_infos(kind) {
            let v = if info.default == info.max {
                info.min
            } else {
                info.max
            };
            assert!(fx.set_param_value(info.index, v));
            assert_eq!(fx.param_values()[info.index as usize], v);
        }
        fx.enabled = false;
        let json = serde_json::to_string(&fx).unwrap();
        assert_eq!(serde_json::from_str::<BuiltinEffect>(&json).unwrap(), fx);
        apply_effect_preset(&mut target, &effect_preset(&fx, "test")).unwrap();
        assert_eq!(target.param_values(), fx.param_values());
        assert!(target.enabled);
    }
}

#[test]
fn dynamics_rack_recall_remaps_ids_and_preserves_saved_controls() {
    use daw_core::{
        Project, Tempo, Track, TrackEffectRef, TrackKind, load_project_bytes, project_to_json,
    };
    let mut project = Project::new("Native dynamics", Tempo::default());
    let mut track = Track::new(1, "Bus", TrackKind::Audio);
    track.effects = [Gate, Transient, Glue, Multiband, DeEss]
        .map(BuiltinEffect::new)
        .to_vec();
    track.effects[0].dynamics.gate_lookahead = 4.;
    track.effects[1].dynamics.transient_attack = 0.4;
    track.effects[2].dynamics.glue_clip = 1.;
    track.effects[3].dynamics.mb_mid_gain = 2.;
    track.effects[4].dynamics.de_ess_listen = true;
    let selected = track
        .effects
        .iter()
        .map(|fx| TrackEffectRef::Builtin(fx.uid))
        .collect::<Vec<_>>();
    project.tracks.push(track);
    project.group_effects(1, &selected).unwrap();
    let preset = rack_preset(&project.tracks[0].racks[0], "Bus");
    project
        .insert_rack_preset(1, preset.rack.as_ref().unwrap())
        .unwrap();
    let encoded = project_to_json(&project, true).unwrap();
    let restored = load_project_bytes(&encoded).unwrap().project;
    assert_eq!(restored, project);
    let controls = |i: usize| {
        let mut settings = Vec::new();
        restored.tracks[0].racks[i]
            .visit_audio_effects(&mut |fx| settings.push((fx.kind, fx.param_values())));
        settings
    };
    assert_eq!(controls(0).len(), 5);
    assert_eq!(controls(0), controls(1));
}
