// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::studio::studio_mix_bindings::master_scan_key;

#[cfg(test)]
mod assist_output_verdict_tests {
    use super::*;
    use daw_core::mastering_assist::Measurements;

    #[test]
    fn adv_q39_ui_output_verdict_flags_crest_loss_and_ceiling() {
        let before = Measurements {
            integrated_lufs: Some(-14.0),
            crest_db: 14.0,
            sample_peak_dbfs: -3.0,
            ..Measurements::default()
        };
        let squashed = Measurements {
            integrated_lufs: Some(-9.0),
            crest_db: 8.0,
            sample_peak_dbfs: -0.2,
            ..Measurements::default()
        };
        let notes = assist_output_verdict(&before, &squashed, -1.0);
        assert!(notes.iter().any(|n| n.contains("transients lost")));
        assert!(notes.iter().any(|n| n.contains("exceeds")));
        let clean = Measurements {
            integrated_lufs: Some(-13.0),
            crest_db: 13.5,
            sample_peak_dbfs: -1.5,
            ..Measurements::default()
        };
        let ok = assist_output_verdict(&before, &clean, -1.0);
        assert!(ok.iter().all(|n| n.contains("verified")));
        assert!(assist_output_verdict(&before, &Measurements::default(), -1.0).is_empty());
    }
}

#[cfg(test)]
mod assist_reference_ingest_tests {
    use super::*;

    #[test]
    fn adv_q39_ui_unreadable_reference_error_hides_path() {
        let flag = std::sync::atomic::AtomicBool::new(false);
        let path = std::path::Path::new("/nonexistent/q39-private-ref.wav");
        let error = assist_measure_file(path, Some(48_000), &flag).expect_err("missing file");
        assert!(!error.contains("q39-private"));
    }

    #[test]
    fn adv_q39_ui_reference_entry_cleared_and_project_untouched() {
        let mut studio = Studio::with_sample_rate(48_000);
        let bytes = serde_json::to_vec(&studio.project).expect("serialize");
        studio.mastering.assist.reference_entry = "/nonexistent/q39-private-ref.wav".into();
        let entry = std::mem::take(&mut studio.mastering.assist.reference_entry);
        studio.start_mastering_assist_reference(std::path::PathBuf::from(entry.trim()));
        assert!(studio.mastering.assist.reference_entry.is_empty());
        for _ in 0..500 {
            studio.poll_mastering_assist_reference();
            if studio.mastering.assist.reference_job.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(studio.mastering.assist.reference_job.is_none());
        assert!(studio.mastering.assist.reference.is_none());
        assert!(!studio.status.contains("q39-private"));
        assert_eq!(
            serde_json::to_vec(&studio.project).expect("serialize"),
            bytes
        );
    }
}

#[cfg(test)]
mod assist_reference_tests {
    use super::*;

    fn tone(gain: f32) -> daw_core::mastering_assist::Measurements {
        let rate = 48_000_u32;
        let frames = rate as usize * 12;
        let mut pass = daw_engine::mastering_analysis::MeasurePass::new(rate, frames as u64, false);
        let mut block = Vec::with_capacity(8_192);
        for i in 0..frames {
            let t = i as f64 / f64::from(rate);
            let s = gain * 0.25 * (2.0 * std::f64::consts::PI * 330.0 * t).sin() as f32;
            block.push(s);
            block.push(s);
            if block.len() == 8_192 {
                pass.push(&block);
                block.clear();
            }
        }
        pass.push(&block);
        pass.finish()
    }

    #[test]
    fn adv_q39_ui_reference_stays_out_of_project_and_fingerprint() {
        let mut studio = Studio::with_sample_rate(48_000);
        let bytes = serde_json::to_vec(&studio.project).expect("serialize");
        let fp = studio.mastering_assist_fingerprint(None, 48_000);
        let dirty = studio.dirty;
        studio.set_mastering_assist_reference(tone(0.5));
        assert!(studio.mastering.assist.reference.is_some());
        assert_eq!(
            serde_json::to_vec(&studio.project).expect("serialize"),
            bytes
        );
        assert_eq!(studio.mastering_assist_fingerprint(None, 48_000), fp);
        assert_eq!(studio.dirty, dirty);
        assert!(!studio.status.contains('/'));
    }

    #[test]
    fn adv_q39_ui_gain_shifted_reference_is_matched_by_attenuation_only() {
        let mix = tone(1.0);
        let reference = tone(0.5);
        let (a, b) = (
            mix.integrated_lufs.expect("mix"),
            reference.integrated_lufs.expect("reference"),
        );
        let (mix_trim, ref_trim) = daw_core::mastering_assist::match_trims_db(a, b);
        assert_eq!(ref_trim, 0.0);
        assert!((mix_trim + 6.02).abs() < 0.02, "trim {mix_trim}");
        assert!((a + f64::from(mix_trim) - b).abs() < 0.2);
        let lines = daw_core::mastering_assist::compare_reference(&mix, &reference);
        assert!(lines.iter().any(|l| l.contains("reference +0.00 dB")
            && l.contains("monitor only")
            && l.contains("suggested")));
        assert!(!lines.iter().any(|l| l.contains("uncertain")));
    }
}

#[cfg(test)]
#[path = "studio_mastering_assist_mix_tests.rs"]
mod mix_contract_tests;

#[cfg(test)]
mod assist_chain_tests {
    use super::*;
    use daw_core::mastering_assist::{CandidateChain, Measurements, candidate_values};

    pub(super) fn ready(studio: &mut Studio) {
        let rate = 48_000;
        let fp = studio.mastering_assist_fingerprint(None, rate);
        let (generation, _) = studio.mastering.assist.begin(fp);
        studio.mastering.assist.input = (None, rate);
        assert!(studio.mastering.assist.accept(generation, fp, audible()));
        let chain = chain();
        let verdict =
            daw_core::mastering_assist::verify_candidate(0.0, &audible(), &audible(), -1.0);
        studio
            .mastering
            .assist
            .record_verification(fp, chain.recipe, &chain.values, &verdict);
    }

    pub(super) fn audible() -> Measurements {
        Measurements {
            integrated_lufs: Some(-14.0),
            analysed_frames: 48_000,
            sample_peak_dbfs: -3.0,
            ..Measurements::default()
        }
    }

    pub(super) fn chain() -> CandidateChain {
        let recipe = MasteringRecipe::CleanFinish;
        CandidateChain {
            recipe,
            label: "Alternate",
            values: candidate_values(recipe, &[], 2.0, 1.0, &[]),
        }
    }

    #[test]
    fn adv_q39_ui_chain_apply_inserts_recipe_modules_once() {
        let mut studio = Studio::with_sample_rate(48_000);
        ready(&mut studio);
        let before = studio.project.master.effects.len();
        let chain = chain();
        assert!(studio.apply_mastering_assist_chain(&chain));
        let added = studio.project.master.effects.len() - before;
        assert_eq!(added, chain.recipe.def().modules.len());
        assert!(studio.mastering.active.is_some());
        assert!(studio.mastering.assist.result.is_none());
        // A second press without a rescan is refused and changes nothing.
        let bytes = serde_json::to_vec(&studio.project).expect("serialize");
        assert!(!studio.apply_mastering_assist_chain(&chain));
        assert_eq!(
            serde_json::to_vec(&studio.project).expect("serialize"),
            bytes
        );
    }

    #[test]
    fn adv_q39_ui_stale_chain_apply_writes_no_values() {
        let mut studio = Studio::with_sample_rate(48_000);
        ready(&mut studio);
        studio.mastering.assist.input = (Some((0, 10)), 48_000);
        let bytes = serde_json::to_vec(&studio.project).expect("serialize");
        assert!(!studio.apply_mastering_assist_chain(&chain()));
        assert_eq!(
            serde_json::to_vec(&studio.project).expect("serialize"),
            bytes
        );
        assert!(studio.mastering.active.is_none());
        assert_eq!(studio.mastering.assist.phase, AssistPhase::Stale);
    }

    #[test]
    fn adv_q39_apply_test_entry_rejects_incomplete_verified_values() {
        let mut studio = Studio::with_sample_rate(48_000);
        ready(&mut studio);
        let recipe = MasteringRecipe::CleanFinish;
        let fingerprint = studio.mastering_assist_fingerprint(None, 48_000);
        let verdict =
            daw_core::mastering_assist::verify_candidate(0.0, &audible(), &audible(), -1.0);
        studio
            .mastering
            .assist
            .record_verification(fingerprint, recipe, &[0.25], &verdict);
        let before = serde_json::to_vec(&studio.project).expect("serialize");
        assert!(!studio.apply_mastering_assist_candidate(recipe, &[0.25]));
        assert_eq!(
            serde_json::to_vec(&studio.project).expect("serialize"),
            before
        );
    }
}

#[cfg(test)]
mod assist_state_tests {
    use super::*;
    use daw_core::mastering_assist::Measurements;

    #[test]
    fn adv_q39_ui_cancel_drops_late_result_and_retry_works() {
        let mut state = AssistState::default();
        let fp = assist_fingerprint(b"project", None, 48_000);
        let (old, flag) = state.begin(fp);
        state.cancel();
        assert!(flag.load(std::sync::atomic::Ordering::Relaxed));
        assert!(!state.accept(old, fp, Measurements::default()));
        assert!(state.result.is_none());
        let (fresh, _) = state.begin(fp);
        assert!(state.accept(fresh, fp, Measurements::default()));
        assert!(state.can_apply(fp));
    }

    #[test]
    fn adv_q39_ui_edit_marks_result_stale_and_refuses_apply() {
        let mut state = AssistState::default();
        let fp = assist_fingerprint(b"project", None, 48_000);
        let edited = assist_fingerprint(b"project edited", None, 48_000);
        assert_ne!(fp, edited);
        let (generation, _) = state.begin(fp);
        assert!(state.accept(generation, fp, Measurements::default()));
        state.observe(edited);
        assert_eq!(state.phase, AssistPhase::Stale);
        assert!(!state.can_apply(edited));
        assert!(!state.can_apply(fp));
    }

    fn audible() -> Measurements {
        Measurements {
            integrated_lufs: Some(-14.0),
            analysed_frames: 48_000,
            sample_peak_dbfs: -3.0,
            ..Measurements::default()
        }
    }

    pub(super) fn scan_audible(studio: &mut Studio) -> u64 {
        let rate = 48_000;
        let fp = studio.mastering_assist_fingerprint(None, rate);
        let (generation, _) = studio.mastering.assist.begin(fp);
        studio.mastering.assist.input = (None, rate);
        assert!(studio.mastering.assist.accept(generation, fp, audible()));
        fp
    }

    #[test]
    fn mix_mf01_scan_start_observes_pending_edit() {
        let mut donor = Studio::with_sample_rate(48_000);
        let recipe = MasteringRecipe::CleanFinish;
        let values = daw_core::mastering_assist::candidate_values(recipe, &[], 0.0, 0.5, &[]);
        let fp = scan_audible(&mut donor);
        let passed =
            daw_core::mastering_assist::verify_candidate(0.0, &audible(), &audible(), -1.0);
        donor
            .mastering
            .assist
            .record_verification(fp, recipe, &values, &passed);
        assert!(donor.apply_mastering_assist_candidate(recipe, &values));
        let mut effect = donor.project.master.effects[0].clone();
        effect.uid = 10_000;
        for second_edit in [false, true] {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.history.sync(&mut studio.project);
            studio.project.master.effects.push(effect.clone());
            studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
            let generation = studio.mastering.assist.generation;
            studio.history.sync(&mut studio.project);
            let fp = studio.mastering_assist_fingerprint(None, 48_000);
            assert!(studio.mastering.assist.accept(generation, fp, audible()));
            let chain = super::assist_chain_tests::chain();
            studio
                .mastering
                .assist
                .record_verification(fp, chain.recipe, &chain.values, &passed);
            if second_edit {
                studio.project.master.effects.pop();
                studio.history.sync(&mut studio.project);
            }
            let before = studio.project.clone();
            assert_eq!(studio.apply_mastering_assist_chain(&chain), !second_edit);
            assert_eq!(studio.project == before, second_edit);
            studio.cancel_mastering_assist();
        }
    }

    #[test]
    fn adv_q39_ui_apply_requires_matching_verdict() {
        use daw_core::mastering_assist::{Verification, verify_candidate};

        let mut studio = Studio::with_sample_rate(48_000);
        let recipe = MasteringRecipe::CleanFinish;
        let values = daw_core::mastering_assist::candidate_values(recipe, &[], 0.0, 0.5, &[]);
        let mut other_values = values.clone();
        other_values[0] = f32::from_bits(values[0].to_bits() + 1);
        let fp = scan_audible(&mut studio);
        let bytes = serde_json::to_vec(&studio.project).expect("serialize");
        let passed = verify_candidate(0.0, &audible(), &audible(), -1.0);
        let failed = Verification::Failed {
            notes: Default::default(),
        };
        assert!(!studio.apply_mastering_assist_candidate(recipe, &values));
        let assist = &mut studio.mastering.assist;
        assist.record_verification(fp, recipe, &values, &failed);
        assert!(!studio.apply_mastering_assist_candidate(recipe, &values));
        let assist = &mut studio.mastering.assist;
        assist.record_verification(fp ^ 1, recipe, &values, &passed);
        assert!(!studio.apply_mastering_assist_candidate(recipe, &values));
        // A passing verdict for other values does not open the gate.
        let assist = &mut studio.mastering.assist;
        assist.record_verification(fp, recipe, &values, &passed);
        assert!(!studio.apply_mastering_assist_candidate(recipe, &other_values));
        assert_eq!(
            serde_json::to_vec(&studio.project).expect("serialize"),
            bytes
        );
        let assist = &mut studio.mastering.assist;
        assist.record_verification(fp, recipe, &values, &passed);
        assert!(studio.apply_mastering_assist_candidate(recipe, &values));
        assert!(!studio.apply_mastering_assist_candidate(recipe, &values));
    }

    #[test]
    fn adv_q39_ui_stale_apply_leaves_project_unchanged() {
        let mut studio = Studio::with_sample_rate(48_000);
        let rate = 48_000;
        let fp = studio.mastering_assist_fingerprint(None, rate);
        let (generation, _) = studio.mastering.assist.begin(fp);
        studio.mastering.assist.input = (None, rate);
        assert!(
            studio
                .mastering
                .assist
                .accept(generation, fp, Measurements::default())
        );
        // The analysis input changed after the scan finished.
        studio.mastering.assist.input = (Some((0, 10)), rate);
        let before = serde_json::to_vec(&studio.project).expect("serialize");
        let effects = studio.project.master.effects.len();
        assert!(!studio.apply_mastering_assist_candidate(MasteringRecipe::CleanFinish, &[0.25]));
        assert_eq!(
            serde_json::to_vec(&studio.project).expect("serialize"),
            before
        );
        assert_eq!(studio.project.master.effects.len(), effects);
        assert_eq!(studio.mastering.assist.phase, AssistPhase::Stale);
    }

    #[test]
    fn adv_q39_ui_fresh_apply_inserts_once_and_consumes_result() {
        let mut studio = Studio::with_sample_rate(48_000);
        let rate = 48_000;
        let fp = studio.mastering_assist_fingerprint(None, rate);
        let (generation, _) = studio.mastering.assist.begin(fp);
        studio.mastering.assist.input = (None, rate);
        assert!(
            studio
                .mastering
                .assist
                .accept(generation, fp, Measurements::default())
        );
        let effects = studio.project.master.effects.len();
        let fp = scan_audible(&mut studio);
        let values = daw_core::mastering_assist::candidate_values(
            MasteringRecipe::CleanFinish,
            &[],
            0.0,
            0.5,
            &[],
        );
        let passed =
            daw_core::mastering_assist::verify_candidate(0.0, &audible(), &audible(), -1.0);
        let assist = &mut studio.mastering.assist;
        assist.record_verification(fp, MasteringRecipe::CleanFinish, &values, &passed);
        assert!(studio.apply_mastering_assist_candidate(MasteringRecipe::CleanFinish, &values));
        assert!(studio.project.master.effects.len() > effects);
        assert!(studio.mastering.assist.result.is_none());
        studio.mastering.assist.output = Some(audible());
        let notes = studio.mastering_assist_output_lines();
        assert!(
            notes
                .iter()
                .any(|note| note.contains("output file: sample peak"))
        );
        assert!(notes.iter().any(|note| note.contains("output file check:")));
        // A second press without a rescan is refused and adds nothing.
        let after = studio.project.master.effects.len();
        assert!(!studio.apply_mastering_assist_candidate(MasteringRecipe::CleanFinish, &values));
        assert_eq!(studio.project.master.effects.len(), after);
    }

    #[test]
    fn adv_q39_ui_control_overrides_replace_survive_rescan_and_refuse_nan() {
        let mut state = AssistState::default();
        state.set_override(super::MasteringRecipe::CleanFinish, 1, 2.0);
        state.set_override(super::MasteringRecipe::CleanFinish, 1, 3.0);
        state.set_override(super::MasteringRecipe::CleanFinish, 0, f32::NAN);
        assert_eq!(
            state.override_for(super::MasteringRecipe::CleanFinish, 1),
            Some(3.0)
        );
        assert_eq!(
            state.override_for(super::MasteringRecipe::CleanFinish, 0),
            None
        );
        let fp = assist_fingerprint(b"a", None, 48_000);
        let (generation, _) = state.begin(fp);
        assert!(state.accept(generation, fp, Measurements::default()));
        let (again, _) = state.begin(fp);
        assert!(state.accept(again, fp, Measurements::default()));
        assert_eq!(
            state.override_for(super::MasteringRecipe::CleanFinish, 1),
            Some(3.0)
        );
        state.clear_override(super::MasteringRecipe::CleanFinish, 1);
        assert_eq!(
            state.override_for(super::MasteringRecipe::CleanFinish, 1),
            None
        );
    }

