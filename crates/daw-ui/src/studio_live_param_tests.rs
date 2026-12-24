// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

fn studio_with_fx() -> (Studio, u64) {
    let mut studio = Studio::with_sample_rate(48_000);
    let track = studio
        .project
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Midi)
        .expect("demo project has a MIDI track")
        .id;
    studio.selected_track = Some(track);
    let project = studio.project.track_mut(track).unwrap();
    project
        .effects
        .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
    project
        .effects
        .push(BuiltinEffect::new(BuiltinEffectKind::VocalReverb));
    studio.compiled_graph().expect("graph compiles");
    (studio, track)
}

/// One knob step through the same path the device card uses.
fn turn(studio: &mut Studio, track: u64, effect: usize, edit: impl FnOnce(&mut BuiltinEffect)) {
    let before = effect_chain_structure(&studio.project.track_mut(track).unwrap().effects);
    edit(&mut studio.project.track_mut(track).unwrap().effects[effect]);
    studio.effect_chain_edited(track, &before);
}

fn bank(studio: &Studio, track: u64, effect: usize) -> Arc<daw_engine::EffectParams> {
    let uid = studio
        .project
        .tracks
        .iter()
        .find(|t| t.id == track)
        .unwrap()
        .effects[effect]
        .uid;
    Arc::clone(&studio.effect_params[&(track, uid)])
}

#[test]
fn a_knob_drag_never_recompiles_and_reaches_the_shared_bank() {
    let (mut studio, track) = studio_with_fx();
    let compiles = studio.graph_compiles;
    let reverb = bank(&studio, track, 1);
    // A 2 s drag at 60 frames per second.
    for step in 0..120 {
        turn(&mut studio, track, 1, |fx| fx.wet = step as f32 / 120.0);
        turn(&mut studio, track, 0, |fx| {
            fx.gains_db[1] = step as f32 * 0.1
        });
    }
    assert!(!studio.fx_rebuild_pending, "knobs are live");
    if studio.fx_rebuild_pending {
        studio.restart_for_edit();
    }
    assert_eq!(
        studio.graph_compiles, compiles,
        "no compile during the drag"
    );
    assert!(studio.dirty);
    assert_eq!(
        reverb.get(daw_core::EffectParam::Wet.index()),
        119.0 / 120.0
    );
    assert!((bank(&studio, track, 0).get(1) - 11.9).abs() < 1e-5);
    // Instrument and mixer knobs stay off the compile path too.
    studio.volume_changed(track);
    assert_eq!(studio.graph_compiles, compiles);
}

#[test]
fn beat_device_knobs_never_recompile_and_reach_the_bank() {
    let (mut studio, track) = studio_with_fx();
    let fx = &mut studio.project.track_mut(track).unwrap().effects;
    for kind in [
        BuiltinEffectKind::Delay,
        BuiltinEffectKind::Filter,
        BuiltinEffectKind::Saturator,
        BuiltinEffectKind::Limiter,
        BuiltinEffectKind::Bitcrusher,
    ] {
        fx.push(BuiltinEffect::new(kind));
    }
    studio.compiled_graph().expect("graph compiles");
    let compiles = studio.graph_compiles;
    for step in 0..60 {
        let t = step as f32 / 60.0;
        turn(&mut studio, track, 2, |fx| {
            fx.beat.delay_sync = daw_core::DelaySync::ALL[step % 11];
            fx.beat.feedback = 0.9 * t;
        });
        turn(&mut studio, track, 3, |fx| {
            fx.beat.cutoff_hz = 100.0 + 10_000.0 * t;
            fx.beat.filter_mode = daw_core::FilterMode::ALL[step % 4];
        });
        turn(&mut studio, track, 4, |fx| {
            fx.beat.sat_curve = daw_core::SatCurve::Hard
        });
        turn(&mut studio, track, 5, |fx| fx.beat.ceiling_db = -6.0 * t);
        turn(&mut studio, track, 6, |fx| fx.beat.bits = 1.0 + 15.0 * t);
    }
    assert!(!studio.fx_rebuild_pending, "beat device knobs are live");
    assert_eq!(
        studio.graph_compiles, compiles,
        "no compile during the drag"
    );
    use daw_core::EffectParam as P;
    assert_eq!(
        bank(&studio, track, 2).get(P::DelaySync.index()),
        (59 % 11) as f32
    );
    assert_eq!(
        bank(&studio, track, 3).get(P::FilterMode.index()),
        (59 % 4) as f32
    );
    assert_eq!(bank(&studio, track, 4).get(P::SatCurve.index()), 1.0);
    assert!((bank(&studio, track, 5).get(P::Ceiling.index()) + 5.9).abs() < 1e-5);
    assert!((bank(&studio, track, 6).get(P::Bits.index()) - 15.75).abs() < 1e-5);
}

