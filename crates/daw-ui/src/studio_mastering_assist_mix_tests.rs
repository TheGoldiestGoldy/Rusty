// SPDX-License-Identifier: GPL-3.0-or-later

use super::assist_chain_tests::{audible, chain, ready};
use super::assist_state_tests::scan_audible;
use super::*;

#[test]
fn mix_mf01_assist_insert_matches_direct_apply_recipe() {
    let chain = chain();
    let start = Studio::with_sample_rate(48_000).project.clone();
    let first_new = start.master.effects.len();
    let mut inserted = start.clone();
    let applied = insert_assist_recipe(&mut inserted, chain.recipe, &chain.values).expect("insert");
    let mut direct = start.clone();
    let expected = daw_core::apply_recipe(&mut direct, RecipeTarget::Master, chain.recipe, false)
        .expect("direct apply");
    assert_eq!(applied.plan, expected.plan);
    // Each apply mints new device UIDs: check them, then align only those.
    let ids: Vec<_> = inserted.master.effects[first_new..]
        .iter()
        .map(|effect| effect.uid)
        .collect();
    assert!(!ids.is_empty());
    assert_eq!(ids, applied.module_ids);
    assert_eq!(ids.len(), expected.module_ids.len());
    for (index, id) in ids.iter().enumerate() {
        assert!(!ids[..index].contains(id));
    }
    let modules = &mut direct.master.effects[first_new..];
    for (control, value) in chain.values.iter().enumerate() {
        daw_core::apply_recipe_control(modules, chain.recipe, control, *value);
    }
    for (module, id) in modules.iter_mut().zip(&ids) {
        module.uid = *id;
    }
    assert_eq!(
        serde_json::to_vec(&inserted).expect("serialize"),
        serde_json::to_vec(&direct).expect("serialize")
    );

    let mut refused = start.clone();
    assert!(insert_assist_recipe(&mut refused, chain.recipe, &[f32::NAN]).is_err());
    assert_eq!(
        serde_json::to_vec(&refused).expect("serialize"),
        serde_json::to_vec(&start).expect("serialize")
    );
}

#[test]
fn mix_mf01_assist_insert_refuses_stale_key() {
    use daw_core::mix_plan::{ScanKey, Scope};
    let chain = chain();
    let start = Studio::with_sample_rate(48_000).project.clone();
    let before = serde_json::to_vec(&start).expect("serialize");
    let key = |content, region, sample_rate| {
        let scope = Scope::new(RecipeTarget::Master, region).expect("scope");
        ScanKey::new(scope, content, sample_rate).expect("valid scan")
    };
    for current in [
        key(8, None, 48_000),
        key(7, Some((0, 9_600)), 48_000),
        key(7, None, 44_100),
    ] {
        let mut project = start.clone();
        let refused = insert_scanned_recipe(
            &mut project,
            chain.recipe,
            &chain.values,
            Some((key(7, None, 48_000), current)),
        );
        assert_eq!(refused.err().as_deref(), Some(ASSIST_STALE));
        assert_eq!(serde_json::to_vec(&project).expect("serialize"), before);
    }

    let mut project = start.clone();
    insert_scanned_recipe(
        &mut project,
        chain.recipe,
        &chain.values,
        Some((key(7, None, 48_000), key(7, None, 48_000))),
    )
    .expect("matching keys");
    assert_ne!(serde_json::to_vec(&project).expect("serialize"), before);
}

#[test]
fn mix_mf01_refused_reapply_leaves_one_undo_to_the_original() {
    let mut studio = Studio::with_sample_rate(48_000);
    ready(&mut studio);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    assert!(studio.apply_mastering_assist_chain(&chain()));
    let applied = serde_json::to_vec(&studio.project).expect("serialize");
    assert_ne!(applied, before);
    // Commit the successful first edit before measuring the refused second one.
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    assert_eq!(studio.history.undo_len(), 1);
    // Start clean so a refusal that marks the project dirty is detectable.
    studio.dirty = false;
    let dirty = studio.dirty;
    let revision = studio.history.revision();
    assert!(!studio.apply_mastering_assist_chain(&chain()));
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        applied
    );
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    assert_eq!(studio.dirty, dirty);
    assert_eq!(studio.history.undo_len(), 1);
    assert_eq!(studio.history.revision(), revision);
    studio.history_step(false);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}