    #[test]
    fn adv_q39_ui_rejections_survive_rescan() {
        let mut state = AssistState::default();
        state
            .rejected
            .push(daw_core::mastering_assist::SuggestionKind::LowExcess);
        let fp = assist_fingerprint(b"a", None, 48_000);
        let (generation, _) = state.begin(fp);
        assert!(state.accept(generation, fp, Measurements::default()));
        let (again, _) = state.begin(fp);
        assert!(state.accept(again, fp, Measurements::default()));
        assert_eq!(state.rejected.len(), 1);
        assert!(
            state
                .rejected
                .contains(&daw_core::mastering_assist::SuggestionKind::LowExcess)
        );
    }

    #[test]
    fn adv_q39_ui_input_changed_during_run_is_refused() {
        let mut state = AssistState::default();
        let fp = assist_fingerprint(b"a", None, 48_000);
        let other = assist_fingerprint(b"a", Some((0, 10)), 48_000);
        let (generation, _) = state.begin(fp);
        assert!(!state.accept(generation, other, Measurements::default()));
        assert!(!state.can_apply(other));
        assert!(state.result.is_none());
    }
}

#[cfg(test)]
mod assist_undo_tests {
    use super::*;
    use daw_core::mastering_assist::{CandidateChain, Measurements, candidate_values};

    #[test]
    fn adv_q39_ui_apply_is_one_undo_step_restoring_previous_chain() {
        let mut studio = Studio::with_sample_rate(48_000);
        let rate = 48_000;
        let before = serde_json::to_vec(&studio.project.master.effects).expect("serialize");
        let fp = studio.mastering_assist_fingerprint(None, rate);
        let (generation, _) = studio.mastering.assist.begin(fp);
        studio.mastering.assist.input = (None, rate);
        assert!(studio.mastering.assist.accept(
            generation,
            fp,
            Measurements {
                integrated_lufs: Some(-14.0),
                analysed_frames: 48_000,
                sample_peak_dbfs: -3.0,
                ..Measurements::default()
            }
        ));
        let recipe = MasteringRecipe::CleanFinish;
        let chain = CandidateChain {
            recipe,
            label: "Conservative",
            values: candidate_values(recipe, &[], 0.0, 0.5, &[]),
        };
        let audible = studio.mastering.assist.result.clone();
        assert!(audible.is_some());
        let measured = Measurements {
            integrated_lufs: Some(-14.0),
            analysed_frames: 48_000,
            sample_peak_dbfs: -3.0,
            ..Measurements::default()
        };
        let verdict = daw_core::mastering_assist::verify_candidate(0.0, &measured, &measured, -1.0);
        studio
            .mastering
            .assist
            .record_verification(fp, recipe, &chain.values, &verdict);
        assert!(studio.apply_mastering_assist_chain(&chain));
        let applied = studio.project.master.effects.len();
        assert_ne!(
            serde_json::to_vec(&studio.project.master.effects).expect("serialize"),
            before
        );
        let saved = serde_json::to_vec(&studio.project).expect("serialize guided apply");
        let reopened = daw_core::load_project_bytes(&saved).expect("reopen guided apply");
        assert_eq!(
            serde_json::to_vec(&reopened.project.master.effects).unwrap(),
            serde_json::to_vec(&studio.project.master.effects).unwrap(),
        );
        // One undo removes the whole inserted chain, values included.
        studio.history_step(false);
        assert_eq!(
            serde_json::to_vec(&studio.project.master.effects).expect("serialize"),
            before
        );
        // Redo brings the editable devices back.
        studio.history_step(true);
        assert_eq!(studio.project.master.effects.len(), applied);
    }

    #[test]
    fn adv_q39_apply_requires_exact_verified_values() {
        let mut studio = super::super::Studio::with_sample_rate(48_000);
        let fp = studio.mastering_assist_fingerprint(None, 48_000);
        let measured = Measurements {
            integrated_lufs: Some(-14.0),
            analysed_frames: 48_000,
            sample_peak_dbfs: -3.0,
            ..Measurements::default()
        };
        studio.mastering.assist.result = Some((fp, measured.clone()));
        studio.mastering.assist.phase = super::super::AssistPhase::Ready;
        // Apply recomputes the fingerprint from the scan's input key.
        studio.mastering.assist.input = (None, 48_000);
        let recipe = MasteringRecipe::CleanFinish;
        let chain = |offset: f32| CandidateChain {
            recipe,
            label: "Conservative",
            values: candidate_values(recipe, &[], 0.0, 0.5, &[])
                .into_iter()
                .map(|value| value + offset)
                .collect(),
        };
        let before = serde_json::to_vec(&studio.project.master.effects).expect("serialize");
        let unchanged = |studio: &super::super::Studio| {
            serde_json::to_vec(&studio.project.master.effects).expect("serialize") == before
        };
        // Never verified.
        assert!(!studio.apply_mastering_assist_chain(&chain(0.0)));
        assert!(unchanged(&studio));
        let verdict = daw_core::mastering_assist::verify_candidate(0.0, &measured, &measured, -1.0);
        assert!(
            matches!(
                verdict,
                daw_core::mastering_assist::Verification::Verified { .. }
            ),
            "the fixture must earn a passing verdict"
        );
        studio
            .mastering
            .assist
            .record_verification(fp, recipe, &chain(0.0).values, &verdict);
        // Values that differ from the rendered ones.
        assert!(!studio.apply_mastering_assist_chain(&chain(0.01)));
        assert!(unchanged(&studio));
        // The project changed after verification.
        studio.project_generation += 1;
        assert!(!studio.apply_mastering_assist_chain(&chain(0.0)));
        assert!(unchanged(&studio));
        studio.project_generation -= 1;
        // A stale refusal may be sticky, so arm a fresh scan and verdict.
        studio.mastering.assist.result = Some((fp, measured.clone()));
        studio.mastering.assist.phase = super::super::AssistPhase::Ready;
        studio
            .mastering
            .assist
            .record_verification(fp, recipe, &chain(0.0).values, &verdict);
        // Positive control: the exact verified values apply, and one undo restores.
        assert!(
            studio.apply_mastering_assist_chain(&chain(0.0)),
            "{}",
            studio.status
        );
        assert!(!unchanged(&studio));
        studio.history_step(false);
        assert!(unchanged(&studio));
    }
}

#[cfg(test)]
mod assist_output_file_tests {
    use super::*;
    use daw_core::mastering_assist::Measurements;

    #[test]
    fn adv_q39_ui_output_file_flags_ceiling_and_normalization() {
        let loud = Measurements {
            integrated_lufs: Some(-10.0),
            sample_peak_dbfs: -0.1,
            ..Measurements::default()
        };
        let notes = assist_output_file_notes(&loud, -1.0, true);
        assert!(notes.iter().any(|n| n.contains("ceiling discrepancy")));
        assert!(notes.iter().any(|n| n.contains("normalization")));
        let ok = Measurements {
            sample_peak_dbfs: -1.5,
            ..loud
        };
        assert!(
            !assist_output_file_notes(&ok, -1.0, false)
                .iter()
                .any(|n| n.contains("discrepancy"))
        );
        let silent = assist_output_file_notes(&Measurements::default(), -1.0, false);
        assert!(silent[0].contains("silent"));
    }
}

#[cfg(test)]
mod assist_strength_tests {
    use super::*;
    use daw_core::mastering_assist::{Measurements, candidate_values, coverage_label};

    #[test]
    fn adv_q39_ui_zero_strength_keeps_recipe_defaults() {
        let recipe = MasteringRecipe::CleanFinish;
        let values = candidate_values(recipe, &[], 2.0, 0.0, &[]);
        for (value, control) in values.iter().zip(recipe.def().controls) {
            let (lo, hi) = (control.min.min(control.max), control.max.max(control.min));
            assert_eq!(*value, control.default.clamp(lo, hi));
        }
    }

    #[test]
    fn adv_q39_ui_region_preview_is_labelled_incomplete() {
        let m = Measurements {
            analysed_frames: 48_000 * 30,
            song_frames: 48_000 * 180,
            region: true,
            ..Measurements::default()
        };
        let label = coverage_label(&m);
        assert!(label.contains("region preview") && label.contains("incomplete coverage"));
        let studio = Studio::with_sample_rate(48_000);
        let full = studio.mastering_assist_fingerprint(None, 48_000);
        let region = studio.mastering_assist_fingerprint(Some((0, 48_000 * 30)), 48_000);
        assert_ne!(full, region);
    }
}

#[cfg(test)]
mod assist_transaction_tests {
    use super::*;
    use daw_core::mastering_assist::{CandidateChain, Measurements, candidate_values};

    fn ready(studio: &mut Studio) {
        let rate = 48_000;
        let fp = studio.mastering_assist_fingerprint(None, rate);
        let (generation, _) = studio.mastering.assist.begin(fp);
        studio.mastering.assist.input = (None, rate);
        assert!(studio.mastering.assist.accept(generation, fp, audible()));
        // Apply needs a verdict for the exact vector the undo/redo test writes.
        let recipe = MasteringRecipe::CleanFinish;
        let values = candidate_values(recipe, &[], 2.0, 1.0, &[]);
        let verdict =
            daw_core::mastering_assist::verify_candidate(0.0, &audible(), &audible(), -1.0);
        studio
            .mastering
            .assist
            .record_verification(fp, recipe, &values, &verdict);
    }

    fn audible() -> Measurements {
        Measurements {
            integrated_lufs: Some(-14.0),
            analysed_frames: 48_000,
            sample_peak_dbfs: -3.0,
            ..Measurements::default()
        }
    }

    fn chain(values: Vec<f32>) -> CandidateChain {
        CandidateChain {
            recipe: MasteringRecipe::CleanFinish,
            label: "Alternate",
            values,
        }
    }

    #[test]
    fn adv_q39_ui_apply_writes_exact_values_through_undo_and_redo() {
        let mut studio = Studio::with_sample_rate(48_000);
        ready(&mut studio);
        let recipe = MasteringRecipe::CleanFinish;
        let values = candidate_values(recipe, &[], 2.0, 1.0, &[]);
        let before = serde_json::to_vec(&studio.project.master.effects).expect("serialize");
        assert!(studio.apply_mastering_assist_chain(&chain(values.clone())));
        let active = studio.mastering.active.as_ref().expect("active recipe");
        let stored = studio.active_recipe_effects(active).expect("modules");
        for (control, (value, def)) in values.iter().zip(recipe.def().controls).enumerate() {
            let (lo, hi) = (def.min.min(def.max), def.max.max(def.min));
            let back = daw_core::read_recipe_control(&stored, recipe, control).expect("control");
            let tolerance = ((hi - lo) * 0.02).max(1e-3);
            assert!(
                (back - value.clamp(lo, hi)).abs() <= tolerance,
                "control {control}"
            );
        }
        let applied = serde_json::to_vec(&studio.project.master.effects).expect("serialize");
        studio.history_step(false);
        assert_eq!(
            serde_json::to_vec(&studio.project.master.effects).expect("serialize"),
            before
        );
        studio.history_step(true);
        assert_eq!(
            serde_json::to_vec(&studio.project.master.effects).expect("serialize"),
            applied
        );
    }

    #[test]
    fn adv_q39_ui_incomplete_values_refused_and_result_kept() {
        let mut studio = Studio::with_sample_rate(48_000);
        ready(&mut studio);
        let recipe = MasteringRecipe::CleanFinish;
        let bytes = serde_json::to_vec(&studio.project).expect("serialize");
        assert!(!studio.apply_mastering_assist_chain(&chain(Vec::new())));
        let mut bad = candidate_values(recipe, &[], 0.0, 0.5, &[]);
        bad[0] = f32::NAN;
        assert!(!studio.apply_mastering_assist_chain(&chain(bad)));
        assert_eq!(
            serde_json::to_vec(&studio.project).expect("serialize"),
            bytes
        );
        assert!(studio.mastering.active.is_none());
        let fp = studio.mastering_assist_fingerprint(None, 48_000);
        assert!(studio.mastering.assist.can_apply(fp));
        assert!(studio.mastering.assist.result.is_some());
        // The kept analysis can still be applied once with complete values,
        // but only after that exact vector has its own passing verdict.
        let good = candidate_values(recipe, &[], 0.0, 0.5, &[]);
        assert!(!studio.apply_mastering_assist_chain(&chain(good.clone())));
        assert_eq!(
            serde_json::to_vec(&studio.project).expect("serialize"),
            bytes
        );
        let verdict =
            daw_core::mastering_assist::verify_candidate(0.0, &audible(), &audible(), -1.0);
        studio
            .mastering
            .assist
            .record_verification(fp, recipe, &good, &verdict);
        assert!(studio.apply_mastering_assist_chain(&chain(good)));
        assert!(studio.mastering.assist.result.is_none());
    }
}

#[cfg(test)]
mod assist_export_note_tests {
    use super::*;

    #[test]
    fn adv_q39_ui_export_normalization_conflict_note_is_shown_only_when_on() {
        let mut studio = Studio::with_sample_rate(48_000);
        assert!(studio.mastering_assist_export_note().is_none());
        studio.export_dialog = Some(ExportOptions::default());
        assert!(studio.mastering_assist_export_note().is_none());
        studio.export_dialog = Some(ExportOptions {
            normalize: ExportNormalize::Peak,
            ..ExportOptions::default()
        });
        let note = studio.mastering_assist_export_note().expect("note");
        assert!(note.contains("ceiling"));
    }
}

#[cfg(test)]
mod assist_identity_tests {
    use super::*;
    use daw_core::mastering_assist::Measurements;

    #[test]
    fn adv_q39_ui_project_switch_with_equal_revision_is_stale() {
        let mut studio = Studio::with_sample_rate(48_000);
        let fp = studio.mastering_assist_fingerprint(None, 48_000);
        let (generation, _) = studio.mastering.assist.begin(fp);
        studio.mastering.assist.input = (None, 48_000);
        // A new project resets history, so its revision can equal the old one.
        studio.project_generation = studio.project_generation.wrapping_add(1);
        let now = studio.mastering_assist_fingerprint(None, 48_000);
        assert_ne!(fp, now);
        assert!(
            !studio
                .mastering
                .assist
                .accept(generation, now, Measurements::default())
        );
        assert_eq!(studio.mastering.assist.phase, AssistPhase::Stale);
        assert!(!studio.mastering.assist.can_apply(now));
    }

