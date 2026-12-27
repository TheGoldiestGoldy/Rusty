// SPDX-License-Identifier: GPL-3.0-or-later
use crate::mastering_assist::*;

fn base() -> Measurements {
    Measurements {
        sample_rate: 48_000,
        analysed_frames: 48_000 * 60,
        song_frames: 48_000 * 60,
        integrated_lufs: Some(-16.0),
        short_term_high_lufs: Some(-13.0),
        short_term_low_lufs: Some(-20.0),
        sample_peak_dbfs: -3.0,
        true_peak_dbfs: -2.5,
        crest_db: 13.0,
        low_minus_mid_db: 1.0,
        high_minus_mid_db: -10.0,
        correlation: 0.8,
        gated_windows: 120,
        tonal_windows: 120,
        ..Measurements::default()
    }
}

#[test]
fn adv_q39_verify_refuses_mismatched_passage() {
    let before = base();
    let equal = verify_candidate(1.0, &base(), &before, -1.0);
    assert!(matches!(equal, Verification::Verified { .. }), "{equal:?}");
    let shorter = Measurements {
        analysed_frames: before.analysed_frames - 1,
        ..base()
    };
    let longer = Measurements {
        analysed_frames: before.analysed_frames + 1,
        ..base()
    };
    let other_rate = Measurements {
        sample_rate: 44_100,
        ..base()
    };
    for render in [&shorter, &longer, &other_rate] {
        let verdict = verify_candidate(1.0, render, &before, -1.0);
        assert!(
            matches!(verdict, Verification::Failed { .. }),
            "{verdict:?}"
        );
    }
}

#[test]
fn adv_q39_unverifiable_or_exhausted_candidate_is_never_verified() {
    let before = base();
    let mut bad = [base(), base(), base(), base()];
    bad[0].sample_peak_dbfs = f32::NAN;
    bad[1].crest_db = f32::NAN;
    bad[2].integrated_lufs = None;
    bad[3].analysed_frames = 0;
    for render in &bad {
        let verdict = verify_candidate(1.0, render, &before, -1.0);
        assert!(
            matches!(verdict, Verification::Failed { .. }),
            "{verdict:?}"
        );
    }
    let (drive, notes) = verify_backoff(1.0, &bad[0], &before, -1.0);
    assert_eq!(drive, 0.0);
    assert!(!notes.iter().any(|n| n.starts_with("verified")));

    let mut over = base();
    over.sample_peak_dbfs = 0.0;
    assert!(matches!(
        verify_candidate(0.0, &over, &before, -1.0),
        Verification::Failed { .. }
    ));
    assert!(matches!(
        verify_candidate(2.0, &over, &before, -1.0),
        Verification::Retry { drive_db, .. } if drive_db == 1.5
    ));
    assert!(matches!(
        verify_candidate(1.0, &before, &before, -1.0),
        Verification::Verified { drive_db, .. } if drive_db == 1.0
    ));
}

#[test]
fn adv_q39_region_or_mismatched_reference_comparison_is_uncertain() {
    let full = base();
    let reference = base();
    let ok = compare_reference(&full, &reference);
    assert!(!ok.iter().any(|l| l.contains("uncertain")));
    let region = Measurements {
        region: true,
        ..base()
    };
    assert!(
        compare_reference(&region, &reference)
            .iter()
            .any(|l| l.contains("region preview"))
    );
    let short = Measurements {
        analysed_frames: 48_000 * 10,
        ..base()
    };
    assert!(
        compare_reference(&full, &short)
            .iter()
            .any(|l| l.contains("lengths differ"))
    );
}

#[test]
fn adv_q39_silent_input_is_untouched_with_no_gain() {
    let proposal = analyse(&Measurements::default(), MasterContext::default());
    assert!(proposal.suggestions.is_empty());
    assert!(proposal.untouched_only());
    assert!(!proposal.notes.is_empty());
}

#[test]
fn adv_q39_low_heavy_is_bounded_explained_and_repeatable() {
    let mut m = base();
    m.low_minus_mid_db = 10.0;
    let first = analyse(&m, MasterContext::default());
    let second = analyse(&m, MasterContext::default());
    assert_eq!(first, second);
    assert!(first.suggestions.len() <= MAX_SUGGESTIONS);
    let low = first
        .suggestions
        .iter()
        .find(|s| s.kind == SuggestionKind::LowExcess)
        .expect("low suggestion");
    assert!(low.reason.contains("10.0"));
    let chain = first.conservative.expect("candidate");
    let def = chain.recipe.def();
    assert_eq!(chain.values.len(), def.controls.len());
    for (value, control) in chain.values.iter().zip(def.controls) {
        assert!(*value >= control.min.min(control.max) && *value <= control.max.max(control.min));
    }
}

#[test]
fn adv_q39_spectrally_different_inputs_differ() {
    let mut dark = base();
    dark.high_minus_mid_db = -30.0;
    let mut low = base();
    low.low_minus_mid_db = 10.0;
    let a = analyse(&dark, MasterContext::default());
    let b = analyse(&low, MasterContext::default());
    assert_ne!(a.suggestions[0].kind, b.suggestions[0].kind);
}

