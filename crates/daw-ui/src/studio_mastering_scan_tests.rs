// SPDX-License-Identifier: GPL-3.0-or-later

#[test]
fn mix_mf02_nonzero_start_keeps_signal_on_its_bar() {
    let key = || crate::studio::studio_mix_bindings::master_scan_key(1, None, 48_000).expect("key");
    let edges = super::scan_edges(4_800, 9_600, |bar| Some(bar * 9_600)).expect("edges");
    assert_eq!(edges, [4_800, 9_600, 14_400]);
    let samples: Vec<f32> = (4_800..14_400_u64)
        .flat_map(|frame| [if frame < 9_600 { 0.0 } else { 0.5 }; 2])
        .collect();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let report = daw_engine::mix_scan::measure(&edges, key(), &cancel, |sink| sink(&samples, true))
        .expect("report");
    let windows = report.windows(&key()).expect("current report");
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].peak(), Some(0.0));
    assert_eq!(windows[1].peak(), Some(0.5));
}
#[test]
fn mix_mf02_scan_edges_start_at_the_render_start() {
    let bar = |index: u64| Some(index * 4_800);
    assert_eq!(
        super::scan_edges(7_200, 9_600, bar),
        Some(vec![7_200, 9_600, 14_400, 16_800])
    );
    assert_eq!(
        super::scan_edges(4_800, 4_800, bar),
        Some(vec![4_800, 9_600])
    );
    assert_eq!(super::scan_edges(4_800, 0, bar), None);
    assert_eq!(super::scan_edges(u64::MAX, 2, bar), None);
    assert_eq!(super::scan_edges(0, 9_600, |_| Some(0)), None);
    assert_eq!(super::scan_edges(0, 9_600, |_| None), None);
    // The bar limit counts the render's own bars, not bars from the song start.
    let bars = |bar: u64| Some(bar * 9_600);
    let late = (super::super::studio_mastering_scan::MAX_SCAN_BARS + 10) * 9_600;
    assert_eq!(
        super::scan_edges(late + 4_800, 9_600, bars),
        Some(vec![late + 4_800, late + 9_600, late + 14_400])
    );
    let longest = super::super::studio_mastering_scan::MAX_SCAN_BARS * 9_600;
    assert!(super::scan_edges(0, longest, bars).is_some());
    assert_eq!(super::scan_edges(0, longest + 1, bars), None);
}

#[test]
fn mix_mf02_uneven_bars_keep_edge_frames_on_their_own_bar() {
    let key = || crate::studio::studio_mix_bindings::master_scan_key(1, None, 48_000).expect("key");
    // Bar lengths of 9_600, 4_800 and 7_200 frames, as tempo changes leave them.
    let bars = |bar: u64| {
        Some(match bar {
            0 => 0,
            1 => 9_600,
            _ => 14_400 + (bar - 2) * 7_200,
        })
    };
    let edges = super::scan_edges(0, 21_600, bars).expect("edges");
    assert_eq!(edges, [0, 9_600, 14_400, 21_600]);
    // Marks on the last frame of bar one and the first frame of bar three.
    let samples: Vec<f32> = (0..21_600_u64)
        .flat_map(|frame| {
            let value = match frame {
                9_599 => 0.5,
                14_400 => 0.25,
                _ => 0.125,
            };
            [value; 2]
        })
        .collect();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let report = daw_engine::mix_scan::measure(&edges, key(), &cancel, |sink| sink(&samples, true))
        .expect("report");
    let windows = report.windows(&key()).expect("current report");
    assert_eq!(windows.len(), 3);
    assert_eq!(windows[0].peak(), Some(0.5));
    assert_eq!(windows[1].peak(), Some(0.125));
    assert_eq!(windows[2].peak(), Some(0.25));
}

#[test]
fn mix_mf02_scan_passage_refuses_changed_inputs() {
    use daw_core::mastering_assist::Measurements;

    let passage = super::ScanPassage {
        generation: 7,
        start: 4_800,
        frames: 9_600,
        rate: 48_000,
        region: true,
        song_frames: 96_000,
    };
    let measured = Measurements {
        analysed_frames: 9_600,
        sample_rate: 48_000,
        region: true,
        song_frames: 96_000,
        ..Default::default()
    };
    assert!(passage.matches(7, &measured));
    assert!(!passage.matches(8, &measured));
    for changed in [
        Measurements {
            analysed_frames: 9_599,
            ..measured.clone()
        },
        Measurements {
            sample_rate: 44_100,
            ..measured.clone()
        },
        Measurements {
            region: false,
            ..measured.clone()
        },
        Measurements {
            song_frames: 95_999,
            ..measured.clone()
        },
    ] {
        assert!(!passage.matches(7, &changed));
    }
    // A song length shorter than the passage counts as the passage length.
    let short_song = super::ScanPassage {
        song_frames: 0,
        ..passage
    };
    let whole = Measurements {
        song_frames: 9_600,
        ..measured
    };
    assert!(short_song.matches(7, &whole));
}

#[test]
fn mix_mf02_equal_length_regions_have_different_keys() {
    let key = |start| {
        crate::studio::studio_mix_bindings::master_scan_key(1, Some((start, 9_600)), 48_000)
            .expect("key")
    };
    assert_ne!(key(0), key(9_600));
    assert_eq!(key(9_600), key(9_600));
}

#[test]
fn mix_mf02_randomized_source_does_not_repeat() {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let keyed = |rate| {
        crate::studio::studio_mix_bindings::master_scan_key(1, Some((0, 2)), rate).expect("key")
    };
    let key = || keyed(48_000);
    let pass = |samples: [f32; 4]| {
        daw_engine::mix_scan::measure(&[0, 2], key(), &cancel, |sink| sink(&samples, true))
            .expect("report")
    };
    let first = pass([0.5, 0.5, 0.25, 0.25]);
    assert!(first.repeats(&pass([0.5, 0.5, 0.25, 0.25]), &key()));
    assert!(!first.repeats(&pass([0.25, 0.25, 0.5, 0.5]), &key()));
    // A stale key or a pass with a gap proves nothing, even on equal samples.
    assert!(!first.repeats(&pass([0.5, 0.5, 0.25, 0.25]), &keyed(44_100)));
    let gap = daw_engine::mix_scan::measure(&[0, 2], key(), &cancel, |sink| {
        sink(&[0.5, 0.5, 0.25, 0.25], false)
    })
    .expect("report");
    assert!(!first.repeats(&gap, &key()));
    assert!(!gap.repeats(&gap, &key()));
}