    #[test]
    fn adv_q39_ui_cancel_while_analysing_leaves_project_and_history_unchanged() {
        let mut studio = Studio::with_sample_rate(48_000);
        let bytes = serde_json::to_vec(&studio.project).expect("serialize");
        let revision = studio.history.revision();
        let fp = studio.mastering_assist_fingerprint(None, 48_000);
        let (_, flag) = studio.mastering.assist.begin(fp);
        assert_eq!(studio.mastering.assist.phase, AssistPhase::Analyzing);
        studio.cancel_mastering_assist();
        assert!(flag.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(studio.mastering.assist.phase, AssistPhase::Idle);
        assert!(studio.mastering.assist.result.is_none());
        assert_eq!(
            serde_json::to_vec(&studio.project).expect("serialize"),
            bytes
        );
        assert_eq!(studio.history.revision(), revision);
    }

    #[test]
    fn adv_q39_ui_unreadable_output_file_sets_no_output_and_hides_path() {
        let mut studio = Studio::with_sample_rate(48_000);
        let bytes = serde_json::to_vec(&studio.project).expect("serialize");
        studio.mastering.assist.output_entry = "/nonexistent/q39-private-out.wav".into();
        let entry = std::mem::take(&mut studio.mastering.assist.output_entry);
        studio.start_mastering_assist_output(std::path::PathBuf::from(entry.trim()));
        assert!(studio.mastering.assist.output_entry.is_empty());
        for _ in 0..500 {
            studio.poll_mastering_assist_reference();
            if studio.mastering.assist.reference_job.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(studio.mastering.assist.output.is_none());
        assert!(studio.mastering.assist.reference.is_none());
        assert!(!studio.status.contains("q39-private"));
        assert_eq!(
            serde_json::to_vec(&studio.project).expect("serialize"),
            bytes
        );
    }

    #[test]
    fn adv_q39_ui_dropping_state_cancels_running_worker() {
        let mut state = AssistState::default();
        let fp = assist_fingerprint(b"a", None, 48_000);
        let (_, flag) = state.begin(fp);
        assert!(!flag.load(std::sync::atomic::Ordering::Relaxed));
        // Opening another project replaces MasteringUi; the old worker must stop.
        drop(state);
        assert!(flag.load(std::sync::atomic::Ordering::Relaxed));
    }
}

#[cfg(test)]
mod assist_passage_tests {
    use super::*;
    use daw_core::mastering_assist::Measurements;

    fn measured(frames: u64, region: bool) -> Measurements {
        Measurements {
            integrated_lufs: Some(-14.0),
            analysed_frames: frames,
            song_frames: 48_000 * 180,
            region,
            ..Measurements::default()
        }
    }

    #[test]
    fn adv_q39_ui_unlike_passages_are_marked_uncertain() {
        let full = measured(48_000 * 180, false);
        let similar = measured(48_000 * 170, false);
        assert!(assist_passage_note(&full, &similar).is_none());
        // A 30 s region scan against a whole reference is not a like passage.
        let region = measured(48_000 * 30, true);
        let note = assist_passage_note(&region, &full).expect("region note");
        assert!(note.contains("uncertain") && note.contains("region preview"));
        // Very different lengths are flagged even for a full-song scan.
        let short = measured(48_000 * 60, false);
        let note = assist_passage_note(&full, &short).expect("length note");
        assert!(note.contains("uncertain") && note.contains("length"));
        // Nothing measured on one side is never presented as a comparison.
        let empty = measured(0, false);
        assert!(assist_passage_note(&full, &empty).is_some());
    }
}

#[cfg(test)]
mod assist_verdict_tests {
    use super::*;
    use daw_core::mastering_assist::{Measurements, Verification};

    fn verified() -> Verification {
        Verification::Verified {
            drive_db: 0.0,
            notes: Default::default(),
        }
    }

    fn scanned(lufs: Option<f64>) -> (AssistState, u64) {
        let mut state = AssistState::default();
        let fp = assist_fingerprint(b"song", None, 48_000);
        let (generation, _) = state.begin(fp);
        let measurements = Measurements {
            integrated_lufs: lufs,
            ..Measurements::default()
        };
        assert!(state.accept(generation, fp, measurements));
        (state, fp)
    }

    #[test]
    fn adv_q39_same_recipe_candidates_keep_separate_verdicts() {
        let recipe = MasteringRecipe::CleanFinish;
        let conservative = [0.25_f32, 1.0];
        let alternate = [0.5_f32, 1.0];
        let (mut state, fp) = scanned(Some(-14.0));
        state.record_verification(fp, recipe, &conservative, &verified());
        state.record_verification(fp, recipe, &alternate, &verified());
        assert!(state.is_verified(fp, recipe, Some(&conservative)));
        assert!(state.is_verified(fp, recipe, Some(&alternate)));
        // A failed render of one candidate leaves the other verdict alone.
        let failed = Verification::Failed {
            notes: Default::default(),
        };
        state.record_verification(fp, recipe, &alternate, &failed);
        assert!(state.is_verified(fp, recipe, Some(&conservative)));
        assert!(!state.is_verified(fp, recipe, Some(&alternate)));
        state.begin(fp);
        assert!(!state.is_verified(fp, recipe, Some(&conservative)));
    }

    #[test]
    fn adv_q39_unverified_or_changed_candidate_is_refused() {
        let recipe = MasteringRecipe::CleanFinish;
        let values = [0.25_f32, 1.0];
        let (mut state, fp) = scanned(Some(-14.0));
        assert!(!state.is_verified(fp, recipe, Some(&values)));
        let failed = Verification::Failed {
            notes: Default::default(),
        };
        state.record_verification(fp, recipe, &values, &failed);
        assert!(!state.is_verified(fp, recipe, Some(&values)));
        state.record_verification(fp, recipe, &values, &verified());
        assert!(state.is_verified(fp, recipe, Some(&values)));
        assert!(!state.is_verified(fp, recipe, Some(&[0.25, 1.0001])));
        assert!(!state.is_verified(fp ^ 1, recipe, Some(&values)));
        state.begin(fp);
        assert!(!state.is_verified(fp, recipe, Some(&values)));

        let (mut silent, fp) = scanned(None);
        silent.record_verification(fp, recipe, &values, &verified());
        assert!(!silent.is_verified(fp, recipe, Some(&values)));
    }

    #[test]
    fn adv_q39_silent_or_empty_before_never_verifies() {
        use daw_core::mastering_assist::verify_candidate;

        let audible = Measurements {
            integrated_lufs: Some(-14.0),
            analysed_frames: 48_000,
            sample_peak_dbfs: -3.0,
            ..Measurements::default()
        };
        let silent = Measurements {
            integrated_lufs: None,
            ..audible.clone()
        };
        let empty = Measurements {
            analysed_frames: 0,
            ..audible.clone()
        };
        for before in [silent, empty] {
            let verdict = verify_candidate(0.0, &audible, &before, -1.0);
            assert!(matches!(verdict, Verification::Failed { .. }));
        }
        let verdict = verify_candidate(0.0, &audible, &audible, -1.0);
        assert!(matches!(verdict, Verification::Verified { .. }));
    }

    #[test]
    fn adv_q39_verification_renders_are_bounded_and_cancellable() {
        use daw_core::mastering_assist::{VERIFY_MAX_RENDERS, verify_render_loop};

        let before = Measurements {
            integrated_lufs: Some(-14.0),
            analysed_frames: 48_000,
            sample_peak_dbfs: -3.0,
            ..Measurements::default()
        };
        let hot = Measurements {
            sample_peak_dbfs: 0.0,
            ..before.clone()
        };

        let mut renders = 0_usize;
        let verdict = verify_render_loop(24.0, &before, -1.0, &mut |_| {
            renders += 1;
            Ok(hot.clone())
        });
        assert!(matches!(verdict, Ok(Verification::Failed { .. })));
        assert!((1..=VERIFY_MAX_RENDERS).contains(&renders));

        let mut drives = Vec::new();
        let verdict = verify_render_loop(6.0, &before, -1.0, &mut |drive| {
            drives.push(drive);
            Ok(if drives.len() == 1 {
                hot.clone()
            } else {
                before.clone()
            })
        });
        assert_eq!(drives.len(), 2);
        assert!(drives[1] < drives[0]);
        assert!(matches!(
            verdict,
            Ok(Verification::Verified { drive_db, .. }) if drive_db == drives[1]
        ));

        let cancelled = verify_render_loop(6.0, &before, -1.0, &mut |_| {
            Err("analysis cancelled".to_string())
        });
        assert!(cancelled.is_err());
    }

    #[test]
    fn adv_q39_match_trims_ignore_non_finite_loudness() {
        use daw_core::mastering_assist::match_trims_db;

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(match_trims_db(bad, -14.0), (0.0, 0.0));
            assert_eq!(match_trims_db(-14.0, bad), (0.0, 0.0));
        }
        // A gain-shifted reference is still matched by attenuation only.
        assert_eq!(match_trims_db(-14.0, -8.0), (0.0, -6.0));
        assert_eq!(match_trims_db(-8.0, -14.0), (-6.0, 0.0));
    }

    #[test]
    fn adv_q39_limiterless_chain_is_judged_against_the_mix_peak() {
        use daw_core::mastering_assist::{verification_ceiling_dbfs, verify_candidate};

        let hot = Measurements {
            integrated_lufs: Some(-14.0),
            analysed_frames: 48_000,
            sample_peak_dbfs: -0.2,
            ..Measurements::default()
        };
        // Without a limiter an already hot mix may keep its peak, not raise it.
        let ceiling = verification_ceiling_dbfs(false, -1.0, &hot);
        assert_eq!(ceiling, -0.2);
        let kept = verify_candidate(0.0, &hot, &hot, ceiling);
        assert!(matches!(kept, Verification::Verified { .. }));
        let raised = Measurements {
            sample_peak_dbfs: 0.1,
            ..hot.clone()
        };
        let verdict = verify_candidate(0.0, &raised, &hot, ceiling);
        assert!(matches!(verdict, Verification::Failed { .. }));
        // A limiter is still held to its own ceiling.
        assert_eq!(verification_ceiling_dbfs(true, -1.0, &hot), -1.0);
        // An unreadable ceiling stays unreadable so verification refuses it.
        assert!(verification_ceiling_dbfs(false, f32::NAN, &hot).is_nan());
    }

    #[test]
    fn adv_q39_backed_off_chain_records_the_rendered_vector() {
        use daw_core::mastering_assist::verify_rendered_chain;

        let before = Measurements {
            integrated_lufs: Some(-14.0),
            analysed_frames: 48_000,
            sample_peak_dbfs: -0.2,
            ..Measurements::default()
        };
        let breach = Measurements {
            sample_peak_dbfs: 0.1,
            ..before.clone()
        };
        let mut values_for = |drive: f32| vec![drive, -0.2];
        let mut rendered: Vec<Vec<f32>> = Vec::new();
        let outcome = verify_rendered_chain(6.0, &before, -0.2, &mut values_for, &mut |values| {
            rendered.push(values.to_vec());
            Ok(if rendered.len() == 1 {
                breach.clone()
            } else {
                before.clone()
            })
        });
        assert_eq!(rendered.len(), 2);
        assert!(rendered[1][0] < rendered[0][0]);
        assert!(matches!(
            outcome,
            Ok((Verification::Verified { .. }, Some(ref values))) if *values == rendered[1]
        ));

        let cancelled = verify_rendered_chain(6.0, &before, -0.2, &mut values_for, &mut |_| {
            Err("analysis cancelled".to_string())
        });
        assert!(cancelled.is_err());

        let mut broken = |_: f32| vec![f32::NAN];
        let mut renders = 0;
        let refused = verify_rendered_chain(0.0, &before, -0.2, &mut broken, &mut |_| {
            renders += 1;
            Ok(before.clone())
        });
        assert!(refused.is_err());
        assert_eq!(renders, 0);
    }

    #[test]
    fn adv_q39_verify_worker_refuses_a_cancelled_render() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let before = Measurements {
            integrated_lufs: Some(-14.0),
            analysed_frames: 48_000,
            sample_peak_dbfs: -0.2,
            ..Measurements::default()
        };
        let run = |cancel_mid_render: bool| {
            let after = before.clone();
            spawn_verify_worker(
                0.0,
                before.clone(),
                -0.2,
                Arc::<AtomicBool>::default(),
                |_| vec![0.0, -0.2],
                move |_, flag| {
                    if cancel_mid_render {
                        flag.store(true, Ordering::Relaxed);
                    }
                    Ok(after.clone())
                },
            )
            .recv_timeout(std::time::Duration::from_secs(5))
        };
        assert!(matches!(
            run(false),
            Ok(Ok((Verification::Verified { .. }, Some(_))))
        ));
        assert!(matches!(run(true), Ok(Err(_))));
    }

    #[test]
    fn adv_q39_output_notes_flag_only_real_breaches() {
        let silent = Measurements::default();
        let notes = super::super::assist_output_file_notes(&silent, -1.0, false);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("silent"));
        assert!(super::super::assist_output_verdict(&silent, &silent, -1.0).is_empty());

        let safe = Measurements {
            integrated_lufs: Some(-14.0),
            sample_peak_dbfs: -1.2,
            ..Measurements::default()
        };
        let notes = super::super::assist_output_file_notes(&safe, -1.0, false);
        assert_eq!(notes.len(), 1);
        assert!(!notes[0].contains("discrepancy"));

        let hot = Measurements {
            sample_peak_dbfs: 0.1,
            ..safe
        };
        let notes = super::super::assist_output_file_notes(&hot, -1.0, true);
        assert_eq!(notes.len(), 3);
        assert!(notes[1].contains("ceiling discrepancy"));
        assert!(notes[2].contains("normalization"));
    }

    #[test]
    fn adv_q39_pinned_vector_renders_once_and_fails() {
        use daw_core::mastering_assist::{Measurements, Verification};
        // Non-zero frames so the failure comes from the peak, not an empty scan.
        let before = Measurements {
            analysed_frames: 48_000,
            integrated_lufs: Some(-14.0),
            sample_peak_dbfs: -3.0,
            ..Measurements::default()
        };
        let mut renders = 0;
        let outcome = daw_core::mastering_assist::verify_rendered_chain(
            3.0,
            &before,
            -1.0,
            &mut |_| vec![0.5, 0.25],
            &mut |_| {
                renders += 1;
                Ok(Measurements {
                    analysed_frames: 48_000,
                    integrated_lufs: Some(-14.0),
                    sample_peak_dbfs: 0.5,
                    ..Measurements::default()
                })
            },
        );
        assert_eq!(renders, 1);
        assert!(matches!(outcome, Ok((Verification::Failed { .. }, None))));
    }

    #[test]
    fn adv_q39_meter_holds_across_rates_and_anti_phase() {
        for rate in [44_100_u32, 48_000, 96_000] {
            let frames = u64::from(rate) * 6;
            let measure = |right: f32| {
                let mut pass =
                    daw_engine::mastering_analysis::MeasurePass::new(rate, frames, false);
                let samples: Vec<f32> = (0..frames)
                    .flat_map(|n| {
                        let t = n as f64 / f64::from(rate);
                        let s = 0.5 * (std::f64::consts::TAU * 1_000.0 * t).sin() as f32;
                        [s, s * right]
                    })
                    .collect();
                for block in samples.chunks(1_024) {
                    pass.push(block);
                }
                pass.finish()
            };
            let same = measure(1.0);
            let anti = measure(-1.0);
            assert_eq!(same.analysed_frames, frames);
            assert!((same.sample_peak_dbfs + 6.02).abs() < 0.1);
            assert!((anti.sample_peak_dbfs - same.sample_peak_dbfs).abs() < 0.01);
            let loudness = same.integrated_lufs.zip(anti.integrated_lufs);
            assert!(loudness.is_some_and(|(a, b)| (a - b).abs() < 0.1));
        }
    }

    #[test]
    fn adv_q39_uncertain_reference_withholds_tone() {
        use daw_core::mastering_assist::{Measurements, compare_reference};
        let thin = |lufs| Measurements {
            integrated_lufs: Some(lufs),
            tonal_windows: 0,
            ..Measurements::default()
        };
        let lines = compare_reference(&thin(-14.0), &thin(-8.0));
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("uncertain"));
        assert!(lines[1].starts_with("loudness"));
    }

    #[test]
    fn adv_q39_failed_render_yields_no_applicable_values() {
        use daw_core::mastering_assist::{Measurements, verify_rendered_chain};
        let before = Measurements {
            integrated_lufs: Some(-20.0),
            sample_peak_dbfs: -6.0,
            ..Measurements::default()
        };
        let mut renders = 0;
        let outcome =
            verify_rendered_chain(3.0, &before, -1.0, &mut |_| vec![0.5, 0.25], &mut |_| {
                renders += 1;
                Err("render cancelled".into())
            });
        assert!(renders >= 1);
        assert!(!matches!(outcome, Ok((_, Some(_)))));
    }
}

#[test]
fn adv_q39_verify_worker_cancel_during_render_refuses_late_result() {
    use daw_core::mastering_assist::Measurements;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let before = Measurements {
        integrated_lufs: Some(-20.0),
        sample_peak_dbfs: -6.0,
        ..Measurements::default()
    };
    let renders = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&renders);
    let receive = super::spawn_verify_worker(
        3.0,
        before,
        -1.0,
        Arc::new(AtomicBool::new(false)),
        |_| vec![0.5, 0.25],
        move |_: &[f32], cancel: &AtomicBool| {
            seen.fetch_add(1, Ordering::Relaxed);
            cancel.store(true, Ordering::Relaxed);
            Ok(Measurements {
                integrated_lufs: Some(-17.0),
                sample_peak_dbfs: -3.0,
                ..Measurements::default()
            })
        },
    );
    let Ok(outcome) = receive.recv_timeout(std::time::Duration::from_secs(10)) else {
        panic!("the verify worker sent no outcome");
    };
    assert!(matches!(outcome, Err(ref why) if why == "verification cancelled"));
    assert_eq!(renders.load(Ordering::Relaxed), 1);
}

#[test]
fn adv_q39_verify_worker_failed_render_offers_nothing_to_apply() {
    use daw_core::mastering_assist::Measurements;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    // Frames are non-zero so the refusal cannot come from an empty analysis.
    let before = Measurements {
        analysed_frames: 48_000,
        integrated_lufs: Some(-20.0),
        sample_peak_dbfs: -6.0,
        ..Measurements::default()
    };
    let renders = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&renders);
    let receive = super::spawn_verify_worker(
        3.0,
        before,
        -1.0,
        Arc::new(AtomicBool::new(false)),
        |_| vec![0.5, 0.25],
        move |_: &[f32], _: &AtomicBool| {
            seen.fetch_add(1, Ordering::Relaxed);
            Err("render failed".into())
        },
    );
    let Ok(outcome) = receive.recv_timeout(std::time::Duration::from_secs(10)) else {
        panic!("the verify worker sent no outcome");
    };
    assert!(renders.load(Ordering::Relaxed) >= 1);
    assert!(!matches!(outcome, Ok((_, Some(_)))));
}

#[test]
fn adv_q39_cancel_stops_a_running_verification() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let flag = Arc::new(AtomicBool::new(false));
    let mut state = super::AssistState::default();
    state.verify_cancel.replace(Arc::clone(&flag));
    state.cancel();
    assert!(flag.load(Ordering::Relaxed));
    assert!(state.verify_cancel.is_none());
}

#[test]
fn adv_q39_drop_stops_a_running_verification() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let flag = Arc::new(AtomicBool::new(false));
    let mut state = super::AssistState::default();
    state.verify_cancel.replace(Arc::clone(&flag));
    drop(state);
    assert!(flag.load(Ordering::Relaxed));
}