#[test]
fn adv_q39_controlled_master_gets_no_limiter_or_drive() {
    let mut m = base();
    m.crest_db = 6.0;
    m.sample_peak_dbfs = -0.6;
    m.low_minus_mid_db = 10.0;
    let ctx = MasterContext {
        existing_limiter: true,
        existing_dynamics: true,
    };
    assert_eq!(bounded_drive_db(&m, ctx), 0.0);
    let proposal = analyse(&m, ctx);
    for chain in [&proposal.conservative, &proposal.alternate]
        .into_iter()
        .flatten()
    {
        assert!(!recipe_has_limiter(chain.recipe));
    }
}

#[test]
fn adv_q39_clipped_input_gets_no_drive_and_warning() {
    let mut m = base();
    m.clipped_runs = 4;
    assert_eq!(bounded_drive_db(&m, MasterContext::default()), 0.0);
    let proposal = analyse(&m, MasterContext::default());
    assert!(proposal.notes.iter().any(|n| n.contains("clipped")));
}

#[test]
fn adv_q39_rejecting_one_move_rebuilds_the_surviving_chain() {
    let mut m = base();
    m.high_minus_mid_db = -30.0;
    m.sample_peak_dbfs = -0.2;
    let proposal = analyse(&m, MasterContext::default());
    for kind in [SuggestionKind::DarkTop, SuggestionKind::PeakControl] {
        assert!(proposal.suggestions.iter().any(|s| s.kind == kind));
    }
    // The same mix without the dark top is what rejecting that move must give.
    let mut plain = m.clone();
    plain.high_minus_mid_db = -10.0;
    let expected = analyse(&plain, MasterContext::default());
    assert_ne!(proposal.conservative, expected.conservative);
    let kept = without_rejected(proposal, &[SuggestionKind::DarkTop]);
    assert_eq!(kept.suggestions, expected.suggestions);
    assert_eq!(kept.conservative, expected.conservative);
    assert_eq!(kept.alternate, expected.alternate);
}

#[test]
fn adv_q39_rejected_suggestion_removes_its_chain() {
    let mut m = base();
    m.low_minus_mid_db = 10.0;
    let proposal = analyse(&m, MasterContext::default());
    assert!(proposal.conservative.is_some());
    let kept = without_rejected(proposal, &[SuggestionKind::LowExcess]);
    assert!(
        kept.suggestions
            .iter()
            .all(|s| s.kind != SuggestionKind::LowExcess)
    );
    for chain in [&kept.conservative, &kept.alternate].into_iter().flatten() {
        assert!(
            kept.suggestions
                .iter()
                .any(|s| s.kind.recipe() == chain.recipe)
        );
    }
    if kept.suggestions.is_empty() {
        assert!(kept.untouched_only());
        assert!(kept.notes.iter().any(|n| n.contains("rejected")));
    }
    let same = analyse(&m, MasterContext::default());
    assert_eq!(
        without_rejected(analyse(&m, MasterContext::default()), &[]),
        same
    );
}

#[test]
fn adv_q39_verify_backoff_is_bounded_and_explained() {
    let before = base();
    let mut hit = base();
    hit.crest_db = before.crest_db - 5.0;
    let (drive, notes) = verify_backoff(2.0, &hit, &before, -1.0);
    assert!((drive - 1.5).abs() < 1e-6);
    assert!(notes.iter().any(|n| n.contains("transients")));
    let (zero, notes) = verify_backoff(0.0, &hit, &before, -1.0);
    assert_eq!(zero, 0.0);
    assert!(notes.iter().any(|n| n.contains("integrity")));
    let (same, ok) = verify_backoff(1.0, &before, &before, -1.0);
    assert_eq!(same, 1.0);
    assert!(ok[0].contains("verified"));
    let mut loud = base();
    loud.sample_peak_dbfs = 0.0;
    let (_, peak) = verify_backoff(1.0, &loud, &before, -1.0);
    assert!(peak.iter().any(|n| n.contains("dBFS, not true peak")));
}

#[test]
fn adv_q39_reference_match_is_attenuation_only() {
    let (mix, reference) = match_trims_db(-14.0, -20.02);
    assert!(mix <= 0.0 && reference == 0.0);
    assert!((mix + 6.02).abs() < 0.02);
    let (mix, reference) = match_trims_db(-20.0, -14.0);
    assert!(mix == 0.0 && reference < 0.0);
}

#[test]
fn adv_q39_sustained_candidate_reduction_backs_off_even_with_intact_crest() {
    let before = base();
    let mut achieved = before.clone();
    achieved.reduction_frames = 19_199;
    assert!(matches!(
        verify_candidate(1.0, &achieved, &before, -1.0),
        Verification::Verified { .. }
    ));
    achieved.reduction_frames += 1;
    let Verification::Retry { drive_db, notes } = verify_candidate(1.0, &achieved, &before, -1.0)
    else {
        panic!("400 ms of sustained gain reduction must back off");
    };
    assert_eq!(drive_db, 0.5);
    assert!(notes.iter().any(|note| note.contains("sustained")));
    assert!(matches!(
        verify_candidate(0.0, &achieved, &before, -1.0),
        Verification::Failed { .. }
    ));
}
