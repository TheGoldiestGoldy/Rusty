// SPDX-License-Identifier: GPL-3.0-or-later
/// Unrelated active sections must move under 0.10 LU; an unknown reading refuses.
pub fn unrelated_kept(before: Option<f64>, after: Option<f64>) -> bool {
    matches!((before, after), (Some(b), Some(a)) if (a - b).abs() < 0.10)
}
/// Whether the loudness step between two spans survived a trial.
/// `before` and `after` hold the LUFS of the same two spans, earlier first.
/// The step may move by at most 0.25 LU. An unknown or non-finite value refuses.
pub fn transition_kept(before: [Option<f64>; 2], after: [Option<f64>; 2]) -> bool {
    let step = |[from, to]: [Option<f64>; 2]| to.zip(from).map(|(to, from)| to - from);
    step(before)
        .zip(step(after))
        .is_some_and(|(before, after)| (after - before).abs() <= 0.25)
}

/// A hit may lose at most 0.5 dB of attack against its body, so a common gain
/// change passes. A missing, silent or non-finite reading refuses.
pub fn punch_kept(
    before: Option<super::onset::AttackBody>,
    after: Option<super::onset::AttackBody>,
) -> bool {
    let punch = |hit: super::onset::AttackBody| {
        let db = 20.0 * (f64::from(hit.attack) / f64::from(hit.body)).log10();
        db.is_finite().then_some(db)
    };
    before
        .and_then(punch)
        .zip(after.and_then(punch))
        .is_some_and(|(before, after)| before - after <= 0.5)
}

#[cfg(test)]
#[path = "verify_tests.rs"]
mod tests;