#[test]
fn adv_q39_rescan_stops_a_running_verification() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let flag = Arc::new(AtomicBool::new(false));
    let mut state = super::AssistState::default();
    state.verify_cancel.replace(Arc::clone(&flag));
    let _ = state.begin(7);
    assert!(flag.load(Ordering::Relaxed));
    assert!(state.verify_cancel.is_none());
}

#[test]
fn adv_q39_late_verification_cannot_replace_a_newer_run() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let old = Arc::new(AtomicBool::new(false));
    let new = Arc::new(AtomicBool::new(false));
    let mut state = super::AssistState::default();
    state.verify_cancel.replace(Arc::clone(&new));
    let recipe = super::MasteringRecipe::CleanFinish;
    let late = state.accept_verification(&old, 7, 7, recipe, Err("late".into()));
    assert_eq!(late, Err("verification replaced".to_string()));
    assert!(
        state
            .verify_cancel
            .as_ref()
            .is_some_and(|flag| Arc::ptr_eq(flag, &new))
    );
    let stale = state.accept_verification(&new, 7, 8, recipe, Err("unused".into()));
    assert_eq!(
        stale,
        Err("project changed during verification".to_string())
    );
    assert!(state.verify_cancel.is_none());
    assert!(!state.is_verified(8, recipe, None));
}

#[test]
fn adv_q39_stale_input_stops_a_running_verification() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let flag = Arc::new(AtomicBool::new(false));
    let mut state = super::AssistState::default();
    let _ = state.begin(7);
    state.verify_cancel.replace(Arc::clone(&flag));
    state.observe(7);
    assert!(!flag.load(Ordering::Relaxed));
    state.observe(8);
    assert!(flag.load(Ordering::Relaxed));
    assert!(state.verify_cancel.is_none());
}

#[test]
fn adv_q39_dead_verification_worker_is_refused() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let token = Arc::new(AtomicBool::new(false));
    let mut state = super::AssistState::default();
    state.verify_cancel.replace(Arc::clone(&token));
    let recipe = super::MasteringRecipe::CleanFinish;
    let (send, receive) = std::sync::mpsc::channel();
    assert!(
        state
            .poll_verification(&receive, &token, 7, 7, recipe)
            .is_none()
    );
    assert!(state.verify_cancel.is_some());
    drop(send);
    assert_eq!(
        state.poll_verification(&receive, &token, 7, 7, recipe),
        Some(Err("verification stopped without a result".to_string()))
    );
    assert!(state.verify_cancel.is_none());
    assert!(!state.is_verified(7, recipe, None));
}

#[test]
fn adv_q39_verify_run_is_kept_until_its_result_arrives() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let token = Arc::new(AtomicBool::new(false));
    let (send, receiver) = std::sync::mpsc::channel();
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    state.verify_cancel = Some(Arc::clone(&token));
    state.verify_run = Some(super::VerifyRun {
        receiver,
        token,
        fingerprint: 7,
        recipe,
    });
    assert!(state.poll_verify_run(7).is_none());
    assert!(state.verify_run.is_some());
    assert!(send.send(Err("render failed".into())).is_ok());
    assert_eq!(
        state.poll_verify_run(7),
        Some((recipe, Err("render failed".to_string())))
    );
    assert!(state.verify_run.is_none());
    assert!(!state.is_verified(7, recipe, None));
}

#[test]
fn adv_q39_vanished_verify_worker_is_refused() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let recipe = super::MasteringRecipe::CleanFinish;
    for (current, expected) in [
        (7, "verification stopped without a result"),
        (8, "project changed during verification"),
    ] {
        let token = Arc::new(AtomicBool::new(false));
        let (send, receiver) = std::sync::mpsc::channel();
        drop(send);
        let mut state = super::AssistState::default();
        state.verify_cancel = Some(Arc::clone(&token));
        state.verify_run = Some(super::VerifyRun {
            receiver,
            token,
            fingerprint: 7,
            recipe,
        });
        assert_eq!(
            state.poll_verify_run(current),
            Some((recipe, Err(expected.to_string())))
        );
        assert!(state.verify_run.is_none());
        assert!(state.verify_cancel.is_none());
        assert!(!state.is_verified(current, recipe, None));
    }
}

#[test]
fn adv_q39_cancel_stops_and_drops_a_pending_verification() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let token = Arc::new(AtomicBool::new(false));
    let (_send, receiver) = std::sync::mpsc::channel();
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    state.verify_cancel = Some(Arc::clone(&token));
    state.verify_run = Some(super::VerifyRun {
        receiver,
        token: Arc::clone(&token),
        fingerprint: 7,
        recipe,
    });
    state.cancel();
    assert!(token.load(Ordering::Relaxed));
    assert!(state.verify_cancel.is_none());
    assert!(state.verify_run.is_none());
    assert!(!state.is_verified(7, recipe, None));
}

#[test]
fn adv_q39_replaced_verification_is_dropped_unread() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let old = Arc::new(AtomicBool::new(false));
    let newer = Arc::new(AtomicBool::new(false));
    let (send, receiver) = std::sync::mpsc::channel();
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    state.verify_cancel = Some(Arc::clone(&newer));
    state.verify_run = Some(super::VerifyRun {
        receiver,
        token: old,
        fingerprint: 7,
        recipe,
    });
    assert!(send.send(Err("late reply".into())).is_ok());
    assert!(state.poll_verify_run(7).is_none());
    assert!(state.verify_run.is_none());
    assert!(
        state
            .verify_cancel
            .as_ref()
            .is_some_and(|flag| Arc::ptr_eq(flag, &newer))
    );
    assert!(!state.is_verified(7, recipe, None));
}

#[test]
fn adv_q39_verification_outcome_for_changed_input_is_refused() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let token = Arc::new(AtomicBool::new(false));
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    state.verify_cancel = Some(Arc::clone(&token));
    assert_eq!(
        state.accept_verification(&token, 7, 8, recipe, Err("render failed".to_string())),
        Err("project changed during verification".to_string())
    );
    assert!(state.verify_cancel.is_none());
    assert!(!state.is_verified(7, recipe, None));
    assert!(!state.is_verified(8, recipe, None));
    assert_eq!(
        state.accept_verification(&token, 8, 8, recipe, Err("late".to_string())),
        Err("verification replaced".to_string())
    );
}

#[test]
fn adv_q39_dropping_state_stops_every_worker() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let mut state = super::AssistState::default();
    let (_, analysis) = state.begin(7);
    let reference = Arc::new(AtomicBool::new(false));
    let verify = Arc::new(AtomicBool::new(false));
    let (_send, receiver) = std::sync::mpsc::channel();
    state.reference_job = Some((Arc::clone(&reference), receiver));
    state.verify_cancel = Some(Arc::clone(&verify));
    assert!(!analysis.load(Ordering::Relaxed));
    assert!(!reference.load(Ordering::Relaxed));
    assert!(!verify.load(Ordering::Relaxed));
    drop(state);
    assert!(analysis.load(Ordering::Relaxed));
    assert!(reference.load(Ordering::Relaxed));
    assert!(verify.load(Ordering::Relaxed));
}

#[test]
fn adv_q39_running_verify_is_kept_until_its_worker_vanishes() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let token = Arc::new(AtomicBool::new(false));
    let (send, receiver) = std::sync::mpsc::channel();
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    state.verify_cancel = Some(Arc::clone(&token));
    state.verify_run = Some(super::VerifyRun {
        receiver,
        token,
        fingerprint: 7,
        recipe,
    });
    // Still rendering: the run is kept and nothing is verified.
    assert!(state.poll_verify_run(7).is_none());
    assert!(state.verify_run.is_some());
    drop(send);
    assert_eq!(
        state.poll_verify_run(7),
        Some((
            recipe,
            Err("verification stopped without a result".to_string())
        ))
    );
    assert!(state.verify_run.is_none());
    assert!(state.verify_cancel.is_none());
    assert!(!state.is_verified(7, recipe, None));
}

#[test]
fn adv_q39_verdict_covers_only_the_exact_rendered_values() {
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    state.verdicts.push(super::VerifiedCandidate {
        fingerprint: 7,
        recipe,
        value_bits: vec![0.25_f32.to_bits(), 0.5_f32.to_bits()],
    });
    assert!(state.is_verified(7, recipe, Some(&[0.25, 0.5])));
    // A sibling candidate of the same recipe, or a partial vector, is not covered.
    assert!(!state.is_verified(7, recipe, Some(&[0.25, 0.75])));
    assert!(!state.is_verified(7, recipe, Some(&[0.25])));
    assert!(!state.is_verified(8, recipe, Some(&[0.25, 0.5])));
    state.cancel();
    assert!(!state.is_verified(7, recipe, Some(&[0.25, 0.5])));
}

#[test]
fn adv_q39_started_verify_run_binds_its_input() {
    use daw_core::mastering_assist::Measurements;
    let recipe = super::MasteringRecipe::CleanFinish;
    let measured = Measurements {
        integrated_lufs: Some(-14.0),
        analysed_frames: 48_000,
        sample_peak_dbfs: -0.2,
        ..Measurements::default()
    };
    for (current, expected) in [(7_u64, true), (8_u64, false)] {
        let mut state = super::AssistState::default();
        let after = measured.clone();
        // A verdict is kept only for an audible scan of the same input.
        state.result = Some((7, measured.clone()));
        state.phase = super::AssistPhase::Ready;
        state.start_verify_run(
            (7, recipe),
            0.0,
            measured.clone(),
            -0.2,
            |_| vec![0.0, -0.2],
            move |_, _| Ok(after.clone()),
        );
        assert!(!state.is_verified(7, recipe, Some(&[0.0, -0.2])));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while state.poll_verify_run(current).is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "verify run never reported"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(state.is_verified(7, recipe, Some(&[0.0, -0.2])), expected);
    }
}

#[test]
fn adv_q39_stale_vanished_verify_never_mints_a_verdict() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let token = Arc::new(AtomicBool::new(false));
    let (send, receiver) = std::sync::mpsc::channel();
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    state.verify_cancel = Some(Arc::clone(&token));
    state.verify_run = Some(super::VerifyRun {
        receiver,
        token,
        fingerprint: 7,
        recipe,
    });
    drop(send);
    // The project moved on before the worker vanished: neither input is verified.
    let _ = state.poll_verify_run(8);
    assert!(!state.is_verified(7, recipe, None));
    assert!(!state.is_verified(8, recipe, None));
}

#[test]
fn adv_q39_replaced_verify_run_is_dropped_unread() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let old = Arc::new(AtomicBool::new(false));
    let newer = Arc::new(AtomicBool::new(false));
    let (send, receiver) = std::sync::mpsc::channel();
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    state.verify_cancel = Some(Arc::clone(&newer));
    state.verify_run = Some(super::VerifyRun {
        receiver,
        token: old,
        fingerprint: 7,
        recipe,
    });
    drop(send);
    // A replaced run reports nothing, even with a matching fingerprint.
    assert!(state.poll_verify_run(7).is_none());
    assert!(state.verify_run.is_none());
    // The newer run's cancel token stays live.
    assert!(
        state
            .verify_cancel
            .as_ref()
            .is_some_and(|live| Arc::ptr_eq(live, &newer))
    );
    assert!(!state.is_verified(7, recipe, None));
}

#[test]
fn adv_q39_gain_shifted_reference_only_ever_attenuates() {
    use daw_core::mastering_assist::match_trims_db;
    // Reference 6 dB hotter than the mix: only the reference comes down.
    assert_eq!(match_trims_db(-20.0, -14.0), (0.0, -6.0));
    // Mix 6 dB hotter than the reference: only the mix comes down.
    assert_eq!(match_trims_db(-8.0, -14.0), (-6.0, 0.0));
    // A broken or silent side never becomes a monitor gain.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(match_trims_db(bad, -14.0), (0.0, 0.0));
        assert_eq!(match_trims_db(-14.0, bad), (0.0, 0.0));
    }
}

#[test]
fn adv_q39_verify_refuses_same_length_different_start() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let bytes = b"same project".to_vec();
    let scanned = super::assist_fingerprint(&bytes, Some((0, 48_000)), 48_000);
    let moved = super::assist_fingerprint(&bytes, Some((48_000, 48_000)), 48_000);
    assert_ne!(scanned, moved);
    let token = Arc::new(AtomicBool::new(false));
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    state.verify_cancel = Some(Arc::clone(&token));
    let refused = state.accept_verification(&token, scanned, moved, recipe, Err("unread".into()));
    assert_eq!(
        refused,
        Err("project changed during verification".to_string())
    );
    assert!(!state.is_verified(moved, recipe, None));
}

#[test]
fn adv_q39_verify_refuses_non_finite_limits() {
    use daw_core::mastering_assist::check_verify_inputs;
    assert!(check_verify_inputs(3.0, -1.0).is_ok());
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(check_verify_inputs(bad, -1.0).is_err());
        assert!(check_verify_inputs(3.0, bad).is_err());
    }
}

#[test]
fn adv_q39_failed_render_never_verifies() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let fingerprint = super::assist_fingerprint(b"same project", Some((48_000, 48_000)), 48_000);
    let token = Arc::new(AtomicBool::new(false));
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    state.verify_cancel = Some(Arc::clone(&token));
    let refused = state.accept_verification(
        &token,
        fingerprint,
        fingerprint,
        recipe,
        Err("render failed".into()),
    );
    // The input is unchanged and the run is current, but nothing was rendered.
    assert!(refused.is_err());
    assert!(!state.is_verified(fingerprint, recipe, None));
}

#[test]
fn adv_q39_cancelled_verify_worker_never_renders() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let renders = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&renders);
    let receiver = super::spawn_verify_worker(
        3.0,
        daw_core::mastering_assist::Measurements::default(),
        -1.0,
        Arc::new(AtomicBool::new(true)),
        |drive| vec![drive],
        move |_, _| {
            counted.fetch_add(1, Ordering::Relaxed);
            Err("render must not start".to_string())
        },
    );
    let outcome = receiver
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("worker answers");
    assert_eq!(outcome.err(), Some("verification cancelled".to_string()));
    assert_eq!(renders.load(Ordering::Relaxed), 0);
}

#[test]
fn adv_q39_newer_verify_run_cancels_the_older_one() {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    let start = |state: &mut super::AssistState| {
        state.start_verify_run(
            (7, recipe),
            3.0,
            daw_core::mastering_assist::Measurements::default(),
            -1.0,
            |drive| vec![drive],
            |_, _| Err("no render".to_string()),
        );
        Arc::clone(state.verify_cancel.as_ref().expect("run is live"))
    };
    let first = start(&mut state);
    let second = start(&mut state);
    assert!(first.load(Ordering::Relaxed));
    assert!(!second.load(Ordering::Relaxed));
    let late = state.accept_verification(&first, 7, 7, recipe, Err("late".into()));
    assert_eq!(late, Err("verification replaced".to_string()));
    let live = state.verify_cancel.as_ref().expect("newer run stays live");
    assert!(Arc::ptr_eq(live, &second));
}

#[test]
fn adv_q39_output_check_never_passes_non_finite_limits() {
    let mut output = daw_core::mastering_assist::Measurements {
        integrated_lufs: Some(-14.0),
        ..Default::default()
    };
    let before = daw_core::mastering_assist::Measurements::default();
    for (peak, ceiling) in [(0.0, f32::NAN), (0.0, f32::INFINITY), (f32::NAN, -1.0)] {
        output.sample_peak_dbfs = peak;
        let notes = super::assist_output_file_notes(&output, ceiling, false);
        assert!(notes.iter().any(|note| note.contains("not checked")));
        let verdict = super::assist_output_verdict(&before, &output, ceiling);
        assert!(verdict.iter().any(|note| note.contains("not checked")));
    }
}

#[test]
fn adv_q39_editing_a_control_drops_verification() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    let verdict = || super::VerifiedCandidate {
        fingerprint: 7,
        recipe,
        value_bits: vec![1.0_f32.to_bits()],
    };

    state.verdicts.push(verdict());
    state.set_override(super::MasteringRecipe::CleanFinish, 0, f32::NAN);
    assert!(state.is_verified(7, recipe, Some(&[1.0])));

    let running = Arc::new(AtomicBool::new(false));
    state.verify_cancel = Some(Arc::clone(&running));
    state.set_override(super::MasteringRecipe::CleanFinish, 0, 0.5);
    assert!(!state.is_verified(7, recipe, Some(&[1.0])));
    assert!(running.load(Ordering::Relaxed));
    assert!(state.verify_cancel.is_none());

    state.verdicts.push(verdict());
    state.clear_override(super::MasteringRecipe::CleanFinish, 0);
    assert!(!state.is_verified(7, recipe, Some(&[1.0])));
    assert_eq!(
        state.override_for(super::MasteringRecipe::CleanFinish, 0),
        None
    );
}

#[test]
fn adv_q39_failed_reverification_drops_the_old_verdict() {
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    for fingerprint in [7, 8] {
        state.verdicts.push(super::VerifiedCandidate {
            fingerprint,
            recipe,
            value_bits: vec![1.0_f32.to_bits()],
        });
    }
    // A failed run returns no rendered vector, so nothing older may stay applicable.
    let failed = daw_core::mastering_assist::Verification::Failed { notes: Vec::new() };
    state.record_verification(7, recipe, &[], &failed);
    assert!(!state.is_verified(7, recipe, Some(&[1.0])));
    assert!(state.is_verified(8, recipe, Some(&[1.0])));
}