#[test]
fn modulation_knobs_are_live_and_through_zero_rebuilds_with_reported_latency() {
    let (mut studio, track) = studio_with_fx();
    let fx = &mut studio.project.track_mut(track).unwrap().effects;
    for kind in [
        BuiltinEffectKind::Flanger,
        BuiltinEffectKind::Phaser,
        BuiltinEffectKind::AutoPan,
    ] {
        fx.push(BuiltinEffect::new(kind));
    }
    studio.compiled_graph().expect("graph compiles");
    let compiles = studio.graph_compiles;
    for step in 0..60 {
        let t = step as f32 / 60.0;
        turn(&mut studio, track, 2, |fx| {
            fx.beat.flanger.delay_ms = 0.1 + 9.9 * t;
            fx.beat.flanger.feedback = 1.9 * t - 0.95;
            fx.beat.flanger.sync = daw_core::LfoSync::ALL[step % 8];
        });
        turn(&mut studio, track, 3, |fx| {
            fx.beat.phaser.stages = 2 + (step % 11) as u8;
            fx.beat.phaser.centre_hz = 100.0 + 7_900.0 * t;
        });
        turn(&mut studio, track, 4, |fx| {
            fx.beat.auto_pan.shape = daw_core::ModShape::ALL[step % 4];
            fx.beat.auto_pan.mode = daw_core::AutoPanMode::ALL[step % 2];
            fx.beat.auto_pan.depth = t;
        });
    }
    assert!(!studio.fx_rebuild_pending, "modulation knobs are live");
    assert_eq!(
        studio.graph_compiles, compiles,
        "no compile during the drag"
    );
    use daw_core::EffectParam as P;
    assert!((bank(&studio, track, 2).get(P::FlangerDelay.index()) - 9.835).abs() < 1e-4);
    assert_eq!(
        bank(&studio, track, 3).get(P::PhaserStages.index()),
        (2 + 59 % 11) as f32
    );
    assert_eq!(
        bank(&studio, track, 4).get(P::ModShape.index()),
        (59 % 4) as f32
    );
    assert_eq!(bank(&studio, track, 4).get(P::AutoPanMode.index()), 1.0);

    let latency = |studio: &mut Studio| {
        studio
            .compiled_graph_with_live(true)
            .unwrap()
            .node_output_latency(MASTER_ID)
    };
    let before = latency(&mut studio).unwrap_or(0);
    turn(&mut studio, track, 2, |fx| {
        fx.beat.flanger.through_zero = true
    });
    assert!(
        studio.fx_rebuild_pending,
        "through-zero changes latency: structural"
    );
    let reference = daw_engine::beat_effects::flanger_reference_frames(48_000) as u64;
    assert_eq!(latency(&mut studio).unwrap_or(0), before + reference);
    studio.fx_rebuild_pending = false;
    turn(&mut studio, track, 2, |fx| {
        fx.beat.flanger.through_zero = false
    });
    assert!(studio.fx_rebuild_pending);
    assert_eq!(latency(&mut studio).unwrap_or(0), before);
}

#[test]
fn modulation_knob_undo_and_redo_restore_project_and_live_banks() {
    use daw_core::EffectParam as P;
    let (mut studio, track) = studio_with_fx();
    let fx = &mut studio.project.track_mut(track).unwrap().effects;
    for kind in [
        BuiltinEffectKind::Flanger,
        BuiltinEffectKind::Phaser,
        BuiltinEffectKind::AutoPan,
    ] {
        fx.push(BuiltinEffect::new(kind));
    }
    studio.compiled_graph().expect("graph compiles");
    let flanger = bank(&studio, track, 2);
    let phaser = bank(&studio, track, 3);
    let pan = bank(&studio, track, 4);
    let original = (
        flanger.get(P::FlangerDelay.index()),
        flanger.get(P::FlangerFeedback.index()),
        phaser.get(P::PhaserStages.index()),
        phaser.get(P::PhaserCentre.index()),
        phaser.get(P::PhaserStereo.index()),
        pan.get(P::ModShape.index()),
        pan.get(P::AutoPanMode.index()),
        pan.get(P::LfoDepth.index()),
    );
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    for step in 1..=3 {
        let t = step as f32 / 3.0;
        turn(&mut studio, track, 2, |fx| {
            fx.beat.flanger.delay_ms = 1.0 + 7.0 * t;
            fx.beat.flanger.feedback = -0.8 * t;
            fx.beat.flanger.sync = daw_core::LfoSync::L8;
        });
        turn(&mut studio, track, 3, |fx| {
            fx.beat.phaser.stages = 2 + step as u8 * 3;
            fx.beat.phaser.centre_hz = 500.0 + 3_000.0 * t;
            fx.beat.phaser.stereo_deg = 45.0 * step as f32;
        });
        turn(&mut studio, track, 4, |fx| {
            fx.beat.auto_pan.shape = daw_core::ModShape::ALL[step % 4];
            fx.beat.auto_pan.mode = daw_core::AutoPanMode::Tremolo;
            fx.beat.auto_pan.depth = t;
        });
        studio
            .history
            .observe(&mut studio.project, selection.clone(), true);
    }
    studio
        .history
        .observe(&mut studio.project, selection, false);
    assert_ne!(flanger.get(P::FlangerDelay.index()), original.0);
    assert_eq!(pan.get(P::ModShape.index()), 3.0);
    let compiles = studio.graph_compiles;
    studio.history_step(false);
    assert_eq!(
        (
            flanger.get(P::FlangerDelay.index()),
            flanger.get(P::FlangerFeedback.index()),
            phaser.get(P::PhaserStages.index()),
            phaser.get(P::PhaserCentre.index()),
            phaser.get(P::PhaserStereo.index()),
            pan.get(P::ModShape.index()),
            pan.get(P::AutoPanMode.index()),
            pan.get(P::LfoDepth.index()),
        ),
        original,
        "undo restores both the project and the running banks"
    );
    assert_eq!(studio.graph_compiles, compiles, "knob undo stays live");
    studio.history_step(true);
    assert_eq!(pan.get(P::ModShape.index()), 3.0);
    assert_eq!(pan.get(P::AutoPanMode.index()), 0.0);
    assert_eq!(studio.graph_compiles, compiles, "knob redo stays live");
}

