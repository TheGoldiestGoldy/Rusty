// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

fn suggestion(kind: SuggestionKind) -> Suggestion {
    Suggestion {
        kind,
        title: "test move",
        reason: String::new(),
        tradeoff: "none",
        confidence: Confidence::Medium,
        amount: 0.25,
    }
}

#[test]
fn adv_q39_rejecting_one_move_rebuilds_the_surviving_chain() {
    let kinds = [
        SuggestionKind::LowExcess,
        SuggestionKind::HarshTop,
        SuggestionKind::PeakControl,
    ];
    // No chain was built for the third move, as when two recipes fill both slots.
    let proposal = Proposal {
        drive_db: 0.0,
        skip_limiters: false,
        suggestions: kinds.into_iter().map(suggestion).collect(),
        notes: Vec::new(),
        conservative: None,
        alternate: None,
        coverage_label: String::new(),
    };
    let kept = without_rejected(proposal.clone(), &kinds[..2]);
    assert_eq!(kept.suggestions.len(), 1);
    let chain = kept.conservative.expect("surviving move needs a chain");
    assert_eq!(chain.recipe, SuggestionKind::PeakControl.recipe());
    assert_eq!(chain.values.len(), chain.recipe.def().controls.len());

    // Rejecting every move keeps untouched playback as the only outcome.
    let none = without_rejected(proposal, &kinds);
    assert!(none.suggestions.is_empty());
    assert!(none.untouched_only());
}

#[test]
fn adv_q39_rebuilding_never_adds_a_forbidden_limiter() {
    let kinds = [
        SuggestionKind::DarkTop,
        SuggestionKind::LowExcess,
        SuggestionKind::PeakControl,
    ];
    let proposal = Proposal {
        drive_db: 0.0,
        skip_limiters: true,
        suggestions: kinds.into_iter().map(suggestion).collect(),
        notes: Vec::new(),
        conservative: None,
        alternate: None,
        coverage_label: String::new(),
    };
    for rejected in kinds {
        let kept = without_rejected(proposal.clone(), &[rejected]);
        // Every recipe here limits, so the rebuild must leave no chain at all.
        assert_eq!(kept.suggestions.len(), 2);
        assert!(kept.untouched_only());
        for chain in kept.conservative.iter().chain(kept.alternate.iter()) {
            assert!(!recipe_has_limiter(chain.recipe));
        }
    }
}