#[test]
fn adv_q39_failed_alternate_keeps_verified_conservative() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let recipe = super::MasteringRecipe::CleanFinish;
    let verdict = |value: f32| super::VerifiedCandidate {
        fingerprint: 7,
        recipe,
        value_bits: vec![value.to_bits()],
    };
    let failed = daw_core::mastering_assist::Verification::Failed { notes: Vec::new() };
    let mut state = super::AssistState::default();
    state.verdicts.push(verdict(1.0));
    state.select_slot(1);
    assert!(!state.is_verified(7, recipe, Some(&[1.0])));
    state.verdicts.push(verdict(2.0));
    state.record_verification(7, recipe, &[], &failed);
    assert!(!state.is_verified(7, recipe, Some(&[2.0])));
    let token = Arc::new(AtomicBool::new(false));
    state.verify_cancel = Some(Arc::clone(&token));
    let error = Err("processor unavailable".to_string());
    assert!(
        state
            .accept_verification(&token, 7, 7, recipe, error)
            .is_err()
    );
    state.select_slot(0);
    assert!(state.is_verified(7, recipe, Some(&[1.0])));
    // Failing the same candidate again still revokes it.
    state.record_verification(7, recipe, &[], &failed);
    assert!(!state.is_verified(7, recipe, Some(&[1.0])));
}

#[test]
fn adv_q39_parked_verdicts_do_not_survive_edits_or_cancel() {
    let recipe = super::MasteringRecipe::CleanFinish;
    let verdict = || super::VerifiedCandidate {
        fingerprint: 7,
        recipe,
        value_bits: vec![1.0_f32.to_bits()],
    };
    let mut state = super::AssistState::default();
    state.verdicts.push(verdict());
    state.select_slot(1);
    state.set_override(super::MasteringRecipe::CleanFinish, 0, 0.5);
    state.select_slot(0);
    assert!(!state.is_verified(7, recipe, Some(&[1.0])));

    state.verdicts.push(verdict());
    state.select_slot(1);
    state.cancel();
    state.select_slot(0);
    assert!(!state.is_verified(7, recipe, Some(&[1.0])));
}

#[test]
fn adv_q39_errored_reverification_drops_the_old_verdict() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    for fingerprint in [7, 8] {
        state.verdicts.push(super::VerifiedCandidate {
            fingerprint,
            recipe,
            value_bits: vec![1.0_f32.to_bits()],
        });
    }
    let token = Arc::new(AtomicBool::new(false));
    state.verify_cancel = Some(Arc::clone(&token));
    // A render that errors has no verdict at all, so the older pass must go too.
    let error = Err("processor unavailable".to_string());
    let accepted = state.accept_verification(&token, 7, 7, recipe, error);
    assert_eq!(accepted, Err("processor unavailable".to_string()));
    assert!(!state.is_verified(7, recipe, Some(&[1.0])));
    assert!(state.is_verified(8, recipe, Some(&[1.0])));
}

#[test]
fn adv_q39_cancel_and_stale_input_release_the_pending_render() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let recipe = super::MasteringRecipe::CleanFinish;
    for stale in [false, true] {
        let mut state = super::AssistState::default();
        state.begin(7);
        let token = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = std::sync::mpsc::channel();
        state.verify_cancel = Some(Arc::clone(&token));
        state.verify_run = Some(super::VerifyRun {
            receiver,
            token: Arc::clone(&token),
            fingerprint: 7,
            recipe,
        });
        if stale {
            state.observe(8);
        } else {
            state.cancel();
        }
        assert!(token.load(Ordering::Relaxed));
        // The worker's late reply has nowhere to land.
        assert!(sender.send(Err("late".to_string())).is_err());
    }
}

#[test]
fn adv_q39_control_edits_revoke_the_verdict_and_stop_the_render() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    state.verdicts.push(super::VerifiedCandidate {
        fingerprint: 7,
        recipe,
        value_bits: vec![1.0_f32.to_bits()],
    });
    let token = Arc::new(AtomicBool::new(false));
    state.verify_cancel = Some(Arc::clone(&token));
    // A refused value is not an edit, so the verdict and the render both stay.
    state.set_override(super::MasteringRecipe::CleanFinish, 0, f32::NAN);
    assert!(state.is_verified(7, recipe, Some(&[1.0])));
    assert!(!token.load(Ordering::Relaxed));
    state.set_override(super::MasteringRecipe::CleanFinish, 0, 0.5);
    assert!(!state.is_verified(7, recipe, Some(&[1.0])));
    assert!(token.load(Ordering::Relaxed));
    // Going back to the suggested value is an edit too.
    state.verdicts.push(super::VerifiedCandidate {
        fingerprint: 7,
        recipe,
        value_bits: vec![1.0_f32.to_bits()],
    });
    state.clear_override(super::MasteringRecipe::CleanFinish, 0);
    assert!(!state.is_verified(7, recipe, Some(&[1.0])));
}

#[test]
fn adv_q39_cancel_verify_keeps_scan_and_earlier_verdicts() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut state = super::AssistState::default();
    state.begin(7);
    let phase = state.phase;
    state.verdicts.push(super::VerifiedCandidate {
        fingerprint: 7,
        recipe,
        value_bits: vec![1.0_f32.to_bits()],
    });
    let token = Arc::new(AtomicBool::new(false));
    let (sender, receiver) = std::sync::mpsc::channel();
    state.verify_cancel = Some(Arc::clone(&token));
    state.verify_run = Some(super::VerifyRun {
        receiver,
        token: Arc::clone(&token),
        fingerprint: 7,
        recipe,
    });
    state.cancel_verify();
    assert!(token.load(Ordering::Relaxed));
    assert!(sender.send(Err("late".to_string())).is_err());
    assert!(state.phase == phase);
    assert!(state.is_verified(7, recipe, Some(&[1.0])));
    let late = state.accept_verification(&token, 7, 7, recipe, Err("late".to_string()));
    assert_eq!(late, Err("verification replaced".to_string()));
}

#[test]
fn adv_q39_gain_shifted_reference_is_only_turned_down() {
    use daw_core::mastering_assist::match_trims_db;
    // A reference 6 dB louder than the mix is turned down, and the mix is left alone.
    assert_eq!(match_trims_db(-20.0, -14.0), (0.0, -6.0));
    assert_eq!(match_trims_db(-14.0, -20.0), (-6.0, 0.0));
    // Silent or broken measurements never become a monitor gain.
    assert_eq!(match_trims_db(f64::NEG_INFINITY, -14.0), (0.0, 0.0));
    assert_eq!(match_trims_db(-14.0, f64::NAN), (0.0, 0.0));
}

#[test]
fn adv_q39_real_render_refuses_a_cancelled_token_at_a_nonzero_start() {
    use std::sync::atomic::AtomicBool;
    let mut studio = super::Studio::with_sample_rate(48_000);
    let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
    let render = |compiled, bound, cancelled: bool| {
        let mut pass = daw_engine::mastering_analysis::MeasurePass::new(48_000, 48_000, true);
        let outcome = super::measure_render(
            compiled,
            &schedule,
            4_800,
            bound,
            &AtomicBool::new(cancelled),
            &mut pass,
            |_| {},
        );
        (outcome, pass.frames())
    };
    // Positive control: the same region renders through the export path.
    let compiled = studio.compiled_plugin_export_graph().expect("export graph");
    let (outcome, short) = render(compiled, 9_600, false);
    assert_eq!(outcome, Ok(()));
    // The bound is a length, so the pass covers exactly that many frames.
    assert_eq!(short, 9_600);
    // Moving the region bound by 4,800 frames renders exactly that many more.
    let compiled = studio.compiled_plugin_export_graph().expect("export graph");
    let (outcome, long) = render(compiled, 14_400, false);
    assert_eq!(outcome, Ok(()));
    assert_eq!(long, short + 4_800);
    let compiled = studio.compiled_plugin_export_graph().expect("export graph");
    let (outcome, frames) = render(compiled, 9_600, true);
    assert!(outcome.is_err());
    assert_eq!(frames, 0);
}

#[test]
fn adv_q39_real_worker_reports_once_and_refuses_when_cancelled() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;
    let mut studio = super::Studio::with_sample_rate(48_000);
    let run = |studio: &mut super::Studio, cancelled: bool| {
        let compiled = studio.compiled_plugin_export_graph().expect("export graph");
        let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
        let receiver = super::spawn_assist_worker(
            compiled,
            schedule,
            ScanPassage {
                generation: 1,
                start: 4_800,
                frames: 9_600,
                rate: 48_000,
                region: true,
                song_frames: 48_000,
            },
            Arc::new(AtomicBool::new(cancelled)),
        );
        loop {
            let message = receiver
                .recv_timeout(Duration::from_secs(60))
                .expect("worker message");
            if let super::AssistMessage::Done(outcome) = message {
                // Done is the last message: the worker ends and closes the channel.
                assert!(receiver.recv_timeout(Duration::from_secs(60)).is_err());
                break outcome;
            }
        }
    };
    // Positive control: a region scan through the real worker yields measurements.
    let measured = run(&mut studio, false).expect("measurements");
    assert!(measured.region);
    assert!(run(&mut studio, true).is_err());
}

#[test]
fn adv_q39_overrides_never_reach_another_recipe() {
    let mut state = super::AssistState::default();
    let bass = super::MasteringRecipe::BassControl;
    let clean = super::MasteringRecipe::CleanFinish;
    state.set_override(bass, 0, 0.5);
    assert_eq!(state.overrides_for(bass), [(0, 0.5)]);
    assert!(state.overrides_for(clean).is_empty());
    state.set_override(clean, 0, 0.75);
    assert_eq!(state.overrides_for(bass), [(0, 0.5)]);
    assert_eq!(state.overrides_for(clean), [(0, 0.75)]);
}

#[test]
fn adv_q39_fingerprint_separates_project_switch_region_and_rate() {
    let mut studio = super::Studio::with_sample_rate(48_000);
    let base = studio.mastering_assist_fingerprint(None, 48_000);
    // Positive control: unchanged input keeps the same fingerprint.
    assert_eq!(base, studio.mastering_assist_fingerprint(None, 48_000));
    let region = studio.mastering_assist_fingerprint(Some((0, 9_600)), 48_000);
    assert_ne!(base, region);
    assert_ne!(base, studio.mastering_assist_fingerprint(None, 44_100));
    // A project switch restarts history, so the generation must tell them apart.
    studio.project_generation += 1;
    assert_ne!(base, studio.mastering_assist_fingerprint(None, 48_000));
}

#[test]
fn adv_q39_non_finite_settings_never_reach_the_verify_render() {
    let mut studio = super::Studio::with_sample_rate(48_000);
    let compiled = studio.compiled_plugin_export_graph().expect("export graph");
    let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
    let receiver = super::spawn_assist_worker(
        compiled,
        schedule,
        ScanPassage {
            generation: 1,
            start: 4_800,
            frames: 9_600,
            rate: 48_000,
            region: true,
            song_frames: 48_000,
        },
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    let mut before = loop {
        let message = receiver
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("worker message");
        if let super::AssistMessage::Done(outcome) = message {
            break outcome.expect("measurements");
        }
    };
    // The empty project is silent; give the verifier an audible starting level.
    before.integrated_lufs = Some(-20.0);
    let renders = |setting: f32| {
        let mut calls = 0_usize;
        let result = daw_core::mastering_assist::verify_rendered_chain(
            3.0,
            &before,
            -1.0,
            &mut |_| vec![setting],
            &mut |_| {
                calls += 1;
                Err("render unavailable".to_string())
            },
        );
        // Neither a failed render nor a refused setting may yield values to apply.
        assert!(!matches!(result, Ok((_, Some(_)))));
        calls
    };
    // Positive control: finite settings do reach the renderer.
    assert!(renders(0.5) > 0);
    assert_eq!(renders(f32::NAN), 0);
    assert_eq!(renders(f32::INFINITY), 0);
}

mod studio_mastering_assist_scan_tests;

#[test]
fn mix_mf02_project_replacement_drops_finished_scan() {
    let mut studio = super::Studio::with_sample_rate(48_000);
    studio.view = super::View::Arrangement;
    studio.start_mastering_assist_range(0, 192_000, 48_000, true, 192_000);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while studio.mastering.assist.receiver.is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "analysis did not finish"
        );
        studio.poll_mastering_assist();
        std::thread::yield_now();
    }
    let region = Some((0, 192_000));
    let current = studio.mastering_assist_fingerprint(region, 48_000);
    studio.mastering.assist.observe(current);
    assert!(matches!(studio.mastering.assist.bar_scan, Some(Ok(_))));
    // A new or reopened project can repeat the history revision.
    studio.project_generation += 1;
    let replaced = studio.mastering_assist_fingerprint(region, 48_000);
    studio.mastering.assist.observe(replaced);
    assert!(studio.mastering.assist.bar_scan.is_none());
}

#[test]
fn mix_mf02_scan_waits_for_accepted_done() {
    let mut studio = super::Studio::with_sample_rate(48_000);
    studio.view = super::View::Arrangement;
    // Two bars of 4/4 at the default tempo, through the production entry point.
    studio.start_mastering_assist_range(0, 192_000, 48_000, true, 192_000);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while studio.mastering.assist.receiver.is_some() {
        assert!(studio.mastering.assist.bar_scan.is_none());
        assert!(
            std::time::Instant::now() < deadline,
            "analysis did not finish"
        );
        studio.poll_mastering_assist();
        std::thread::yield_now();
    }
    // A stopped scan is also `Some`; only a finished report counts.
    assert!(matches!(studio.mastering.assist.bar_scan, Some(Ok(_))));
}

#[test]
fn adv_q39_cancelled_worker_never_yields_measurements() {
    let mut studio = super::Studio::with_sample_rate(48_000);
    let mut measured = |cancelled: bool| {
        let compiled = studio.compiled_plugin_export_graph().expect("export graph");
        let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
        let receiver = super::spawn_assist_worker(
            compiled,
            schedule,
            ScanPassage {
                generation: 1,
                start: 4_800,
                frames: 9_600,
                rate: 48_000,
                region: true,
                song_frames: 48_000,
            },
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(cancelled)),
        );
        let mut successes = 0_usize;
        loop {
            match receiver.recv_timeout(std::time::Duration::from_secs(60)) {
                Ok(super::AssistMessage::Done(outcome)) => {
                    successes += outcome.iter().count();
                    break;
                }
                Ok(_) => {}
                // A cancelled worker may simply drop its sender.
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("worker hung"),
            }
        }
        successes
    };
    // Positive control: the same request without cancellation does measure.
    assert_eq!(measured(false), 1);
    assert_eq!(measured(true), 0);
}

#[test]
fn adv_q39_verified_vector_is_returned_bit_for_bit() {
    use daw_core::mastering_assist::Measurements;
    let recipe = super::MasteringRecipe::CleanFinish;
    let measured = Measurements {
        integrated_lufs: Some(-14.0),
        analysed_frames: 48_000,
        sample_peak_dbfs: -0.2,
        ..Measurements::default()
    };
    let mut state = super::AssistState::default();
    state.result = Some((7, measured.clone()));
    let after = measured.clone();
    state.start_verify_run(
        (7, recipe),
        0.0,
        measured,
        -0.2,
        |_| vec![0.25, -0.2],
        move |_, _| Ok(after.clone()),
    );
    assert_eq!(state.verified_values(7, recipe), None);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while state.poll_verify_run(7).is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "verify run never reported"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(state.verified_values(7, recipe), Some(vec![0.25, -0.2]));
    assert_eq!(state.verified_values(8, recipe), None);
    state.forget_verdicts();
    assert_eq!(state.verified_values(7, recipe), None);
}

#[test]
fn mix_mf02_assist_keeps_scan_from_single_render() {
    use std::sync::atomic::AtomicBool;
    let key = |content| {
        crate::studio::studio_mix_bindings::master_scan_key(content, None, 48_000).expect("key")
    };
    let mut studio = super::Studio::with_sample_rate(48_000);
    let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
    let render = |compiled, edges: &[u64], cancelled: bool| {
        let mut pass = daw_engine::mastering_analysis::MeasurePass::new(48_000, 48_000, true);
        let (assist, scan) = super::measure_render_with_scan(
            compiled,
            &schedule,
            (4_800, 9_600),
            &AtomicBool::new(cancelled),
            &mut pass,
            |_| {},
            (edges, key(1)),
        );
        (assist, scan, pass.frames())
    };
    let compiled = studio.compiled_plugin_export_graph().expect("export graph");
    // The render starts at frame 4_800, so the bar edges do too.
    let (assist, scan, frames) = render(compiled, &[4_800, 9_600, 14_400], false);
    assert_eq!(assist, Ok(()));
    assert_eq!(frames, 9_600);
    let report = scan.expect("report");
    assert!(report.windows(&key(1)).is_some());
    assert!(report.windows(&key(2)).is_none());
    // Bad bar edges lose the scan and keep the assist render.
    let compiled = studio.compiled_plugin_export_graph().expect("export graph");
    let (assist, scan, frames) = render(compiled, &[4_800, 0], false);
    assert_eq!(assist, Ok(()));
    assert_eq!(frames, 9_600);
    assert!(scan.is_err());
    // Cancel rejects both results.
    let compiled = studio.compiled_plugin_export_graph().expect("export graph");
    let (assist, scan, _) = render(compiled, &[4_800, 9_600, 14_400], true);
    assert!(assist.is_err());
    assert!(scan.is_err());
}

