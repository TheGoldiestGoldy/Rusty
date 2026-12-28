// SPDX-License-Identifier: GPL-3.0-or-later

#[test]
fn mix_mf02_punch_loss_over_half_db_refuses() {
    let hit = |attack, body| Some(crate::mix_scan::onset::AttackBody { attack, body });
    let before = hit(0.5, 0.25);
    // A common gain change keeps the ratio; a softer attack alone does not.
    assert!(super::punch_kept(before, hit(0.25, 0.125)));
    assert!(super::punch_kept(before, hit(0.48, 0.25)));
    assert!(!super::punch_kept(before, hit(0.46, 0.25)));
    for bad in [
        None,
        hit(0.5, 0.0),
        hit(0.0, 0.25),
        hit(f32::NAN, 0.25),
        hit(f32::INFINITY, 0.25),
    ] {
        assert!(!super::punch_kept(before, bad));
        assert!(!super::punch_kept(bad, before));
    }
}
#[test]
fn mix_mf02_unrelated_section_refuses_moved_or_unknown() {
    assert!(super::unrelated_kept(Some(-20.0), Some(-19.95)));
    assert!(!super::unrelated_kept(Some(-20.0), Some(-19.85)));
    assert!(!super::unrelated_kept(Some(-20.0), None));
}
#[test]
fn mix_mf02_protected_transition_refuses_moved_or_unknown() {
    let keeps = |b| super::transition_kept([Some(-20.0), Some(-14.0)], [Some(-23.0), b]);
    assert!(keeps(Some(-17.0)) && !keeps(Some(-16.5)) && !keeps(None));
}
