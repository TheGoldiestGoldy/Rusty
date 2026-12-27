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
fn adv_q39_partial_reference_or_sparse_tone_marks_uncertainty() {
    let mut reference = base();
    reference.region = true;
    let lines = compare_reference(&base(), &reference);
    assert!(
        lines
            .iter()
            .any(|l| l.contains("reference covers only part"))
    );
    reference.region = false;
    reference.tonal_windows = MIN_GATED_WINDOWS - 1;
    let lines = compare_reference(&base(), &reference);
    assert!(lines.iter().any(|l| l.contains("too few loud passages")));
    assert!(lines.iter().any(|l| l.starts_with("loudness:")));
    assert_eq!(lines.len(), 2);
}

#[test]
fn adv_q39_too_few_measured_windows_prevent_moves_even_with_loudness() {
    let mut m = base();
    m.low_minus_mid_db = 12.0;
    m.gated_windows = MIN_GATED_WINDOWS - 1;
    let proposal = analyse(&m, MasterContext::default());
    assert!(proposal.suggestions.is_empty());
    assert!(proposal.untouched_only());
    assert!(proposal.notes.iter().any(|n| n.contains("too short")));
}

#[test]
fn adv_q39_low_excess_requires_crossing_both_cutoffs() {
    let mut m = base();
    m.low_minus_mid_db = LOW_MINUS_MID_MAX_DB;
    m.tonal_windows = MIN_GATED_WINDOWS;
    assert!(analyse(&m, MasterContext::default()).untouched_only());
    m.low_minus_mid_db += 0.1;
    let proposal = analyse(&m, MasterContext::default());
    assert_eq!(proposal.suggestions[0].kind, SuggestionKind::LowExcess);
    assert!(proposal.conservative.is_some());
    m.tonal_windows -= 1;
    assert!(analyse(&m, MasterContext::default()).untouched_only());
}

#[test]
fn adv_q39_dark_and_harsh_are_mutually_exclusive() {
    for (db, kind) in [
        (-30.0, SuggestionKind::DarkTop),
        (4.0, SuggestionKind::HarshTop),
    ] {
        let mut m = base();
        m.high_minus_mid_db = db;
        let proposal = analyse(&m, MasterContext::default());
        assert_eq!(proposal.suggestions.len(), 1);
        assert_eq!(proposal.suggestions[0].kind, kind);
    }
}

#[test]
fn adv_q39_controlled_audio_alone_prevents_limiter() {
    let mut m = base();
    m.crest_db = 7.9;
    m.sample_peak_dbfs = -0.5;
    m.low_minus_mid_db = 9.0;
    let ctx = MasterContext::default();
    assert_eq!(bounded_drive_db(&m, ctx), 0.0);
    let proposal = analyse(&m, ctx);
    assert!(proposal.untouched_only());
    assert!(
        proposal
            .notes
            .iter()
            .any(|n| n.contains("already controlled"))
    );
}

#[test]
fn adv_q39_clipped_input_is_never_offered_a_limiter() {
    let mut m = base();
    m.clipped_runs = 4;
    m.low_minus_mid_db = 10.0;
    m.high_minus_mid_db = -30.0;
    let proposal = analyse(&m, MasterContext::default());
    assert_eq!(proposal.suggestions.len(), 2);
    assert!(proposal.untouched_only());
    assert!(proposal.notes.iter().any(|n| n.contains("clipped mix")));
    let rebuilt = without_rejected(proposal, &[SuggestionKind::LowExcess]);
    assert!(rebuilt.untouched_only());
}

// Coverage for the bound: four moves trigger at once and only three are kept.
#[test]
fn adv_q39_simultaneous_triggers_stop_at_the_suggestion_bound() {
    let mut m = base();
    m.low_minus_mid_db = 10.0;
    m.high_minus_mid_db = 4.0;
    m.sample_peak_dbfs = -0.2;
    m.crest_db = 20.0;
    let proposal = analyse(&m, MasterContext::default());
    assert_eq!(proposal.suggestions.len(), MAX_SUGGESTIONS);
    let kinds: Vec<_> = proposal.suggestions.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        [
            SuggestionKind::LowExcess,
            SuggestionKind::HarshTop,
            SuggestionKind::PeakControl,
        ]
    );
}

#[test]
fn adv_q39_a_single_clipped_run_disables_peak_control() {
    let mut m = base();
    m.sample_peak_dbfs = 0.0;
    let ctx = MasterContext::default();
    assert_eq!(
        analyse(&m, ctx).suggestions[0].kind,
        SuggestionKind::PeakControl
    );
    m.clipped_runs = 1;
    let proposal = analyse(&m, ctx);
    assert_eq!(bounded_drive_db(&m, ctx), 0.0);
    assert!(proposal.suggestions.is_empty());
    assert!(proposal.untouched_only());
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
fn adv_q39_rejecting_two_moves_is_idempotent() {
    let mut m = base();
    m.low_minus_mid_db = 9.0;
    m.high_minus_mid_db = -30.0;
    let proposal = analyse(&m, MasterContext::default());
    assert_eq!(proposal.suggestions.len(), 2);
    let rejected = [SuggestionKind::LowExcess, SuggestionKind::DarkTop];
    let kept = without_rejected(proposal, &rejected);
    assert!(kept.untouched_only());
    assert!(kept.suggestions.is_empty());
    assert_eq!(without_rejected(kept.clone(), &rejected), kept);
}

#[test]
fn adv_q39_backoff_only_beyond_crest_tolerance() {
    let before = base();
    let mut hit = base();
    hit.crest_db -= VERIFY_MAX_CREST_LOSS_DB;
    assert_eq!(verify_backoff(0.25, &hit, &before, -1.0).0, 0.25);
    hit.crest_db -= 0.01;
    let (drive, notes) = verify_backoff(0.25, &hit, &before, -1.0);
    assert_eq!(drive, 0.0);
    assert!(notes.iter().any(|n| n.contains("transients")));
}

#[test]
fn adv_q39_equal_or_broken_reference_is_untrimmed() {
    for level in [-12.0, f64::NAN, f64::NEG_INFINITY, f64::INFINITY] {
        assert_eq!(match_trims_db(-12.0, level), (0.0, 0.0));
        assert_eq!(match_trims_db(level, -12.0), (0.0, 0.0));
    }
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