#[test]
fn mix_mf02_region_start_delivers_a_bar_scan() {
    let mut studio = super::Studio::with_sample_rate(48_000);
    studio.start_mastering_assist_range(48_000, 192_000, 48_000, true, 240_000);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while studio.mastering.assist.receiver.is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "analysis did not finish"
        );
        studio.poll_mastering_assist();
        std::thread::yield_now();
    }
    assert!(matches!(studio.mastering.assist.bar_scan, Some(Ok(_))));
}

#[test]
fn mix_mf02_tap_error_keeps_the_assist_render() {
    let mut studio = super::Studio::with_sample_rate(48_000);
    let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
    let compiled = studio.compiled_plugin_export_graph().expect("export graph");
    let mut pass = daw_engine::mastering_analysis::MeasurePass::new(48_000, 48_000, true);
    let outcome = super::measure_render_observed(
        compiled,
        &schedule,
        (4_800, 9_600),
        &std::sync::atomic::AtomicBool::new(false),
        &mut pass,
        |_| {},
        |_, _| Err(String::from("tap full")),
    );
    assert!(matches!(outcome, Ok(Err(_))));
    assert_eq!(pass.frames(), 9_600);
}

#[test]
fn mix_mf02_production_worker_call_delivers_bar_windows() {
    let captured = {
        let studio = &mut super::Studio::with_sample_rate(48_000);
        let Ok(captured) = studio.capture_scan_inputs(48_000) else {
            panic!("the default project must capture");
        };
        std::sync::Arc::new(captured)
    };
    let passage = super::ScanPassage {
        generation: 1,
        start: 91_200,
        frames: 9_600,
        rate: 48_000,
        region: true,
        song_frames: 100_800,
    };
    let key = |content| master_scan_key(content, None, 48_000).expect("key");
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Same empty edge list as the Studio start path: the worker has to fill it.
    let receiver =
        super::spawn_detached_assist_worker(captured, passage, cancel, (Vec::new(), key(1)));
    let report = loop {
        match receiver.recv_timeout(std::time::Duration::from_secs(30)) {
            Ok(super::AssistMessage::Scan(report)) => break report,
            Ok(super::AssistMessage::Done(_)) | Err(_) => panic!("no bar scan arrived"),
            Ok(_) => {}
        }
    };
    let report = report.expect("the bar scan must have edges");
    let windows = report.windows(&key(1)).expect("current report");
    // 91_200..100_800 crosses the 96_000 bar line at the default tempo.
    assert_eq!(windows.len(), 2);
    assert!(report.windows(&key(2)).is_none());
}

#[test]
fn mix_mf02_edges_off_the_render_range_reject_only_the_scan() {
    let mut studio = super::Studio::with_sample_rate(48_000);
    let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    for edges in [[0_u64, 4_800, 14_400], [4_800, 9_600, 19_200]] {
        let compiled = studio
            .compiled_plugin_export_graph()
            .unwrap_or_else(|_| panic!("failed to compile the plugin export graph"));
        let mut pass = daw_engine::mastering_analysis::MeasurePass::new(48_000, 48_000, true);
        let key =
            crate::studio::studio_mix_bindings::master_scan_key(1, None, 48_000).expect("key");
        let (assist, scan) = super::measure_render_with_scan(
            compiled,
            &schedule,
            (4_800, 9_600),
            &cancel,
            &mut pass,
            |_| {},
            (&edges[..], key),
        );
        assert!(assist.is_ok());
        assert!(scan.is_err());
        assert_eq!(pass.frames(), 9_600);
    }
}

#[test]
fn adv_q39_mid_render_cancel_stops_the_offline_pass() {
    let rate = 48_000_u32;
    let frames = u64::from(rate) * 10;
    let mut studio = Studio::with_sample_rate(rate);
    studio.status.clear();
    let compiled = studio
        .compiled_plugin_export_graph()
        .unwrap_or_else(|_| panic!("failed to compile the plugin export graph"));
    let schedule = studio.arrangement_schedule_with_routes(&studio.offline_routes);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let mut pass = daw_engine::mastering_analysis::MeasurePass::new(rate, frames, false);
    let mut reports = 0_u32;

    // Cancel from the first progress report, so rendering has already begun.
    let outcome = super::measure_render(compiled, &schedule, 0, frames, &cancel, &mut pass, |_| {
        reports += 1;
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    });

    assert!(
        outcome.is_err(),
        "a cancelled render must not report success"
    );
    assert_eq!(reports, 1, "no progress after cancel");
    assert!(
        (pass.frames() as f64) > 0.0,
        "cancel happened before rendering"
    );
    assert!(
        (pass.frames() as f64) < frames as f64,
        "the render ran to the end after cancel"
    );
}

#[test]
fn adv_q39_studio_verdict_covers_only_its_exact_vector_and_input() {
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let current = studio.mastering_assist_fingerprint(None, 48_000);
    studio.mastering.assist.input = (None, 48_000);
    studio.mastering.assist.result = Some((current, Default::default()));
    studio.mastering.assist.phase = super::AssistPhase::Ready;
    studio
        .mastering
        .assist
        .verdicts
        .push(super::VerifiedCandidate {
            fingerprint: current,
            recipe,
            value_bits: vec![0.25_f32.to_bits()],
        });

    let assist = &studio.mastering.assist;
    assert_eq!(assist.verified_values(current, recipe), Some(vec![0.25]));
    assert!(assist.is_verified(current, recipe, Some(&[0.25])));
    let other_input = current.wrapping_add(1);
    assert_eq!(assist.verified_values(other_input, recipe), None);

    // One bit of difference is a vector that was never rendered.
    let nudged = f32::from_bits(0.25_f32.to_bits() + 1);
    assert!(!studio.apply_mastering_assist_candidate(recipe, &[nudged]));

    // A changed request voids the passing verdict.
    studio.mastering.assist.forget_verdicts();
    assert_eq!(
        studio.mastering.assist.verified_values(current, recipe),
        None
    );
    assert!(!studio.apply_mastering_assist_candidate(recipe, &[0.25]));
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_verify_refuses_non_finite_before_rendering() {
    let before = daw_core::mastering_assist::Measurements::default();
    let mut renders = 0;
    for (drive, ceiling, value) in [
        (f32::NAN, -1.0_f32, 0.25_f32),
        (0.0, f32::INFINITY, 0.25),
        (0.0, -1.0, f32::NAN),
    ] {
        let outcome = daw_core::mastering_assist::verify_rendered_chain(
            drive,
            &before,
            ceiling,
            &mut |_| vec![value],
            &mut |_| {
                renders += 1;
                Ok(before.clone())
            },
        );
        assert!(outcome.is_err());
    }
    assert_eq!(renders, 0, "a non-finite request must never reach a render");
}

#[test]
fn adv_q39_partial_reference_is_marked_uncertain() {
    use daw_core::mastering_assist::{Measurements, compare_reference};
    let whole = Measurements {
        integrated_lufs: Some(-14.0),
        tonal_windows: 100,
        ..Measurements::default()
    };
    let partial = Measurements {
        region: true,
        ..whole.clone()
    };
    let marked = |lines: Vec<String>| {
        lines
            .iter()
            .any(|line| line.contains("uncertain: the reference covers only part"))
    };
    assert!(marked(compare_reference(&whole, &partial)));
    assert!(!marked(compare_reference(&whole, &whole)));
}

#[test]
fn adv_q39_studio_apply_refuses_unverified_and_stale() {
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let current = studio.mastering_assist_fingerprint(None, 48_000);
    let measured = daw_core::mastering_assist::Measurements::default();
    studio.mastering.assist.input = (None, 48_000);
    studio.mastering.assist.result = Some((current, measured.clone()));
    studio.mastering.assist.phase = super::AssistPhase::Ready;

    // A current scan is not enough: these values never passed a check.
    assert!(!studio.apply_mastering_assist_candidate(recipe, &[0.25]));
    assert!(studio.status.contains("not verified"));

    // A scan of other input is refused and marked stale.
    studio.mastering.assist.result = Some((current.wrapping_add(1), measured));
    assert!(!studio.apply_mastering_assist_candidate(recipe, &[0.25]));
    assert!(studio.status.contains("stale"));
    assert!(studio.mastering.assist.phase == super::AssistPhase::Stale);

    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_replaced_verification_is_refused() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let recipe = super::MasteringRecipe::CleanFinish;
    let mut studio = Studio::with_sample_rate(48_000);
    let old = Arc::new(AtomicBool::new(false));
    let live = Arc::new(AtomicBool::new(false));
    studio.mastering.assist.verify_cancel = Some(Arc::clone(&live));

    // A late answer from an earlier run must not consume the live run.
    let late =
        studio
            .mastering
            .assist
            .accept_verification(&old, 1, 1, recipe, Err("late".to_string()));
    assert_eq!(late.err().as_deref(), Some("verification replaced"));
    assert!(
        studio
            .mastering
            .assist
            .verify_cancel
            .as_ref()
            .is_some_and(|token| Arc::ptr_eq(token, &live))
    );

    // Cancel stops the render and refuses whatever it still sends.
    studio.mastering.assist.cancel_verify();
    assert!(live.load(Ordering::Relaxed));
    let cancelled =
        studio
            .mastering
            .assist
            .accept_verification(&live, 1, 1, recipe, Err("late".to_string()));
    assert_eq!(cancelled.err().as_deref(), Some("verification replaced"));
}

#[test]
fn adv_q39_studio_cancelled_verification_never_renders() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let before = daw_engine::mastering_analysis::MeasurePass::new(48_000, 48_000, false).finish();
    let renders = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&renders);
    let cancel = Arc::new(AtomicBool::new(true));

    let receiver = super::spawn_verify_worker(
        0.0,
        before,
        -1.0,
        cancel,
        |_| Vec::new(),
        move |_: &[f32], _: &AtomicBool| {
            counted.fetch_add(1, Ordering::Relaxed);
            Err("render must not start".to_string())
        },
    );
    let outcome = receiver.recv().expect("worker reply");

    assert_eq!(outcome.err().as_deref(), Some("verification cancelled"));
    assert_eq!(renders.load(Ordering::Relaxed), 0);
}

#[test]
fn adv_q39_studio_retry_after_cancel_finishes_without_mutation() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");

    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    studio.cancel_mastering_assist();
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    assert!(studio.mastering.assist.receiver.is_some());

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while studio.mastering.assist.receiver.is_some() {
        assert!(std::time::Instant::now() < deadline, "retry never finished");
        studio.poll_mastering_assist();
        std::thread::yield_now();
    }

    assert!(studio.mastering.assist.phase != super::AssistPhase::Analyzing);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_cancel_real_scan_refuses_late_result() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");

    // Start the real worker path, then cancel before its reply is polled.
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    assert!(studio.mastering.assist.receiver.is_some());
    assert!(studio.mastering.assist.phase == super::AssistPhase::Analyzing);
    studio.cancel_mastering_assist();
    studio.poll_mastering_assist();

    assert!(studio.mastering.assist.receiver.is_none());
    assert!(studio.mastering.assist.result.is_none());
    assert!(studio.mastering.assist.phase != super::AssistPhase::Analyzing);
    assert!(studio.mastering.assist.phase != super::AssistPhase::Ready);
    assert!(studio.status.contains("cancelled"));
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_verify_during_scan_starts_nothing() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();

    // A scan still in flight has no accepted result to verify against.
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    assert!(studio.mastering.assist.receiver.is_some());
    studio.start_mastering_assist_verify();

    assert!(studio.mastering.assist.verify_run.is_none());
    assert!(studio.mastering.assist.verify_cancel.is_none());
    assert!(studio.mastering.assist.receiver.is_some());
    assert!(studio.mastering.assist.phase == super::AssistPhase::Analyzing);
    studio.cancel_mastering_assist();
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_verify_refuses_stale_scan() {
    let mut studio = Studio::with_sample_rate(48_000);
    let revision = studio.history.revision();
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let Some((scanned, _)) = studio.mastering.assist.result.as_mut() else {
        panic!("the scan did not finish with a result");
    };
    *scanned ^= 1;

    studio.start_mastering_assist_verify();

    assert!(studio.mastering.assist.verify_run.is_none());
    assert!(studio.mastering.assist.verify_cancel.is_none());
    assert!(studio.status.contains("changed since analysis"));
    assert_eq!(studio.history.revision(), revision);
}

#[test]
fn adv_q39_studio_verify_keeps_silent_scan_untouched() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let Some((_, measured)) = studio.mastering.assist.result.as_mut() else {
        panic!("the scan did not finish with a result");
    };
    measured.integrated_lufs = None;

    studio.start_mastering_assist_verify();

    assert!(studio.mastering.assist.verify_run.is_none());
    assert!(studio.mastering.assist.verify_cancel.is_none());
    assert!(studio.status.contains("silent"));
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_switching_candidate_stops_the_running_render() {
    let mut studio = Studio::with_sample_rate(48_000);
    let revision = studio.history.revision();
    let token = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    studio.mastering.assist.verify_cancel = Some(std::sync::Arc::clone(&token));

    studio.mastering.assist.select_slot(1);

    assert!(token.load(std::sync::atomic::Ordering::Relaxed));
    assert!(studio.mastering.assist.verify_cancel.is_none());
    assert!(studio.mastering.assist.verify_run.is_none());
    assert_eq!(studio.history.revision(), revision);
}

