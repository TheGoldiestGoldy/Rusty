// SPDX-License-Identifier: GPL-3.0-or-later
use super::AlignedTap;
use crate::StereoFrame;

/// A block whose sample values name the project frame they belong to.
fn block(start: u64, latency: u64) -> Vec<StereoFrame> {
    (start..start + 256)
        .map(|frame| {
            let value = frame as f32 - latency as f32;
            StereoFrame {
                left: value,
                right: value,
            }
        })
        .collect()
}

#[test]
fn mix_mf02_tap_maps_node_latency_to_project_frames_once() {
    let mut tap = AlignedTap::new(0..600).expect("range");
    let mut seen = Vec::new();
    // The block at 256 arrives twice and must count once.
    for start in [0, 256, 256, 512, 768] {
        tap.block(start, 221, &block(start, 221), &mut |first, samples| {
            assert_eq!(first, seen.len() as u64);
            seen.extend(samples.iter().map(|sample| sample.left));
        });
    }
    assert_eq!(seen, (0..600).map(|frame| frame as f32).collect::<Vec<_>>());
    assert!(tap.complete());
}

#[test]
fn mix_mf02_tap_rejects_a_partial_replay() {
    let mut tap = AlignedTap::new(0..600).expect("range");
    tap.block(0, 0, &block(0, 0), &mut |_, _| {});
    tap.block(128, 0, &block(128, 0), &mut |_, _| {});
    assert!(!tap.complete());
}

#[test]
fn mix_mf02_tap_marks_a_skipped_block_incomplete() {
    assert!(AlignedTap::new(5..5).is_none());
    let mut tap = AlignedTap::new(100..900).expect("range");
    let mut delivered = 0;
    for start in [0, 512, 768] {
        tap.block(start, 0, &block(start, 0), &mut |_, samples| {
            delivered += samples.len()
        });
    }
    assert_eq!(delivered, 544);
    assert_eq!(tap.lost(), 256);
    assert!(!tap.complete());
}

#[test]
fn mix_mf02_tap_skips_a_preroll_longer_than_one_block() {
    let latency = crate::offline::OFFLINE_BLOCK as u64 + 221;
    let mut tap = AlignedTap::new(0..600).expect("range");
    let mut seen = Vec::new();
    for start in (0..2_048).step_by(256) {
        tap.block(
            start,
            latency,
            &block(start, latency),
            &mut |first, samples| {
                assert_eq!(first, seen.len() as u64);
                seen.extend(samples.iter().map(|sample| sample.left));
            },
        );
    }
    assert_eq!(seen, (0..600).map(|frame| frame as f32).collect::<Vec<_>>());
    assert_eq!(tap.lost(), 0);
    assert!(tap.complete());
}

#[test]
fn mix_mf02_node_taps_refuse_unknown_lost_or_changed_delay() {
    let block: [crate::StereoFrame; 4] = [Default::default(); 4];
    let frames = Some((&block[..], &block[..]));
    let mut ignore = |_: u64, _: &[crate::StereoFrame]| {};

    let mut taps = super::NodeTaps::new(0..8).expect("range");
    let mut post = Vec::new();
    for start in [0, 4, 8] {
        taps.block(
            start,
            Some((0, 2)),
            frames,
            &mut ignore,
            &mut |first: u64, samples: &[crate::StereoFrame]| post.push((first, samples.len())),
        );
    }
    assert!(taps.complete());
    assert_eq!(post, [(0, 2), (2, 4), (6, 2)]);

    // One unknown node, lost block or moved delay spoils the scan for good,
    // even when later blocks cover every frame.
    for (latency, samples) in [(None, frames), (Some((0, 2)), None), (Some((0, 3)), frames)] {
        let mut taps = super::NodeTaps::new(0..8).expect("range");
        let mut other = |_: u64, _: &[crate::StereoFrame]| {};
        taps.block(0, Some((0, 2)), frames, &mut ignore, &mut other);
        taps.block(4, latency, samples, &mut ignore, &mut other);
        for start in [4, 8] {
            taps.block(start, Some((0, 2)), frames, &mut ignore, &mut other);
        }
        assert!(!taps.complete());
    }
}

#[test]
fn mix_mf02_spoiled_tap_stays_incomplete() {
    let mut tap = AlignedTap::new(0..256).expect("range");
    tap.block(0, 0, &block(0, 0), &mut |_, _| {});
    assert!(tap.complete());
    tap.spoil();
    assert!(!tap.complete());
    // Feeding the same frames again must not restore the claim.
    tap.block(0, 0, &block(0, 0), &mut |_, _| {});
    assert!(!tap.complete());
}