#[test]
fn through_zero_structural_undo_and_redo_restore_reported_latency() {
    let (mut studio, track) = studio_with_fx();
    let fx = &mut studio.project.track_mut(track).unwrap().effects;
    fx.push(BuiltinEffect::new(BuiltinEffectKind::Flanger));
    studio.compiled_graph().expect("graph compiles");
    let reference = daw_engine::beat_effects::flanger_reference_frames(48_000) as u64;
    let latency = |studio: &mut Studio| {
        studio
            .compiled_graph_with_live(true)
            .unwrap()
            .node_output_latency(MASTER_ID)
    };
    assert_eq!(latency(&mut studio), Some(0));
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    turn(&mut studio, track, 2, |fx| {
        fx.beat.flanger.through_zero = true
    });
    studio
        .history
        .observe(&mut studio.project, selection.clone(), true);
    studio
        .history
        .observe(&mut studio.project, selection, false);
    let through_zero = |studio: &Studio| {
        studio
            .project
            .tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .unwrap()
            .effects[2]
            .beat
            .flanger
            .through_zero
    };
    assert!(through_zero(&studio));
    assert!(studio.fx_rebuild_pending);
    assert_eq!(latency(&mut studio), Some(reference));
    studio.history_step(false);
    assert!(!through_zero(&studio));
    assert_eq!(latency(&mut studio), Some(0));
    studio.history_step(true);
    assert!(through_zero(&studio));
    assert_eq!(latency(&mut studio), Some(reference));
}

#[test]
fn structural_edits_still_rebuild() {
    let (mut studio, track) = studio_with_fx();
    turn(&mut studio, track, 0, |fx| fx.enabled = false);
    assert!(studio.fx_rebuild_pending, "bypass is structural");
    studio.fx_rebuild_pending = false;
    turn(&mut studio, track, 0, |fx| {
        fx.kind = BuiltinEffectKind::Eq8;
    });
    assert!(studio.fx_rebuild_pending, "kind is structural");
    let compiles = studio.graph_compiles;
    studio.compiled_graph().unwrap();
    assert_eq!(studio.graph_compiles, compiles + 1);
}

#[test]
fn undo_of_a_knob_gesture_restores_the_value_and_the_dsp_bank() {
    let (mut studio, track) = studio_with_fx();
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection.clone(), false);
    let reverb = bank(&studio, track, 1);
    let original = reverb.get(daw_core::EffectParam::Wet.index());
    for step in 1..=10 {
        turn(&mut studio, track, 1, |fx| {
            fx.wet = 0.5 + step as f32 * 0.04
        });
        studio
            .history
            .observe(&mut studio.project, selection.clone(), true);
    }
    studio
        .history
        .observe(&mut studio.project, selection, false);
    assert_eq!(reverb.get(daw_core::EffectParam::Wet.index()), 0.9);
    let compiles = studio.graph_compiles;
    studio.history_step(false);
    let wet = studio.project.track_mut(track).unwrap().effects[1].wet;
    assert_eq!(wet, original, "the gesture is one undo step");
    assert_eq!(reverb.get(daw_core::EffectParam::Wet.index()), original);
    assert_eq!(
        studio.graph_compiles, compiles,
        "undo of a knob is live too"
    );
    studio.history_step(true);
    assert_eq!(reverb.get(daw_core::EffectParam::Wet.index()), 0.9);
}

#[test]
fn every_compile_shares_one_bank_per_effect_and_prunes_removed_ones() {
    let (mut studio, track) = studio_with_fx();
    let first = bank(&studio, track, 0);
    studio.compiled_graph().unwrap();
    assert!(
        Arc::ptr_eq(&first, &bank(&studio, track, 0)),
        "stable across rebuilds"
    );
    studio.project.track_mut(track).unwrap().effects.remove(0);
    studio.compiled_graph().unwrap();
    assert_eq!(studio.effect_params.len(), 1);
    // Exports get private banks.
    let before = studio.effect_params.len();
    let _ = studio.compiled_graph_with_live(false);
    assert_eq!(studio.effect_params.len(), before);
}