#[test]
fn mix_mf01_manual_apply_matches_direct_apply_recipe() {
    let mut studio = Studio::with_sample_rate(48_000);
    let (recipe, target) = (chain().recipe, daw_core::RecipeTarget::Master);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let mut direct = studio.project.clone();
    let expected = daw_core::apply_recipe(&mut direct, target, recipe, false).expect("direct");
    assert!(studio.apply_recipe_now(recipe, target, false));
    let first_new = direct.master.effects.len() - expected.module_ids.len();
    let made = studio.project.master.effects[first_new..].iter();
    for (module, made) in direct.master.effects[first_new..].iter_mut().zip(made) {
        module.uid = made.uid;
    }
    let manual = serde_json::to_vec(&studio.project).expect("serialize");
    assert_eq!(manual, serde_json::to_vec(&direct).expect("serialize"));
    studio.history_step(false);
    let undone = serde_json::to_vec(&studio.project).expect("serialize");
    assert_eq!(undone, before);
}
#[test]
fn mix_mf01_undo_makes_verified_result_stale() {
    let mut studio = Studio::with_sample_rate(48_000);
    ready(&mut studio);
    assert!(studio.apply_mastering_assist_chain(&chain()));
    // Verify again on the applied project, so only the undo can make it stale.
    ready(&mut studio);
    let fp = studio.mastering_assist_fingerprint(None, 48_000);
    studio.history_step(false);
    assert_ne!(studio.mastering_assist_fingerprint(None, 48_000), fp);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    assert!(!studio.apply_mastering_assist_chain(&chain()));
    let after = serde_json::to_vec(&studio.project).expect("serialize");
    assert_eq!(after, before);
    assert_eq!(studio.history.revision(), revision);
}
#[test]
fn mix_mf01_native_save_reopen_preserves_applied_project() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let directory = std::path::PathBuf::from("target").join(format!("rusty-mix-mf01-save-{nanos}"));
    std::fs::create_dir_all(&directory).expect("create directory");
    let path = directory.join("Song.rusty");
    let mut studio = Studio::with_sample_rate(48_000);
    ready(&mut studio);
    let before = serde_json::to_value(&studio.project.master.effects).expect("serialize");
    assert!(studio.apply_mastering_assist_chain(&chain()));
    let applied = serde_json::to_value(&studio.project.master.effects).expect("serialize");
    assert_ne!(applied, before);
    // The same entry the save command uses, so its guards are covered too.
    studio.save_project_to(path.clone(), None);
    studio.wait_for_save();
    assert!(studio.error.is_none(), "{:?}", studio.error);
    let bytes = std::fs::read(&path).expect("read saved project");
    let _ = std::fs::remove_dir_all(&directory);
    let reopened = daw_core::load_project_bytes(&bytes).expect("reopen");
    assert_eq!(
        serde_json::to_value(&reopened.project).expect("serialize"),
        serde_json::to_value(&studio.project).expect("serialize")
    );
    assert_eq!(
        serde_json::to_value(&reopened.project.master.effects).expect("serialize"),
        applied
    );
}
#[test]
fn mix_mf01_superseded_scan_result_is_refused_without_change() {
    let mut studio = Studio::with_sample_rate(48_000);
    let fp = studio.mastering_assist_fingerprint(None, 48_000);
    let (old_generation, _) = studio.mastering.assist.begin(fp);
    let (new_generation, _) = studio.mastering.assist.begin(fp);
    assert_ne!(new_generation, old_generation);
    studio.mastering.assist.input = (None, 48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    assert!(
        !studio
            .mastering
            .assist
            .accept(old_generation, fp, audible())
    );
    assert!(!studio.apply_mastering_assist_chain(&chain()));
    let after = serde_json::to_vec(&studio.project).expect("serialize");
    assert_eq!(after, before);
    assert_eq!(studio.history.revision(), revision);
}
#[test]
fn mix_mf01_reference_stays_out_of_the_project_and_its_undo() {
    let mut studio = Studio::with_sample_rate(48_000);
    scan_audible(&mut studio);
    let measured = studio
        .mastering
        .assist
        .result
        .as_ref()
        .map(|(_, measured)| measured.clone())
        .expect("scan result");
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    let dirty = studio.dirty;
    studio.set_mastering_assist_reference(measured);
    assert!(studio.mastering.assist.reference.is_some());
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(studio.dirty, dirty);
    ready(&mut studio);
    assert!(studio.apply_mastering_assist_chain(&chain()));
    studio.history_step(false);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
    assert!(studio.mastering.assist.reference.is_some());
}
#[test]
fn mix_mf01_unverified_result_is_refused_without_change() {
    let mut studio = Studio::with_sample_rate(48_000);
    let fp = studio.mastering_assist_fingerprint(None, 48_000);
    let (generation, _) = studio.mastering.assist.begin(fp);
    studio.mastering.assist.input = (None, 48_000);
    assert!(studio.mastering.assist.accept(generation, fp, audible()));
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    assert!(!studio.apply_mastering_assist_chain(&chain()));
    let after = serde_json::to_vec(&studio.project).expect("serialize");
    assert_eq!(after, before);
    assert_eq!(studio.history.revision(), revision);
}
#[test]
fn mix_mf01_direct_edit_makes_result_stale_until_rescan() {
    let mut studio = Studio::with_sample_rate(48_000);
    ready(&mut studio);
    let revision_before_apply = studio.history.revision();
    assert!(studio.apply_mastering_assist_chain(&chain()));
    // Record the apply first. Otherwise clearing the effects only restores
    // the last recorded snapshot, and history sees no edit.
    studio
        .history
        .observe(&mut studio.project, Default::default(), false);
    assert_ne!(studio.history.revision(), revision_before_apply);
    // Verified before the edit, so the refusal below is due to staleness.
    ready(&mut studio);
    let scanned = studio.mastering_assist_fingerprint(None, 48_000);
    let revision_before_edit = studio.history.revision();
    studio.project.master.effects.clear();
    studio
        .history
        .observe(&mut studio.project, Default::default(), false);
    assert_ne!(studio.history.revision(), revision_before_edit);
    assert_ne!(studio.mastering_assist_fingerprint(None, 48_000), scanned);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    assert!(!studio.apply_mastering_assist_chain(&chain()));
    let after = serde_json::to_vec(&studio.project).expect("serialize");
    assert_eq!(after, before);
    assert_eq!(studio.history.revision(), revision);
    ready(&mut studio);
    assert!(studio.apply_mastering_assist_chain(&chain()));
}

#[test]
fn mix_mf01_unobserved_edit_refuses_stale_apply() {
    let mut studio = Studio::with_sample_rate(48_000);
    ready(&mut studio);
    assert!(studio.apply_mastering_assist_chain(&chain()));
    // A real scan starts from a history that matches the project.
    studio
        .history
        .observe(&mut studio.project, Default::default(), false);
    ready(&mut studio);
    assert!(!studio.project.master.effects.is_empty());
    // An edit that history has not observed yet.
    studio.project.master.effects.clear();
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    assert!(!studio.apply_mastering_assist_chain(&chain()));
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
    assert!(studio.status.contains("stale"), "{}", studio.status);
    // Control: a scan of the edited project, with no later edit, applies.
    studio
        .history
        .observe(&mut studio.project, Default::default(), false);
    ready(&mut studio);
    assert!(studio.apply_mastering_assist_chain(&chain()));
}

#[test]
fn mix_mf01_take_refusal_ignores_pending_edit() {
    let mut studio = Studio::with_sample_rate(48_000);
    ready(&mut studio);
    assert!(studio.apply_mastering_assist_chain(&chain()));
    studio
        .history
        .observe(&mut studio.project, Default::default(), false);
    ready(&mut studio);
    // An edit history has not observed yet, then a take starts.
    studio.project.master.effects.clear();
    studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
    let reason = studio.insert_lock_reason().expect("a take locks inserts");
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    // Start clean so a refusal that marks the project dirty is detectable.
    studio.dirty = false;
    let state = (
        studio.dirty,
        studio.history.undo_len(),
        studio.history.revision(),
    );
    assert!(!studio.apply_mastering_assist_chain(&chain()));
    assert_eq!(studio.status, reason);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
    assert_eq!(
        (
            studio.dirty,
            studio.history.undo_len(),
            studio.history.revision(),
        ),
        state
    );
}

#[test]
fn mix_mf01_engine_rate_change_refuses_stale_apply() {
    let mut studio = Studio::with_sample_rate(48_000);
    ready(&mut studio);
    // The engine reopens at another rate after the scan was verified.
    studio.sample_rate = 44_100;
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let state = (
        studio.dirty,
        studio.history.undo_len(),
        studio.history.revision(),
    );
    assert!(!studio.apply_mastering_assist_chain(&chain()));
    assert!(studio.status.contains("stale"), "{}", studio.status);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
    assert_eq!(
        (
            studio.dirty,
            studio.history.undo_len(),
            studio.history.revision(),
        ),
        state
    );
    // Control: at the scanned rate the same chain applies.
    studio.sample_rate = 48_000;
    ready(&mut studio);
    assert!(studio.apply_mastering_assist_chain(&chain()));
}

#[test]
fn mix_mf01_scan_start_shows_history_an_unobserved_edit_first() {
    let mut studio = Studio::with_sample_rate(48_000);
    ready(&mut studio);
    assert!(studio.apply_mastering_assist_chain(&chain()));
    studio
        .history
        .observe(&mut studio.project, Default::default(), false);
    assert!(studio.project.master.effects.len() >= 2);
    // An edit that history has not observed when the scan starts.
    studio.project.master.effects.pop();
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    let job = studio.mastering.assist.job.as_ref().expect("scan job");
    let scanned = job.fingerprint;
    let cancel = std::sync::Arc::clone(&job.cancel);
    // The next frame's history pass must not turn that edit into a newer one.
    studio
        .history
        .observe(&mut studio.project, Default::default(), false);
    let current = studio.mastering_assist_fingerprint(None, 48_000);
    assert_eq!(current, scanned);
    studio.mastering.assist.observe(current);
    assert!(studio.mastering.assist.job.is_some());
    // Control: an edit made after the scan started makes it stale.
    studio.project.master.effects.clear();
    studio
        .history
        .observe(&mut studio.project, Default::default(), false);
    let later = studio.mastering_assist_fingerprint(None, 48_000);
    assert_ne!(later, scanned);
    studio.mastering.assist.observe(later);
    assert!(studio.mastering.assist.job.is_none());
    assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
}

#[test]
fn mix_mf01_reordered_master_makes_result_stale() {
    let mut studio = Studio::with_sample_rate(48_000);
    ready(&mut studio);
    assert!(studio.apply_mastering_assist_chain(&chain()));
    studio
        .history
        .observe(&mut studio.project, Default::default(), false);
    assert!(studio.project.master.effects.len() >= 2);
    ready(&mut studio);
    let scanned = studio.mastering_assist_fingerprint(None, 48_000);
    studio.project.master.effects.swap(0, 1);
    studio
        .history
        .observe(&mut studio.project, Default::default(), false);
    assert_ne!(studio.mastering_assist_fingerprint(None, 48_000), scanned);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    // Start clean so a refusal that marks the project dirty is detectable.
    studio.dirty = false;
    let state = (
        studio.dirty,
        studio.history.undo_len(),
        studio.history.revision(),
    );
    assert!(!studio.apply_mastering_assist_chain(&chain()));
    assert!(studio.status.contains("stale"), "{}", studio.status);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
    assert_eq!(
        (
            studio.dirty,
            studio.history.undo_len(),
            studio.history.revision(),
        ),
        state
    );
}

#[test]
fn mix_mf01_full_master_refuses_assisted_apply() {
    let mut probe = Studio::with_sample_rate(48_000);
    ready(&mut probe);
    assert!(probe.apply_mastering_assist_chain(&chain()));
    let filler = probe.project.master.effects[0].clone();
    let recipe = chain().recipe;
    let fits = |studio: &Studio| {
        daw_core::mix_plan::plan(
            &studio.project,
            daw_core::RecipeTarget::Master,
            recipe,
            false,
        )
        .is_ok()
    };
    let mut studio = Studio::with_sample_rate(48_000);
    assert!(fits(&studio));
    for uid in (10_000..).take(1024) {
        if !fits(&studio) {
            break;
        }
        let mut effect = filler.clone();
        effect.uid = uid;
        studio.project.master.effects.push(effect);
    }
    assert!(matches!(
        daw_core::mix_plan::plan(
            &studio.project,
            daw_core::RecipeTarget::Master,
            recipe,
            false,
        ),
        Err(daw_core::mix_plan::Refusal::Planner(_))
    ));
    // History sees the full master before the scan, so the result is not stale.
    studio.history.sync(&mut studio.project);
    ready(&mut studio);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let dirty = studio.dirty;
    let undo_len = studio.history.undo_len();
    let revision = studio.history.revision();
    assert!(!studio.apply_mastering_assist_chain(&chain()));
    assert!(
        studio
            .status
            .ends_with("; nothing was applied and the analysis is kept")
    );
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
    assert_eq!(studio.dirty, dirty);
    assert_eq!(studio.history.undo_len(), undo_len);
    assert_eq!(studio.history.revision(), revision);
    assert!(studio.mastering.assist.result.is_some());
    // Control: with one filler fewer the same settings apply.
    studio.project.master.effects.pop();
    studio.history.sync(&mut studio.project);
    ready(&mut studio);
    assert!(studio.apply_mastering_assist_chain(&chain()));
}

#[test]
fn mix_mf01_take_refuses_assisted_apply() {
    let mut studio = Studio::with_sample_rate(48_000);
    ready(&mut studio);
    studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    assert!(!studio.dirty);
    let steps = studio.history.undo_len();
    assert!(!studio.apply_mastering_assist_chain(&chain()));
    assert!(!studio.dirty);
    assert_eq!(studio.history.undo_len(), steps);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
    assert_eq!(studio.history.revision(), revision);
    assert!(
        studio
            .insert_lock_reason()
            .is_some_and(|reason| studio.status == reason)
    );
    assert!(studio.mastering.assist.result.is_some());
    // The same scan applies once the take ends, so the take caused the refusal.
    studio.midi_take = None;
    assert!(studio.apply_mastering_assist_chain(&chain()));
}

#[test]
fn mix_mf01_refused_apply_keeps_export_identical() {
    let export = |studio: &mut Studio| {
        let schedule = studio.compiled_arrangement_schedule();
        let mut compiled = studio.compiled_plugin_export_graph().expect("export graph");
        compiled
            .graph
            .set_sequencer(daw_engine::ArrangementSequencer::new(&schedule));
        let mut pcm = Vec::new();
        daw_engine::render_offline(compiled.graph, 24_000, &[], |chunk| {
            pcm.extend_from_slice(chunk);
            Ok::<(), String>(())
        })
        .expect("render");
        pcm
    };
    let mut studio = Studio::with_sample_rate(48_000);
    let keys = 77;
    studio.project.tracks = vec![daw_core::Track::new(
        keys,
        "keys",
        daw_core::TrackKind::Midi,
    )];
    studio.selected_track = Some(keys);
    studio.assign_native_device(BuiltinKind::Tines, 3);
    assert!(
        studio.create_midi_clip_span(keys, 0, daw_core::PPQ * 4),
        "{:?}",
        studio.error
    );
    let clip = &mut studio.project.track_mut(keys).expect("track").clips[0];
    let daw_core::ClipKind::Midi(midi) = &mut clip.kind else {
        unreachable!()
    };
    midi.notes = vec![daw_core::MidiNote {
        expression: None,
        step: Default::default(),
        pitch: 60,
        start: daw_core::MusicalTime::from_ticks(0),
        duration: daw_core::MusicalTime::from_ticks(daw_core::PPQ),
        velocity: 100,
        muted: false,
    }];
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    let dry = export(&mut studio);
    assert!(dry.iter().any(|x| x.abs() > 0.01), "the fixture is silent");
    assert!(export(&mut studio) == dry, "the render is not repeatable");

    ready(&mut studio);
    assert!(
        studio.apply_mastering_assist_chain(&chain()),
        "{:?}",
        studio.error
    );
    let applied = export(&mut studio);
    assert!(applied != dry, "the control must be able to see a change");
    assert!(!studio.apply_mastering_assist_chain(&chain()));
    assert!(
        export(&mut studio) == applied,
        "a refused apply changed the export"
    );
}

#[test]
fn mix_mf01_reopened_apply_bounces_identically() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let directory =
        std::path::PathBuf::from("target").join(format!("rusty-mix-mf01-bounce-{nanos}"));
    std::fs::create_dir_all(&directory).expect("create directory");
    let bounce = |studio: &mut Studio, name: &str| {
        let schedule = studio.compiled_arrangement_schedule();
        let compiled = studio.compiled_plugin_export_graph().expect("export graph");
        let wav = directory.join(name);
        render_mix_to_wav(compiled.graph, &schedule, 24_000, &wav, 48_000).expect("bounce");
        let mut reader = hound::WavReader::open(&wav).expect("open bounce");
        let spec = reader.spec();
        let pcm: Vec<f32> = reader
            .samples::<f32>()
            .map(|sample| sample.expect("sample"))
            .collect();
        (spec, pcm)
    };
    let mut studio = Studio::with_sample_rate(48_000);
    let keys = 77;
    studio.project.tracks = vec![daw_core::Track::new(
        keys,
        "keys",
        daw_core::TrackKind::Midi,
    )];
    studio.selected_track = Some(keys);
    studio.assign_native_device(BuiltinKind::Tines, 3);
    assert!(
        studio.create_midi_clip_span(keys, 0, daw_core::PPQ * 4),
        "{:?}",
        studio.error
    );
    let clip = &mut studio.project.track_mut(keys).expect("track").clips[0];
    let daw_core::ClipKind::Midi(midi) = &mut clip.kind else {
        unreachable!()
    };
    midi.notes = vec![daw_core::MidiNote {
        expression: None,
        step: Default::default(),
        pitch: 60,
        start: daw_core::MusicalTime::from_ticks(0),
        duration: daw_core::MusicalTime::from_ticks(daw_core::PPQ),
        velocity: 100,
        muted: false,
    }];
    let selection = studio.editor_selection();
    studio
        .history
        .observe(&mut studio.project, selection, false);
    let dry = bounce(&mut studio, "dry.wav");
    assert!(
        dry.1.iter().any(|x| x.abs() > 0.01),
        "the fixture is silent"
    );

    ready(&mut studio);
    assert!(
        studio.apply_mastering_assist_chain(&chain()),
        "{:?}",
        studio.error
    );
    let applied = bounce(&mut studio, "applied.wav");
    assert!(
        applied.1 != dry.1,
        "the apply must be audible in the bounce"
    );

    let path = directory.join("Song.rusty");
    studio.save_project_to(path.clone(), None);
    studio.wait_for_save();
    assert!(studio.error.is_none(), "{:?}", studio.error);
    let bytes = std::fs::read(&path).expect("read saved project");
    // A fresh studio shares no graph or schedule with the one that saved.
    // Assigning the project here does not cover the interface's open path.
    let mut fresh = Studio::with_sample_rate(48_000);
    fresh.project = daw_core::load_project_bytes(&bytes)
        .expect("reopen")
        .project;
    let reopened = bounce(&mut fresh, "reopened.wav");
    let _ = std::fs::remove_dir_all(&directory);
    assert_eq!(dry.0, applied.0);
    assert_eq!(applied.0, reopened.0);
    assert!(reopened.1 == applied.1, "reopening changed the bounce");
}

#[test]
fn mix_mf01_redo_restores_applied_chain() {
    let mut studio = Studio::with_sample_rate(48_000);
    ready(&mut studio);
    let bytes = |studio: &Studio| serde_json::to_vec(&studio.project).expect("serialize");
    let before = bytes(&studio);
    assert!(studio.apply_mastering_assist_chain(&chain()));
    let applied = bytes(&studio);
    assert_ne!(applied, before);
    studio.history_step(false);
    assert_eq!(bytes(&studio), before);
    studio.history_step(true);
    assert_eq!(bytes(&studio), applied);
}
