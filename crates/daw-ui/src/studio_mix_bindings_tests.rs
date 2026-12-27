// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[test]
fn mix_mf01_master_scan_key_changes_with_each_input() {
    let key = |content, region, rate| master_scan_key(content, region, rate).expect("key");
    let base = key(7, None, 48_000);
    assert_eq!(base, key(7, None, 48_000));
    assert_ne!(base, key(8, None, 48_000));
    assert_ne!(base, key(7, Some((0, 9_600)), 48_000));
    assert_ne!(base, key(7, None, 44_100));
    assert_eq!(
        master_scan_key(7, Some((0, 0)), 48_000),
        Err(Refusal::InvalidRange)
    );
    assert_eq!(
        master_scan_key(7, Some((9_600, 0)), 48_000),
        Err(Refusal::InvalidRange)
    );
}

#[test]
fn mix_mf01_master_scan_rejects_zero_rate() {
    assert_eq!(master_scan_key(7, None, 0), Err(Refusal::InvalidSampleRate));
}