#[test]
fn adv_q39_studio_verify_renders_off_thread_without_mutation() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let Some((_, measured)) = studio.mastering.assist.result.as_mut() else {
        panic!("the scan did not finish with a result");
    };
    // Give this wiring test a supported proposal while preserving the rendered span.
    measured.integrated_lufs = Some(-20.0);
    measured.gated_windows = 8;
    measured.tonal_windows = 8;
    measured.low_minus_mid_db = 10.0;

    studio.start_mastering_assist_verify();

    assert!(
        studio.mastering.assist.verify_run.is_some(),
        "{}",
        studio.status
    );
    assert!(studio.mastering.assist.verify_cancel.is_some());
    for _ in 0..2_000 {
        studio.poll_mastering_assist_verify();
        if studio.mastering.assist.verify_run.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(studio.mastering.assist.verify_run.is_none());
    assert!(
        !studio.mastering.assist.verdicts.is_empty(),
        "{}",
        studio.status
    );
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_verify_refuses_silent_and_stale_scans() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let Some((_, measured)) = studio.mastering.assist.result.as_mut() else {
        panic!("the scan did not finish with a result");
    };
    measured.integrated_lufs = None;

    studio.start_mastering_assist_verify();

    assert!(studio.status.contains("silent"), "{}", studio.status);
    assert!(studio.mastering.assist.verify_run.is_none());

    let Some((scanned, measured)) = studio.mastering.assist.result.as_mut() else {
        panic!("the silent refusal dropped the scan");
    };
    *scanned = scanned.wrapping_add(1);
    measured.integrated_lufs = Some(-20.0);

    studio.start_mastering_assist_verify();

    assert!(studio.status.contains("changed"), "{}", studio.status);
    assert!(studio.mastering.assist.verify_run.is_none());
    assert!(studio.mastering.assist.verify_cancel.is_none());
    assert!(studio.mastering.assist.verdicts.is_empty());
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_cancel_then_retry_leaves_project_untouched() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();

    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    assert!(
        studio.mastering.assist.receiver.is_some(),
        "{}",
        studio.status
    );
    studio.cancel_mastering_assist();
    assert!(studio.status.contains("cancelled"), "{}", studio.status);
    for _ in 0..40 {
        studio.poll_mastering_assist();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(studio.mastering.assist.result.is_none());

    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    assert!(
        studio.mastering.assist.result.is_some(),
        "{}",
        studio.status
    );
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_verify_of_silent_scan_starts_nothing() {
    let mut studio = Studio::with_project(48_000, Studio::empty_project());
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let Some((_, measured)) = studio.mastering.assist.result.as_ref() else {
        panic!("the scan did not finish with a result: {}", studio.status);
    };
    assert!(
        measured.integrated_lufs.is_none(),
        "the fixture must be silent"
    );

    studio.start_mastering_assist_verify();

    assert!(
        studio.mastering.assist.verify_run.is_none(),
        "{}",
        studio.status
    );
    assert!(studio.mastering.assist.verify_cancel.is_none());
    assert!(studio.mastering.assist.verdicts.is_empty());
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_verify_without_scan_starts_nothing() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();

    studio.start_mastering_assist_verify();
    studio.poll_mastering_assist_verify();

    assert!(studio.mastering.assist.verify_run.is_none());
    assert!(studio.mastering.assist.verify_cancel.is_none());
    assert!(studio.status.contains("analyse"));
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_verify_of_stale_scan_starts_nothing() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let Some((scanned, _)) = studio.mastering.assist.result.as_mut() else {
        panic!("the scan did not finish with a result: {}", studio.status);
    };
    // Stand in for an edit after the scan: the stored input no longer matches.
    *scanned ^= 1;

    studio.start_mastering_assist_verify();

    assert!(
        studio.mastering.assist.verify_run.is_none(),
        "{}",
        studio.status
    );
    assert!(studio.mastering.assist.verify_cancel.is_none());
    assert!(studio.mastering.assist.verdicts.is_empty());
    assert!(
        studio.status.contains("changed since analysis"),
        "{}",
        studio.status
    );
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_cancel_during_verify_publishes_nothing() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    let dirty = studio.dirty;
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let Some((_, measured)) = studio.mastering.assist.result.as_mut() else {
        panic!("the scan did not finish with a result: {}", studio.status);
    };
    // Give this wiring test a supported proposal while preserving the rendered span.
    measured.integrated_lufs = Some(-20.0);
    measured.gated_windows = 8;
    measured.tonal_windows = 8;
    measured.low_minus_mid_db = 10.0;
    studio.start_mastering_assist_verify();
    let token = studio.mastering.assist.verify_cancel.clone();
    let token = token.expect("verification did not start");

    studio.mastering.assist.cancel();
    studio.poll_mastering_assist_verify();

    assert!(token.load(std::sync::atomic::Ordering::Relaxed));
    assert!(studio.mastering.assist.verify_run.is_none());
    assert!(studio.mastering.assist.verify_cancel.is_none());
    assert!(studio.mastering.assist.verdicts.is_empty());
    assert!(
        !studio.status.contains("settings checked"),
        "{}",
        studio.status
    );
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(studio.dirty, dirty);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_verify_refuses_missing_and_silent_scans() {
    let mut studio = Studio::with_project(48_000, Studio::empty_project());
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    let dirty = studio.dirty;

    studio.start_mastering_assist_verify();
    assert!(
        studio.status.contains("nothing measured yet"),
        "{}",
        studio.status
    );
    assert!(studio.mastering.assist.verify_run.is_none());

    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        studio.mastering.assist.result.is_some(),
        "{}",
        studio.status
    );
    studio.start_mastering_assist_verify();

    assert!(
        studio.status.contains("the scan is silent"),
        "{}",
        studio.status
    );
    assert!(studio.mastering.assist.verify_run.is_none());
    assert!(studio.mastering.assist.verify_cancel.is_none());
    assert!(studio.mastering.assist.verdicts.is_empty());
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(studio.dirty, dirty);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_rescan_keeps_overrides_and_reference_out_of_the_project() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    let dirty = studio.dirty;
    studio
        .mastering
        .assist
        .set_override(super::MasteringRecipe::CleanFinish, 0, 0.25);

    for pass in 0..2 {
        studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
        for _ in 0..2_000 {
            studio.poll_mastering_assist();
            if studio.mastering.assist.receiver.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            studio.mastering.assist.receiver.is_none(),
            "{}",
            studio.status
        );
        let measured = studio
            .mastering
            .assist
            .result
            .as_ref()
            .map(|(_, measured)| measured.clone())
            .expect("scan finished");
        if pass == 0 {
            studio.set_mastering_assist_reference(measured);
        }
    }

    assert_eq!(
        studio
            .mastering
            .assist
            .override_for(super::MasteringRecipe::CleanFinish, 0),
        Some(0.25)
    );
    assert!(studio.mastering.assist.reference.is_some());
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(studio.dirty, dirty);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_verify_starts_a_run_for_a_current_scan() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Injected tonal values: a proposal needs 8 gated and tonal windows and a
    // low-heavy balance. They are made up and prove nothing about audio.
    if let Some((_, measured)) = studio.mastering.assist.result.as_mut() {
        measured.gated_windows = 8;
        measured.tonal_windows = 8;
        measured.low_minus_mid_db = 10.0;
    }
    // Wiring check only: the loudness is injected to pass the silence refusal.
    // This is not evidence about rendered or measured audio.
    if let Some((_, measured)) = studio.mastering.assist.result.as_mut() {
        measured.integrated_lufs = Some(-20.0);
    }
    assert!(
        studio.mastering.assist.result.is_some(),
        "{}",
        studio.status
    );
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    let dirty = studio.dirty;

    studio.start_mastering_assist_verify();

    assert!(
        studio.mastering.assist.verify_run.is_some(),
        "{}",
        studio.status
    );
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(studio.dirty, dirty);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
    studio.mastering.assist.cancel();
}

#[test]
fn adv_q39_studio_second_verify_supersedes_the_first_run() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Wiring check only: these values are injected and prove nothing about audio.
    if let Some((_, measured)) = studio.mastering.assist.result.as_mut() {
        measured.integrated_lufs = Some(-20.0);
        measured.gated_windows = 8;
        measured.tonal_windows = 8;
        measured.low_minus_mid_db = 10.0;
    }
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    let dirty = studio.dirty;

    studio.start_mastering_assist_verify();
    let first = studio
        .mastering
        .assist
        .verify_run
        .as_ref()
        .map(|run| std::sync::Arc::clone(&run.token))
        .expect("first verification run");
    studio.start_mastering_assist_verify();
    let retry = studio
        .mastering
        .assist
        .verify_run
        .as_ref()
        .map(|run| std::sync::Arc::clone(&run.token))
        .expect("retried verification run");

    assert!(first.load(std::sync::atomic::Ordering::Relaxed));
    assert!(!std::sync::Arc::ptr_eq(&first, &retry));
    assert!(!retry.load(std::sync::atomic::Ordering::Relaxed));
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(studio.dirty, dirty);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
    studio.mastering.assist.cancel();
}

#[test]
fn adv_q39_studio_finished_verification_restores_everything() {
    let mut studio = Studio::with_project(48_000, Studio::empty_project());
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Wiring check only: these values are injected and prove nothing about audio.
    let (_, measured) = studio.mastering.assist.result.as_mut().expect("scan");
    measured.integrated_lufs = Some(-20.0);
    measured.gated_windows = 8;
    measured.tonal_windows = 8;
    measured.low_minus_mid_db = 10.0;
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    let dirty = studio.dirty;
    let rebuild = studio.fx_rebuild_pending;
    let active = studio.mastering.active.is_some();

    studio.start_mastering_assist_verify();
    // The entry point must reach the worker; a refusal verifies nothing.
    assert!(
        studio.mastering.assist.verify_run.is_some(),
        "{}",
        studio.status
    );
    for _ in 0..2_000 {
        studio.poll_mastering_assist_verify();
        if studio.mastering.assist.verify_run.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    assert!(
        studio.mastering.assist.verify_run.is_none(),
        "{}",
        studio.status
    );
    // The rendered audio has no measurable loudness, so nothing may pass.
    assert!(
        !studio.status.contains("settings checked"),
        "{}",
        studio.status
    );
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(studio.dirty, dirty);
    assert_eq!(studio.fx_rebuild_pending, rebuild);
    assert_eq!(studio.mastering.active.is_some(), active);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_project_switch_during_verification_publishes_no_verdict() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Wiring check only: these values are injected and prove nothing about audio.
    let (_, measured) = studio.mastering.assist.result.as_mut().expect("scan");
    measured.integrated_lufs = Some(-20.0);
    measured.gated_windows = 8;
    measured.tonal_windows = 8;
    measured.low_minus_mid_db = 10.0;
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();

    studio.start_mastering_assist_verify();
    assert!(
        studio.mastering.assist.verify_run.is_some(),
        "{}",
        studio.status
    );
    // Stands in for a project switch while the render is still in flight.
    studio.project_generation += 1;
    for _ in 0..2_000 {
        studio.poll_mastering_assist_verify();
        if studio.mastering.assist.verify_run.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    assert!(
        studio.mastering.assist.verify_run.is_none(),
        "{}",
        studio.status
    );
    assert!(
        !studio.status.contains("settings checked"),
        "{}",
        studio.status
    );
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_studio_verify_refuses_unmeasured_stale_and_silent_input() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();

    studio.start_mastering_assist_verify();
    assert!(
        studio.mastering.assist.verify_run.is_none(),
        "{}",
        studio.status
    );
    assert!(
        studio.status.contains("nothing measured yet"),
        "{}",
        studio.status
    );

    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        studio.mastering.assist.result.is_some(),
        "{}",
        studio.status
    );

    studio.project_generation += 1;
    studio.start_mastering_assist_verify();
    assert!(
        studio.mastering.assist.verify_run.is_none(),
        "{}",
        studio.status
    );
    assert!(
        studio.status.contains("changed since analysis"),
        "{}",
        studio.status
    );
    studio.project_generation -= 1;

    let (_, measured) = studio.mastering.assist.result.as_mut().expect("scan");
    measured.integrated_lufs = None;
    studio.start_mastering_assist_verify();
    assert!(
        studio.mastering.assist.verify_run.is_none(),
        "{}",
        studio.status
    );
    assert!(
        studio.status.contains("scan is silent"),
        "{}",
        studio.status
    );

    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_precancelled_verify_never_renders() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let (_, before) = studio.mastering.assist.result.take().expect("scan");

    let renders = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = std::sync::Arc::clone(&renders);
    let verdicts = super::spawn_verify_worker(
        3.0,
        before,
        -1.0,
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        |_| Vec::new(),
        move |_: &[f32], _: &std::sync::atomic::AtomicBool| {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err("rendered after cancel".to_string())
        },
    );
    let outcome = verdicts
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("verdict");

    assert_eq!(outcome.err().as_deref(), Some("verification cancelled"));
    assert_eq!(renders.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[test]
fn adv_q39_verify_button_starts_a_render_run_without_mutating() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let (_, measured) = studio.mastering.assist.result.as_mut().expect("scan");
    // Give this wiring test a supported proposal while preserving the rendered span.
    measured.integrated_lufs = Some(-20.0);
    measured.gated_windows = 8;
    measured.tonal_windows = 8;
    measured.low_minus_mid_db = 10.0;
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();

    studio.start_mastering_assist_verify();

    assert!(
        studio.mastering.assist.verify_run.is_some(),
        "{}",
        studio.status
    );
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_verify_button_refuses_without_a_usable_scan() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();

    studio.start_mastering_assist_verify();
    assert!(
        studio.mastering.assist.verify_run.is_none(),
        "{}",
        studio.status
    );

    // An empty project scans silent, which must not start a render either.
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        studio.mastering.assist.result.is_some(),
        "{}",
        studio.status
    );
    studio.start_mastering_assist_verify();

    assert!(
        studio.mastering.assist.verify_run.is_none(),
        "{}",
        studio.status
    );
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_candidate_graph_build_does_not_change_the_live_project() {
    let studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();
    let inputs = studio.capture_scan_inputs(48_000).unwrap();
    let mut candidate = studio.project.clone();
    let recipe = MasteringRecipe::CleanFinish;
    let values = daw_core::mastering_assist::candidate_values(recipe, &[], 2.0, 1.0, &[]);
    insert_assist_recipe(&mut candidate, recipe, &values).unwrap();
    assert_ne!(serde_json::to_vec(&candidate).expect("serialize"), before);
    let passage = ScanPassage {
        generation: 1,
        start: 0,
        frames: 48_000,
        rate: 48_000,
        region: false,
        song_frames: 48_000,
    };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let (graph, _, ids) = inputs
        .build_render(passage, Some((recipe, &values)), &cancel)
        .unwrap();
    assert!(!ids.is_empty());
    discard_plugin_export(graph);
    assert!(
        inputs
            .build_render(passage, Some((recipe, &[])), &cancel)
            .is_err()
    );
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_verify_renders_audible_candidate() {
    let mut project = Studio::demo_project();
    let mut track = project.tracks.remove(1);
    let ClipKind::Midi(clip) = &mut track.clips[0].kind else {
        panic!("expected MIDI in the bass track");
    };
    for note in &mut clip.notes {
        note.pitch = 32;
    }
    project.tracks = vec![track];
    let mut studio = Studio::with_project(48_000, project);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();

    studio.start_mastering_assist_range(0, 192_000, 48_000, false, 192_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Control: a silent scan is refused before any render and proves nothing.
    assert!(
        matches!(&studio.mastering.assist.result, Some((_, m)) if m.integrated_lufs.is_some()),
        "{}",
        studio.status
    );

    studio.start_mastering_assist_verify();
    assert!(
        studio.mastering.assist.verify_run.is_some(),
        "{}",
        studio.status
    );
    for _ in 0..2_000 {
        studio.poll_mastering_assist_verify();
        if studio.mastering.assist.verify_run.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    assert!(
        studio.mastering.assist.verify_run.is_none(),
        "{}",
        studio.status
    );
    assert!(
        !studio.mastering.assist.verdicts.is_empty(),
        "{}",
        studio.status
    );
    assert!(
        studio.status.contains("dBFS"),
        "verification should report the measured sample peak: {}",
        studio.status
    );
    assert!(studio.status.contains("LUFS integrated"));
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_stopping_comparison_retires_only_its_own_status() {
    let mut studio = Studio::with_sample_rate(48_000);
    for (status, expected) in [
        ("transport started", "transport started"),
        (
            "auditioning after at matched loudness",
            "comparison stopped",
        ),
        (
            "auditioning before at matched loudness",
            "comparison stopped",
        ),
        (
            "matched comparison ready. choose before or after.",
            "comparison stopped",
        ),
    ] {
        studio.mastering.assist.audition = Some(AssistAudition {
            fingerprint: 0,
            slot: 0,
            recipe: MasteringRecipe::CleanFinish,
            values: vec![],
            output_rate: 48_000,
            output_generation: studio.factory.previewer.output_generation(),
            cancel: Arc::default(),
            receiver: None,
            frames: Some([Arc::from([]), Arc::from([])]),
        });
        studio.status = status.into();
        studio.stop_mastering_assist_audition();
        assert_eq!(studio.status, expected, "after stopping {status}");
        assert!(studio.mastering.assist.audition.is_none());
    }
    // A settings change can discard the audition before the next UI poll.
    studio.status = "matched comparison ready. choose before or after.".into();
    studio.poll_mastering_assist_audition();
    assert_eq!(studio.status, "comparison stopped");
}

fn studio_with_matched_audition() -> (Studio, u64, MasteringRecipe) {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.select_master();
    studio.factory.previewer.test_stream_ready = true;
    studio.start_mastering_assist_range(24_000, 96_000, 48_000, true, 192_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let (_, measured) = studio.mastering.assist.result.as_mut().expect("real scan");
    assert!(measured.integrated_lufs.is_some(), "{}", studio.status);
    // Supply proposal evidence only. Both audition sides still render actual audio.
    measured.gated_windows = 8;
    measured.tonal_windows = 8;
    measured.low_minus_mid_db = 10.0;
    studio.start_mastering_assist_verify();
    for _ in 0..2_000 {
        studio.poll_mastering_assist_verify();
        if studio.mastering.assist.verify_run.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let verdict = studio
        .mastering
        .assist
        .verdicts
        .last()
        .expect("verified settings");
    let (fingerprint, recipe) = (verdict.fingerprint, verdict.recipe);
    studio.prepare_mastering_assist_audition(fingerprint, recipe);
    assert_eq!(
        studio.factory.previewer.rate, 0,
        "output setup must wait for worker completion"
    );
    for _ in 0..2_000 {
        studio.poll_mastering_assist_audition();
        if studio
            .mastering
            .assist
            .audition
            .as_ref()
            .is_none_or(|a| a.receiver.is_none())
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    (studio, fingerprint, recipe)
}

#[test]
fn adv_q39_rejected_instrument_discards_playing_and_pending_comparisons() {
    let (mut studio, fingerprint, recipe) = studio_with_matched_audition();
    let audition = studio
        .mastering
        .assist
        .audition
        .as_ref()
        .expect(&studio.status);
    let pcm = Arc::clone(&audition.frames.as_ref().unwrap()[0]);
    studio
        .factory
        .previewer
        .play_guided_frames(pcm, audition.output_rate)
        .unwrap();
    assert!(studio.factory.previewer.is_playing());
    let rejected = daw_core::recorded::RecordedCatalogue::embedded()
        .patches()
        .iter()
        .find(|patch| !patch.accepted)
        .unwrap()
        .clone();
    studio.factory.library = Some(Arc::new(ContentLibrary {
        root: PathBuf::new(),
        packs: vec![InstalledPack {
            dir: PathBuf::new(),
            manifest: daw_core::content::PackManifest {
                id: rejected.pack_id,
                name: "Rejected".into(),
                instruments: vec![daw_core::content::InstrumentDef {
                    name: "Unavailable".into(),
                    sfz: rejected.sfz_path,
                    family: "Keys".into(),
                    preview_role: String::new(),
                }],
                ..Default::default()
            },
            assets: Vec::new(),
        }],
        errors: Vec::new(),
    }));
    for pending in [false, true] {
        if pending {
            studio.prepare_mastering_assist_audition(fingerprint, recipe);
            assert!(
                studio
                    .mastering
                    .assist
                    .audition
                    .as_ref()
                    .unwrap()
                    .receiver
                    .is_some()
            );
        }
        let (project, stream, library) = studio.factory.previewer.output_generation();
        assert!(studio.toggle_factory_row_preview(FactoryRow::Instrument(0, 0)));
        studio.poll_mastering_assist_audition();
        assert!(
            studio.status.contains("no preview for"),
            "{}",
            studio.status
        );
        assert!(!studio.factory.previewer.is_playing());
        assert!(
            studio.mastering.assist.audition.is_none(),
            "rejected request left comparison available"
        );
        let (next_project, next_stream, next_library) =
            studio.factory.previewer.output_generation();
        assert_eq!((next_project, next_stream), (project, stream));
        assert_ne!(next_library, library);
    }
}

#[test]
fn adv_q39_matched_audition_uses_verified_passage_and_stops_when_stale() {
    let (mut studio, fingerprint, recipe) = studio_with_matched_audition();
    let audition = studio
        .mastering
        .assist
        .audition
        .as_ref()
        .expect(&studio.status);
    let [before, after] = audition.frames.as_ref().expect(&studio.status);
    assert_eq!(before.len(), 96_000);
    assert_eq!(after.len(), before.len());
    let integrated = |pcm: &[StereoFrame]| {
        let mut pass = daw_engine::mastering_analysis::MeasurePass::new(48_000, 192_000, true);
        for frame in pcm {
            pass.push(&[frame.left, frame.right]);
        }
        pass.finish().integrated_lufs.expect("measurable excerpt")
    };
    assert!((integrated(before) - integrated(after)).abs() <= 0.1);
    let rate = audition.output_rate;
    let sides = [Arc::clone(before), Arc::clone(after)];
    let mut output = vec![0.0; (sides[0].len() + 1) * 2];
    for (pcm, message, expected) in [
        (
            &sides[0],
            "auditioning before at matched loudness",
            COMPARISON_READY,
        ),
        (
            &sides[1],
            "auditioning after at matched loudness",
            COMPARISON_READY,
        ),
        (&sides[1], "edit saved", "edit saved"),
    ] {
        studio
            .factory
            .previewer
            .play_guided_frames(Arc::clone(pcm), rate)
            .unwrap();
        studio.status = message.into();
        studio.poll_factory(&egui::Context::default());
        studio.poll_mastering_assist_audition();
        assert_eq!(studio.status, message);
        studio.factory.previewer.shared.render(&mut output, 2);
        assert!(!studio.factory.previewer.is_playing());
        studio.poll_factory(&egui::Context::default());
        // A silent callback can acquire the playback lock between the two UI polls.
        // Completion must not depend on getting a second frame or a second lock.
        let shared = Arc::clone(&studio.factory.previewer.shared);
        let callback = shared.playback.lock().unwrap();
        studio.poll_mastering_assist_audition();
        drop(callback);
        assert_eq!(studio.status, expected);
        assert!(
            studio
                .mastering
                .assist
                .audition
                .as_ref()
                .unwrap()
                .frames
                .is_some()
        );
    }
    for pcm in sides {
        studio
            .factory
            .previewer
            .play_guided_frames(pcm, rate)
            .unwrap();
        studio.poll_mastering_assist_audition();
        assert!(studio.mastering.assist.audition.is_some());
        assert!(studio.factory.previewer.is_playing());
    }
    let input = studio.mastering.assist.input;
    studio.mastering.assist.input = (Some((30_000, 96_000)), 48_000);
    studio.poll_mastering_assist_audition();
    assert!(studio.mastering.assist.audition.is_none());
    assert!(!studio.factory.previewer.is_playing());

    studio.mastering.assist.input = input;
    studio.prepare_mastering_assist_audition(fingerprint, recipe);
    assert!(studio.mastering.assist.audition.is_some());
    let library_request = studio.factory.previewer.output_generation().2;
    studio.factory.previewer.play_track(
        PathBuf::from("nonexistent-q39-handoff.wav"),
        None,
        "new-preview".into(),
        "library".into(),
        None,
        PreviewSoundHint::default(),
        None,
    );
    assert_ne!(
        studio.factory.previewer.output_generation().2,
        library_request
    );
    studio.poll_mastering_assist_audition();
    assert!(studio.mastering.assist.audition.is_none());
    assert!(studio.factory.previewer.is_loading());
    assert_eq!(studio.status, "comparison cancelled");
    studio.factory.previewer.stop();

    studio.prepare_mastering_assist_audition(fingerprint, recipe);
    assert!(studio.mastering.assist.audition.is_some());
    studio.status = "transport started".into();
    studio.playing = true;
    studio.poll_mastering_assist_audition();
    assert!(studio.mastering.assist.audition.is_none());
    assert_eq!(studio.status, "transport started");
}

#[test]
fn adv_q39_studio_cancel_then_retry_publishes_only_the_retry() {
    let mut studio = Studio::with_sample_rate(48_000);
    let before = serde_json::to_vec(&studio.project).expect("serialize");
    let revision = studio.history.revision();

    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    studio.mastering.assist.cancel();
    studio.poll_mastering_assist();
    assert!(
        studio.mastering.assist.result.is_none(),
        "{}",
        studio.status
    );

    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    for _ in 0..2_000 {
        studio.poll_mastering_assist();
        if studio.mastering.assist.receiver.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    assert!(
        studio.mastering.assist.result.is_some(),
        "{}",
        studio.status
    );
    assert_eq!(studio.history.revision(), revision);
    assert_eq!(
        serde_json::to_vec(&studio.project).expect("serialize"),
        before
    );
}

#[test]
fn adv_q39_scan_rejects_measurements_for_a_different_passage() {
    use daw_core::mastering_assist::Measurements;

    let mut studio = Studio::with_project(48_000, Studio::empty_project());
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    let (send, receive) = std::sync::mpsc::channel();
    studio.mastering.assist.receiver = Some(receive);
    send.send(AssistMessage::Done(Ok(Measurements {
        sample_rate: 48_000,
        analysed_frames: 24_000,
        song_frames: 48_000,
        integrated_lufs: Some(-20.0),
        ..Measurements::default()
    })))
    .expect("worker result");
    studio.poll_mastering_assist();

    assert_ne!(studio.mastering.assist.phase, AssistPhase::Ready);
    assert!(studio.mastering.assist.result.is_none());
}

#[test]
fn adv_q39_scan_passage_identity_and_lifecycle() {
    use daw_core::mastering_assist::Measurements;
    let mut studio = Studio::with_project(48_000, Studio::empty_project());
    studio.start_mastering_assist_range(12, 24_000, 48_000, true, 48_000);
    let first = studio.mastering.assist.passage.expect("region descriptor");
    assert_eq!(
        (
            first.start,
            first.frames,
            first.rate,
            first.region,
            first.song_frames
        ),
        (12, 24_000, 48_000, true, 48_000)
    );
    let matching = Measurements {
        sample_rate: 48_000,
        analysed_frames: 24_000,
        song_frames: 48_000,
        region: true,
        ..Measurements::default()
    };
    assert!(first.matches(first.generation, &matching));
    assert!(!first.matches(first.generation + 1, &matching));
    for changed in [
        Measurements {
            sample_rate: 44_100,
            ..matching.clone()
        },
        Measurements {
            analysed_frames: 23_999,
            ..matching.clone()
        },
        Measurements {
            song_frames: 49_000,
            ..matching.clone()
        },
        Measurements {
            region: false,
            ..matching.clone()
        },
    ] {
        assert!(!first.matches(first.generation, &changed));
    }
    studio.cancel_mastering_assist();
    assert!(studio.mastering.assist.passage.is_none());
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    let retry = studio.mastering.assist.passage.expect("retry descriptor");
    assert_ne!(first.generation, retry.generation);
    assert_eq!(
        (retry.start, retry.frames, retry.region),
        (0, 48_000, false)
    );
    studio.mastering.assist.observe(u64::MAX);
    assert!(studio.mastering.assist.passage.is_none());
}

#[test]
fn adv_q39_detached_scan_and_candidate_render_the_same_nonzero_range() {
    let studio = Studio::with_sample_rate(48_000);
    let inputs = studio.capture_scan_inputs(48_000).unwrap();
    let before = serde_json::to_vec(&studio.project).unwrap();
    let build_count = studio.graph_compiles;
    let passage = ScanPassage {
        generation: 1,
        start: 24_000,
        frames: 48_000,
        rate: 48_000,
        region: true,
        song_frames: 192_000,
    };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let clean = inputs.render(passage, None, &cancel, |_| {}).unwrap();
    let recipe = MasteringRecipe::CleanFinish;
    let values = daw_core::mastering_assist::candidate_values(recipe, &[], 2.0, 1.0, &[]);
    let candidate = inputs
        .render(passage, Some((recipe, &values)), &cancel, |_| {})
        .unwrap();
    assert!(passage.matches(1, &clean));
    assert!(passage.matches(1, &candidate));
    assert!(clean.integrated_lufs.is_some());
    assert!(candidate.integrated_lufs.is_some());
    assert_ne!(clean.sample_peak_dbfs, candidate.sample_peak_dbfs);
    assert_eq!(studio.graph_compiles, build_count);
    assert_eq!(serde_json::to_vec(&studio.project).unwrap(), before);
}

#[test]
fn adv_q39_external_processors_are_reported_without_starting_workers() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.project.tracks[0]
        .live_inserts
        .push(daw_core::model::ClapLiveInsert {
            uid: 1,
            bundle: PathBuf::from("/nonexistent/unsupported.clap"),
            class_id: String::new(),
            enabled: true,
            state: None,
            last_touched: None,
            sidechain: None,
        });
    let before = serde_json::to_vec(&studio.project).unwrap();
    studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
    assert!(studio.status.contains("plug-ins"), "{}", studio.status);
    assert!(studio.mastering.assist.result.is_none());
    assert!(studio.mastering.assist.receiver.is_none());
    assert!(studio.live_plugin_runtimes.is_empty());
    assert_eq!(serde_json::to_vec(&studio.project).unwrap(), before);
}

#[test]
fn adv_q39_conservative_and_alternate_keep_their_own_strength_at_zero_drive() {
    let mut state = super::AssistState::default();
    assert_eq!(state.candidate_strength(0), 0.5);
    assert_eq!(state.candidate_strength(1), 1.0);
    state.strength = 0.5;
    assert_eq!(state.candidate_strength(0), 0.25);
    assert_eq!(state.candidate_strength(1), 0.5);
    use daw_core::mastering_assist::*;
    let recipe = MasteringRecipe::BassControl;
    let suggestion = Suggestion {
        kind: SuggestionKind::LowExcess,
        title: "bass",
        reason: "low end".into(),
        tradeoff: "weight",
        confidence: Confidence::High,
        amount: 0.6,
    };
    let build = |strength| {
        candidate_values(
            recipe,
            std::slice::from_ref(&suggestion),
            0.0,
            strength,
            &[],
        )
    };
    state.result = Some((
        7,
        Measurements {
            integrated_lufs: Some(-14.0),
            ..Default::default()
        },
    ));
    let verdict = Verification::Verified {
        drive_db: 0.0,
        notes: vec![],
    };
    for slot in 0..=1 {
        state.select_slot(slot);
        let values = build(state.candidate_strength(slot));
        state.record_verification(7, recipe, &values, &verdict);
        assert_eq!(state.verified_values(7, recipe), Some(values));
    }
    let alternate = state.verified_values(7, recipe).unwrap();
    state.select_slot(0);
    let conservative = state.verified_values(7, recipe).unwrap();
    assert!(distinct_assist_settings(
        recipe,
        &conservative,
        recipe,
        &alternate
    ));
    assert!(!distinct_assist_settings(
        recipe,
        &build(0.0),
        recipe,
        &build(0.0)
    ));
}

#[test]
fn adv_q39_output_peak_uses_file_samples_even_at_another_project_rate() {
    let path = std::env::temp_dir().join(format!("q39-output-{}.wav", std::process::id()));
    let file = std::fs::File::create_new(&path).unwrap();
    let mut wav = hound::WavWriter::new(
        file,
        hound::WavSpec {
            channels: 2,
            sample_rate: 96_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for frame in 0..96_000 {
        let sample = if frame == 48_001 {
            1.0_f32
        } else {
            (frame as f32 * 0.1).sin() * 0.05
        };
        wav.write_sample(sample).unwrap();
        wav.write_sample(sample).unwrap();
    }
    wav.finalize().unwrap();
    let mut studio = Studio::with_sample_rate(48_000);
    studio.start_mastering_assist_output(path.clone());
    for _ in 0..2_000 {
        studio.poll_mastering_assist_reference();
        if studio.mastering.assist.reference_job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let reference = assist_measure_file(
        &path,
        Some(48_000),
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(reference.sample_rate, 48_000);
    assert_eq!(reference.analysed_frames, 48_000);
    std::fs::remove_file(path).unwrap();
    let output = studio
        .mastering
        .assist
        .output
        .as_ref()
        .expect(&studio.status);
    assert!(output.sample_peak_dbfs.abs() < 0.001, "{output:?}");
    assert_eq!(output.sample_rate, 96_000);
    assert_eq!(output.analysed_frames, 96_000);
    assert!(
        assist_output_file_notes(output, -1.0, false)
            .iter()
            .any(|text| text.contains("ceiling discrepancy"))
    );
    assert!(studio.mastering.assist.reference.is_none());
}

#[test]
fn adv_q39_limiterless_mix_cannot_approve_flat_topped_export_or_cross_projects() {
    use daw_core::mastering_assist::{Measurements, verification_ceiling_dbfs};
    let mut studio = Studio::with_sample_rate(48_000);
    let before = Measurements {
        integrated_lufs: Some(-10.0),
        sample_peak_dbfs: 2.9,
        ..Measurements::default()
    };
    let ceiling = verification_ceiling_dbfs(false, -1.0, &before);
    assert_eq!(ceiling, 0.0);
    studio.mastering.assist.applied_output_baseline =
        Some((studio.project_generation, before.clone(), ceiling));
    studio.mastering.assist.output = Some(Measurements {
        sample_peak_dbfs: 0.0,
        clipped_runs: 1,
        ..before
    });
    let notes = studio.mastering_assist_output_lines();
    assert!(notes.iter().any(|n| n.contains("flat top")), "{notes:?}");
    assert!(
        !notes
            .iter()
            .any(|n| n.contains("verified") || n.contains("drive reduced"))
    );
    studio.project_generation += 1;
    assert!(studio.mastering_assist_output_lines().is_empty());
}

#[test]
fn adv_q39_guided_playback_keeps_the_library_loop_preference() {
    let mut studio = Studio::with_sample_rate(48_000);
    let previewer = &mut studio.factory.previewer;
    previewer.test_stream_ready = true;
    previewer.set_loop(true);
    let open = previewer.guided_output_worker();
    let output = std::thread::spawn(open).join().unwrap().unwrap();
    let rate = output.rate;
    previewer.adopt_guided_output(output);
    let frames: Arc<[StereoFrame]> = vec![
        StereoFrame {
            left: 0.0,
            right: 0.0
        };
        16
    ]
    .into();
    previewer.play_guided_frames(frames, rate).unwrap();
    assert!(previewer.looping);
    assert!(
        !previewer
            .shared
            .looping
            .load(std::sync::atomic::Ordering::Relaxed)
    );
    previewer.set_loop(true);
    assert!(
        !previewer
            .shared
            .looping
            .load(std::sync::atomic::Ordering::Relaxed)
    );
    previewer.stop_guided_frames();
    assert!(previewer.looping);
    assert!(
        previewer
            .shared
            .looping
            .load(std::sync::atomic::Ordering::Relaxed)
    );
}

#[test]
fn adv_q39_scan_is_refused_when_rate_or_sources_change_in_flight() {
    for change_rate in [true, false] {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.start_mastering_assist_range(0, 48_000, 48_000, false, 48_000);
        assert!(
            studio.mastering.assist.receiver.is_some(),
            "{}",
            studio.status
        );
        if change_rate {
            studio.sample_rate = 44_100;
        } else {
            studio.project_path = Some(PathBuf::from("another.rusty"));
        }
        for _ in 0..2_000 {
            studio.poll_mastering_assist();
            if studio.mastering.assist.receiver.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            studio.mastering.assist.receiver.is_none(),
            "{}",
            studio.status
        );
        assert!(
            studio.mastering.assist.result.is_none(),
            "{}",
            studio.status
        );
        assert!(
            studio.status.contains("sources changed"),
            "{}",
            studio.status
        );
    }
}

#[test]
fn adv_q39_region_scan_is_never_an_output_baseline() {
    use daw_core::mastering_assist::Measurements;
    let mut studio = Studio::with_sample_rate(48_000);
    let region = Measurements {
        integrated_lufs: Some(-14.0),
        region: true,
        ..Measurements::default()
    };
    studio.mastering.assist.output_generation = studio.project_generation;
    studio.mastering.assist.applied_output_baseline =
        Some((studio.project_generation, region, 0.0));
    studio.mastering.assist.output = Some(Measurements::default());
    let notes = studio.mastering_assist_output_lines();
    assert!(
        notes.iter().any(|n| n.contains("comparison uncertain")),
        "{notes:?}"
    );
    assert!(
        !notes.iter().any(|n| n.starts_with("comparison baseline")),
        "{notes:?}"
    );
}

#[test]
fn adv_q39_inflight_output_is_discarded_on_project_change() {
    let mut studio = Studio::with_sample_rate(48_000);
    studio.start_mastering_assist_output("not-used.wav".into());
    let (send, receive) = std::sync::mpsc::channel();
    studio.mastering.assist.reference_job.as_mut().unwrap().1 = receive;
    send.send(Ok(Default::default())).unwrap();
    studio.project_generation += 1;
    studio.poll_mastering_assist_reference();
    assert!(studio.mastering.assist.output.is_none());
}
