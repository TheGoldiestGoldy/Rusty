// SPDX-License-Identifier: GPL-3.0-or-later
#[test]
fn mix_mf02_nested_pre_fader_wet_path_counts_once() {
    use crate::graph::{GraphBuilder, NodeSpec, Source};
    // Track 1 reaches the master directly at `dry`, and through two nested buses
    // from a pre-fader send at `wet`.
    let master = |fader: f32, dry: Option<f32>, wet: Option<f32>| {
        let tone = Source::Tone {
            frequency_hz: 440.0,
            phase: 0.0,
        };
        let mut track = NodeSpec::audio(1, tone);
        track.gain = fader;
        let mut builder = GraphBuilder::new(48_000);
        builder
            .add_node(track)
            .add_node(NodeSpec::returns(2))
            .add_node(NodeSpec::returns(3))
            .add_node(NodeSpec::master(9));
        if let Some(gain) = dry {
            builder.route(1, 9, gain);
        }
        if let Some(gain) = wet {
            builder.route_pre_fader(1, 2, gain);
        }
        builder.route(2, 3, 1.0);
        builder.route(3, 9, 1.0);
        let graph = builder.build().unwrap();
        let mut out = Vec::new();
        let render =
            crate::offline::render_offline_aligned(graph, 0..9_600, &[], false, |samples| {
                out.extend_from_slice(samples);
                Ok::<_, ()>(())
            });
        assert!(render.is_ok());
        out
    };
    let reference = master(1.0, Some(0.5), None);
    assert_eq!(reference.len(), 9_600 * 2);
    assert!(reference.iter().any(|sample| sample.abs() > 0.01));
    // The fader is really down on the direct path.
    assert!(
        master(0.0, Some(0.5), None)
            .iter()
            .all(|sample| *sample == 0.0)
    );
    for (name, other) in [
        ("wet", master(0.0, None, Some(0.5))),
        ("both", master(1.0, Some(0.25), Some(0.25))),
    ] {
        assert_eq!(other.len(), reference.len(), "{name}");
        let matches = other
            .iter()
            .zip(&reference)
            .all(|(a, b)| (a - b).abs() < 1.0e-6);
        assert!(matches, "{name} differs from the direct path");
    }
}

#[test]
fn mix_mf02_block_hook_covers_preroll_once() {
    use crate::graph::{GraphBuilder, NodeSpec, Source};
    let graph = |latency: usize| {
        let mut builder = GraphBuilder::new(48_000);
        for (id, declared) in [(1, 0), (2, latency)] {
            let tone = Source::Tone {
                frequency_hz: 48_000.0 / 442.0,
                phase: 0.0,
            };
            let mut node = NodeSpec::audio(id, tone);
            node.latency_samples = declared;
            builder.add_node(node);
        }
        builder.add_node(NodeSpec::master(9));
        builder.route(1, 9, 0.25);
        builder.route(2, 9, 0.25);
        builder.build().unwrap()
    };
    // The hooked (start, frames) pairs and the delivered samples.
    let run = |latency: usize| {
        let mut blocks = Vec::new();
        let mut out = Vec::new();
        let render = crate::offline::render_offline_aligned_blocks(
            graph(latency),
            0..9_600,
            &[],
            false,
            |start, frames, _| blocks.push((start, frames)),
            |samples, _| {
                out.extend_from_slice(samples);
                Ok::<_, ()>(())
            },
        );
        assert!(render.is_ok());
        (blocks, out)
    };
    let block = run(0).0[0].1;
    for latency in [221, block + 221] {
        let (blocks, out) = run(latency);
        let mut next = 0_u64;
        for (start, frames) in blocks {
            assert_eq!(start, next, "latency {latency}");
            next += frames as u64;
        }
        // Preroll is shown once, on top of the requested range.
        assert_eq!(next, 9_600 + latency as u64);
        assert_eq!(out.len(), 9_600 * 2);
        let mut plain = Vec::new();
        let render = crate::offline::render_offline_aligned(
            graph(latency),
            0..9_600,
            &[],
            false,
            |samples| {
                plain.extend_from_slice(samples);
                Ok::<_, ()>(())
            },
        );
        assert!(render.is_ok());
        assert_eq!(out, plain);
    }
}

#[test]
fn mix_mf02_antiphase_tracks_null_and_each_counts_once() {
    use crate::graph::{GraphBuilder, NodeSpec, Source};
    // Master peak of one rendered window, with one equal tone track per route gain.
    let peak = |gains: &[f32]| {
        let mut builder = GraphBuilder::new(48_000);
        for (id, _) in (1..).zip(gains) {
            let tone = Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            };
            builder.add_node(NodeSpec::audio(id, tone));
        }
        builder.add_node(NodeSpec::master(9));
        for (id, &gain) in (1..).zip(gains) {
            builder.route(id, 9, gain);
        }
        let graph = builder.build().unwrap();
        let mut out = Vec::new();
        let render =
            crate::offline::render_offline_aligned(graph, 0..9_600, &[], false, |samples| {
                out.extend_from_slice(samples);
                Ok::<_, ()>(())
            });
        assert!(render.is_ok());
        let mut scan = super::Scan::new(&[0, 9_600]).expect("edges");
        scan.push(&out, true);
        assert!(scan.complete());
        scan.windows()[0].peak().expect("peak")
    };
    let one = peak(&[0.25]);
    assert!(one > 0.01, "control track is silent: {one}");
    let same = peak(&[0.25, 0.25]);
    assert!((same - 2.0 * one).abs() < 1.0e-6, "{same} against {one}");
    let opposed = peak(&[0.25, -0.25]);
    assert!(opposed < 1.0e-6, "anti-phase left {opposed}");
}

#[test]
fn mix_mf02_declared_latency_branch_is_compensated_at_the_master() {
    use crate::graph::{GraphBuilder, NodeSpec, Source};
    // 221 frames is half a period of this tone, so compensating the delay flips polarity.
    let peak = |latency: usize, second: f32| {
        let mut builder = GraphBuilder::new(48_000);
        for (id, declared) in [(1, 0), (2, latency)] {
            let tone = Source::Tone {
                frequency_hz: 48_000.0 / 442.0,
                phase: 0.0,
            };
            let mut node = NodeSpec::audio(id, tone);
            node.latency_samples = declared;
            builder.add_node(node);
        }
        builder.add_node(NodeSpec::master(9));
        builder.route(1, 9, 0.25);
        builder.route(2, 9, second);
        let graph = builder.build().unwrap();
        let mut out = Vec::new();
        let render =
            crate::offline::render_offline_aligned(graph, 0..9_600, &[], false, |samples| {
                out.extend_from_slice(samples);
                Ok::<_, ()>(())
            });
        assert!(render.is_ok());
        let mut scan = super::Scan::new(&[0, 4_800, 9_600]).expect("edges");
        scan.push(&out, true);
        assert!(scan.complete());
        // The second window is clear of any start-of-render ramp.
        scan.windows()[1].peak().expect("peak")
    };
    // With no declared delay the two branches simply add or cancel.
    let doubled = peak(0, 0.25);
    assert!(doubled > 0.01, "control is silent: {doubled}");
    assert!(peak(0, -0.25) < 1.0e-6);
    // A one-frame alignment error would leave about 0.7 % of the doubled level.
    let same = peak(221, 0.25);
    assert!(same < 0.005 * doubled, "{same} against {doubled}");
    let opposed = peak(221, -0.25);
    assert!(
        (opposed - doubled).abs() < 0.005 * doubled,
        "{opposed} against {doubled}"
    );
}

#[test]
fn mix_mf02_one_frame_render_matches_the_block_render() {
    use crate::graph::{GraphBuilder, NodeSpec, Source};
    let graph = || {
        let mut builder = GraphBuilder::new(48_000);
        for (id, latency) in [(1, 0), (2, 221)] {
            let tone = Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            };
            let mut node = NodeSpec::audio(id, tone);
            node.latency_samples = latency;
            builder.add_node(node);
        }
        builder.add_node(NodeSpec::master(9));
        builder.route(1, 9, 0.25);
        builder.route(2, 9, 0.125);
        builder.build().unwrap()
    };
    let (mut tapped, mut out, mut loudest) = (graph(), [crate::StereoFrame::ZERO], 0.0_f32);
    let (index, latency) = tapped.capture_node(2).expect("node 2");
    for frame in 0..221 {
        tapped.render_block(frame, &mut out);
        let node = tapped.capture_block(index, 1)[0].left * 0.125;
        assert!((out[0].left - node).abs() < 1e-6, "frame {frame}");
        loudest = loudest.max(node.abs());
    }
    assert!(latency == 221 && loudest > 0.0);
    let (mut next, mut calls) = (0_u64, 0);
    let (mut pre, mut post) = (Vec::new(), Vec::new());
    let done = crate::offline::render_offline_node_tap(
        graph(),
        index,
        0..48_000,
        &[],
        false,
        |from,
         _: &crate::graph::AudioGraph,
         spans: Option<(&[crate::StereoFrame], &[crate::StereoFrame])>| {
            assert_eq!(from, next, "tap frame repeated or lost");
            let (early, late) = spans.expect("tapped call");
            pre.extend_from_slice(early);
            post.extend_from_slice(late);
            (next, calls) = (post.len() as u64, calls + 1);
        },
        |_: &[f32], _: Option<&crate::graph::AudioGraph>| Ok::<(), ()>(()),
    );
    assert!(done.is_ok() && calls > 1 && next >= 48_000);
    // No inserts on this node, so PreFx carries the same frames as PostFx.
    assert_eq!(pre.len(), post.len());
    for (frame, (early, late)) in pre.iter().zip(&post).enumerate() {
        assert!((early.left - late.left).abs() < 1e-6, "frame {frame}");
    }
    let mut direct = graph();
    for (frame, got) in post.iter().enumerate() {
        direct.render_block(frame as u64, &mut out);
        assert!(
            (got.left - direct.capture_block(index, 1)[0].left).abs() < 1e-6,
            "frame {frame}"
        );
    }
    let render = |step: usize| {
        let mut out = Vec::new();
        let mut next = 0_u64;
        let rendered = crate::offline::render_offline_aligned_stepped(
            graph(),
            1_000..1_600,
            &[],
            false,
            step,
            |from, frames, _| {
                assert_eq!(from, next, "render frame repeated or lost");
                assert!(frames <= step);
                next += frames as u64;
            },
            |samples, _| {
                out.extend(samples.iter().map(|sample| sample.to_bits()));
                Ok::<_, ()>(())
            },
        );
        assert!(rendered.is_ok());
        // Preroll and the 221 frames of delay are rendered too.
        assert!(next >= 1_600 + 221);
        out
    };
    let whole = render(usize::MAX);
    assert_eq!(whole.len(), 1_200);
    assert!(whole.iter().any(|&bits| f32::from_bits(bits) != 0.0));
    assert_eq!(render(1), whole);
}

#[test]
fn mix_mf02_node_capture_reports_incomplete() {
    let graph = || {
        let mut builder = crate::graph::GraphBuilder::new(48_000);
        builder.add_node(crate::graph::NodeSpec::master(9));
        builder.build().unwrap()
    };
    let run = |cancel: bool, delay: Option<(u64, u64)>| {
        let request = crate::mix_scan::NodeRequest {
            node: graph().capture_node(9).unwrap().0,
            frames: 0..4_800,
            setup: &[],
        };
        crate::mix_scan::capture_node(
            graph(),
            request,
            &std::sync::atomic::AtomicBool::new(cancel),
            |_| delay,
            &mut |_: u64, _: &[crate::StereoFrame]| {},
            &mut |_: u64, _: &[crate::StereoFrame]| {},
        )
    };
    assert!(run(false, Some((0, 0))));
    assert!(!run(false, None) && !run(true, Some((0, 0))));
}

#[test]
fn mix_mf02_unknown_node_tap_reads_nothing() {
    use crate::graph::{GraphBuilder, NodeSpec, Source};
    let mut builder = GraphBuilder::new(48_000);
    let tone = Source::Tone {
        frequency_hz: 440.0,
        phase: 0.0,
    };
    builder.add_node(NodeSpec::audio(1, tone));
    builder.add_node(NodeSpec::master(9));
    builder.route(1, 9, 0.25);
    let (mut calls, mut tapped) = (0, 0);
    let done = crate::offline::render_offline_node_tap(
        builder.build().unwrap(),
        99,
        0..4_800,
        &[],
        false,
        |_, _, spans| {
            calls += 1;
            tapped += usize::from(spans.is_some());
        },
        |_, _| Ok::<(), ()>(()),
    );
    assert!(done.is_ok() && calls > 0 && tapped == 0);
}

#[test]
fn mix_mf02_capture_node_delivers_the_whole_range_or_says_incomplete() {
    use crate::graph::{GraphBuilder, NodeSpec, Source};
    use std::sync::atomic::AtomicBool;
    let build = || {
        let mut builder = GraphBuilder::new(48_000);
        let tone = Source::Tone {
            frequency_hz: 440.0,
            phase: 0.0,
        };
        builder.add_node(NodeSpec::audio(1, tone));
        builder.add_node(NodeSpec::master(9));
        builder.route(1, 9, 0.25);
        builder.build().unwrap()
    };
    let run = |node: usize, cancelled: bool| {
        let (mut pre, mut post) = (0, 0);
        let complete = super::capture_node(
            build(),
            super::NodeRequest {
                node,
                frames: 0..4_800,
                setup: &[],
            },
            &AtomicBool::new(cancelled),
            |graph| graph.node_tap_delays(node),
            &mut |_, frames| pre += frames.len(),
            &mut |_, frames| post += frames.len(),
        );
        (complete, pre, post)
    };
    let (index, _) = build().capture_node(1).expect("audio node");
    assert_eq!(run(index, false), (true, 4_800, 4_800));
    assert!(!run(index, true).0);
    assert!(!run(99, false).0);
}

#[test]
fn mix_mf02_master_capture_keeps_over_scale_after_gain() {
    use crate::graph::{GraphBuilder, NodeSpec, Source};
    let render = |gain: f32| {
        let mut builder = GraphBuilder::new(48_000);
        for id in 1..=32 {
            let tone = Source::Tone {
                frequency_hz: 440.0,
                phase: 0.0,
            };
            builder.add_node(NodeSpec::audio(id, tone));
        }
        let mut master = NodeSpec::master(99);
        master.gain = gain;
        builder.add_node(master);
        for id in 1..=32 {
            builder.route(id, 99, 1.0);
        }
        let graph = builder.build().unwrap();
        let (index, latency) = graph.capture_node(99).expect("master");
        assert_eq!(latency, 0);
        let mut captured = Vec::new();
        let rendered = crate::offline::render_offline_aligned_stepped(
            graph,
            1_000..1_600,
            &[],
            false,
            crate::graph::MAX_BLOCK,
            |from, frames, graph| {
                let begin = from.max(1_000);
                let end = (from + frames as u64).min(1_600);
                if begin < end {
                    let block = graph.capture_block(index, frames);
                    let offset = (begin - from) as usize;
                    let count = (end - begin) as usize;
                    captured.extend(block[offset..offset + count].iter().map(|frame| frame.left));
                }
            },
            |_, _| Ok::<_, ()>(()),
        );
        assert!(rendered.is_ok());
        captured
    };
    let (full, half) = (render(1.0), render(0.5));
    assert_eq!((full.len(), half.len()), (600, 600));
    // Over-scale samples reach the tap uncorrected, with the master gain applied.
    assert!(half.iter().any(|sample| sample.abs() > 1.0));
    for (full, half) in full.iter().zip(&half) {
        assert!((full * 0.5 - half).abs() < 1e-4, "{half} against {full}");
    }
}

#[test]
fn mix_mf02_synthetic_gap_adds_no_valid_frames() {
    let mut scan = super::Coverage::default();
    scan.push(&[0.5; 8], true);
    scan.push(&[0.0; 4], false);
    scan.push(&[], false);
    assert_eq!((scan.seen, scan.valid), (6, 4));
}

#[test]
fn mix_mf02_bar_windows_keep_evidence_on_its_own_bar() {
    let mut scan = super::Scan::new(&[10, 14, 16]).expect("edges");
    // One block crosses the bar line.
    let mut block = [0.25_f32; 12];
    block[8..].copy_from_slice(&[0.5, -0.75, 0.5, 0.5]);
    scan.push(&block, true);
    let bars = scan.windows();
    assert_eq!((bars[0].peak(), bars[1].peak()), (Some(0.25), Some(0.75)));
    assert_eq!(bars[0].mean_square(), Some(0.0625));
    assert!(scan.complete());
}

#[test]
fn mix_mf02_partial_broken_or_overrun_pass_is_not_complete() {
    let scan = |samples: &[f32]| {
        let mut scan = super::Scan::new(&[0, 4]).expect("edges");
        scan.push(samples, true);
        (scan.complete(), scan.windows()[0].peak())
    };
    assert_eq!(scan(&[0.5; 6]), (false, None));
    assert_eq!(scan(&[f32::NAN; 8]), (false, None));
    assert_eq!(scan(&[0.5; 10]), (false, Some(0.5)));
    assert!(super::Scan::new(&[4, 4]).is_none());
    assert!(super::Scan::new(&[4]).is_none());
}

#[test]
fn mix_mf02_raw_flags_count_broken_and_over_full_scale_samples() {
    let mut scan = super::Scan::new(&[0, 2, 4]).expect("edges");
    scan.push(&[f32::NAN, 1.5, f32::INFINITY, -1.25], true);
    scan.push(&[1.0, -1.0, 0.5, 0.5], true);
    let broken = super::Flags {
        non_finite: 2,
        over: 2,
    };
    assert_eq!(scan.windows()[0].flags(), broken);
    assert_eq!(scan.windows()[0].peak(), None);
    assert_eq!(scan.windows()[1].flags(), super::Flags::default());
    // A synthetic gap is not raw audio, so it raises no flag.
    let mut gap = super::Scan::new(&[0, 1]).expect("edges");
    gap.push(&[f32::NAN, 2.0], false);
    assert_eq!(gap.windows()[0].flags(), super::Flags::default());
}

#[test]
fn mix_mf02_tiled_and_continuous_passes_agree() {
    let samples: Vec<f32> = (0..96_000)
        .flat_map(|frame| {
            let level: f32 = if frame < 48_000 { 0.5 } else { 0.125 };
            let value = level * (frame as f32 * 0.13).sin();
            [value, -0.5 * value]
        })
        .collect();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let run = |tile: usize| {
        let report = super::measure(&[0, 48_000, 96_000], scan_key(1), &cancel, |sink| {
            samples
                .chunks(tile * 2)
                .try_for_each(|block| sink(block, true))
        })
        .expect("report");
        let bars = report.windows(&scan_key(1)).expect("current");
        bars.iter()
            .map(|bar| {
                (
                    bar.lufs().expect("lufs"),
                    bar.peak().expect("peak"),
                    bar.true_peak().expect("true peak"),
                )
            })
            .collect::<Vec<_>>()
    };
    let db = |a: f32, b: f32| (20.0 * (a / b).log10()).abs();
    let whole = run(96_000);
    for tile in [221, 4_096] {
        for (a, b) in whole.iter().zip(run(tile)) {
            assert!((a.0 - b.0).abs() < 0.01, "{tile}: loudness");
            assert!(db(a.1, b.1) < 0.01, "{tile}: peak");
            assert!(db(a.2, b.2) < 0.01, "{tile}: true peak");
        }
    }
}

#[test]
fn mix_mf02_trial_gap_refuses_protection() {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    // A 1 kHz tone in two half-second bars. `gain` scales only the second bar.
    let pass = |edges: [_; 3], content, gain: f32, real: bool| {
        let samples: Vec<f32> = (0..48_000_u32)
            .flat_map(|frame| {
                let level = if frame < 24_000 { 0.25 } else { 0.25 * gain };
                let sample = (frame as f32 * std::f32::consts::TAU / 48.0).sin() * level;
                [sample, sample]
            })
            .collect();
        super::measure(&edges, scan_key(content), &cancel, |sink| {
            sink(&samples[..48_000], true)?;
            sink(&samples[48_000..], real)
        })
        .expect("report")
    };
    let bars = [0, 24_000, 48_000];
    let base = pass(bars, 1, 1.0, true);
    let trial = pass(bars, 2, 1.0, true);
    let (now, tried) = (scan_key(1), scan_key(2));
    let kept = |other: &super::Report| base.protects(&now, other, &tried, &[0], &[(0, 1)]);
    assert!(kept(&trial));
    // A stale baseline key or a report for another trial proves nothing.
    assert!(!base.protects(&scan_key(3), &trial, &tried, &[0], &[(0, 1)]));
    assert!(!base.protects(&now, &trial, &scan_key(3), &[0], &[(0, 1)]));
    // A lost block refuses, even when the protected bar was seen in full.
    let lost = pass(bars, 2, 1.0, false);
    assert!(!base.protects(&now, &lost, &tried, &[0], &[]));
    let lost_base = pass(bars, 1, 1.0, false);
    assert!(!lost_base.protects(&now, &trial, &tried, &[0], &[]));
    // Bars must be the same bars, and a check must name something real.
    assert!(!kept(&pass([0, 23_000, 48_000], 2, 1.0, true)));
    assert!(!base.protects(&now, &trial, &tried, &[], &[]));
    assert!(!base.protects(&now, &trial, &tried, &[2], &[]));
    assert!(!base.protects(&now, &trial, &tried, &[], &[(0, 2)]));
    // A quieter second bar breaks both that bar and the step into it.
    let quieter = pass(bars, 2, 0.5, true);
    assert!(base.protects(&now, &quieter, &tried, &[0], &[]));
    assert!(!base.protects(&now, &quieter, &tried, &[1], &[]));
    assert!(!base.protects(&now, &quieter, &tried, &[], &[(0, 1)]));
    // A bar compared with itself has no step, so it proves nothing.
    assert!(!base.protects(&now, &quieter, &tried, &[], &[(1, 1)]));
    // A pair listed backwards is refused, even when nothing changed.
    assert!(!base.protects(&now, &trial, &tried, &[], &[(1, 0)]));
}

fn scan_key(content: u64) -> daw_core::mix_plan::ScanKey {
    use daw_core::mix_plan::{ScanKey, Scope};
    let scope = Scope::new(daw_core::RecipeTarget::Master, None).expect("scope");
    ScanKey::new(scope, content, 48_000).expect("key")
}

#[test]
fn mix_mf02_lost_block_is_not_a_whole_pass() {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let pass = |second_real: bool| {
        super::measure(&[0, 2, 4], scan_key(1), &cancel, |sink| {
            sink(&[0.5; 4], true)?;
            sink(&[0.0; 4], second_real)
        })
        .expect("report")
    };
    let whole = pass(true);
    assert!(whole.complete(&scan_key(1)));
    assert!(!whole.complete(&scan_key(2)));
    let lost = pass(false);
    assert!(!lost.complete(&scan_key(1)));
    let bars = lost.windows(&scan_key(1)).expect("bars");
    assert_eq!((bars[0].peak(), bars[1].peak()), (Some(0.5), None));
}

#[test]
fn mix_mf02_failed_render_returns_no_evidence() {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let outcome = super::measure(&[0, 4], scan_key(1), &cancel, |sink| {
        sink(&[0.5; 4], true)?;
        Err("media changed during the render".to_string())
    });
    assert!(matches!(outcome, Err(super::Stopped::Render(_))));
}

#[test]
fn mix_mf02_stale_key_refuses_the_evidence() {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let report = super::measure(&[0, 2], scan_key(1), &cancel, |sink| sink(&[0.5; 4], true))
        .expect("report");
    assert!(report.windows(&scan_key(1)).is_some());
    assert!(report.windows(&scan_key(2)).is_none());
}

#[test]
fn mix_mf02_cancelled_pass_returns_no_evidence() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let cancel = AtomicBool::new(false);
    let mut blocks = 0;
    let outcome = super::measure(&[0, 8], scan_key(1), &cancel, |sink| {
        for _ in 0..4 {
            sink(&[0.5; 4], true)?;
            blocks += 1;
            cancel.store(true, Ordering::Relaxed);
        }
        Ok(())
    });
    assert!(matches!(outcome, Err(super::Stopped::Cancelled)));
    assert_eq!(blocks, 1);
}

#[test]
fn mix_mf02_true_peak_sees_between_the_samples() {
    // A quarter-rate sine sampled 45 degrees away from its crests.
    let samples: Vec<f32> = (0..4_800)
        .flat_map(|frame| {
            let value = if frame % 4 < 2 { 0.7 } else { -0.7 };
            [value, value]
        })
        .collect();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let report = super::measure(&[0, 4_800], scan_key(1), &cancel, |sink| {
        sink(&samples, true)
    })
    .expect("report");
    let bar = &report.windows(&scan_key(1)).expect("current")[0];
    assert_eq!(bar.peak(), Some(0.7));
    assert!(bar.true_peak().expect("true peak") > 0.9);
    assert!(!bar.true_peak_is_lower_bound());
}

#[test]
fn mix_mf02_bar_edge_adds_no_true_peak() {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let samples = vec![0.7_f32; 28_800];
    let edges = [0, 4_800, 9_600, 14_400];
    let report =
        super::measure(&edges, scan_key(1), &cancel, |sink| sink(&samples, true)).expect("report");
    let bar = &report.windows(&scan_key(1)).expect("current")[1];
    assert!((bar.true_peak().expect("true peak") - 0.7).abs() < 0.01);
}

#[test]
fn mix_mf02_loudness_stays_on_its_own_bar() {
    // A quarter-rate square, 20 dB louder in the first bar than in the second.
    let samples: Vec<f32> = (0..48_000)
        .flat_map(|frame| {
            let level: f32 = if frame < 24_000 { 0.5 } else { 0.05 };
            let value = if frame % 4 < 2 { level } else { -level };
            [value, value]
        })
        .collect();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let edges = [0, 24_000, 48_000];
    let report =
        super::measure(&edges, scan_key(1), &cancel, |sink| sink(&samples, true)).expect("report");
    let bars = report.windows(&scan_key(1)).expect("current");
    let loud = bars[0].lufs().expect("loud");
    let quiet = bars[1].lufs().expect("quiet");
    assert!((loud - quiet - 20.0).abs() < 0.5);
}

#[test]
fn mix_mf02_gap_leaks_no_true_peak_into_neighbour() {
    // The tone starts at zero, so the gap before it adds no step of its own.
    let tone: Vec<f32> = (0..4_800)
        .flat_map(|frame| {
            let value = 0.2 * (std::f32::consts::TAU * frame as f32 / 100.0).sin();
            [value, value]
        })
        .collect();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let report = super::measure(&[0, 4_800, 9_600], scan_key(1), &cancel, |sink| {
        sink(&[4.0; 4_800], false)?;
        sink(&[f32::NAN; 4_800], true)?;
        sink(&tone, true)
    })
    .expect("report");
    let bars = report.windows(&scan_key(1)).expect("current");
    assert_eq!(bars[0].true_peak(), None);
    assert!((bars[1].true_peak().expect("true peak") - 0.2).abs() < 0.01);
    assert!(bars[1].true_peak_is_lower_bound());
}

#[test]
fn mix_mf02_nonzero_gap_edges_add_no_true_peak() {
    // A level held up to a gap and resumed after it: both edges are steps only
    // because the gap is fed to the filter as zeros. The outer bars keep the
    // start and end of the pass away from the two bars under test.
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let edges = [0, 4_800, 9_600, 14_400, 19_200, 24_000];
    let report = super::measure(&edges, scan_key(1), &cancel, |sink| {
        sink(&[0.7; 19_200], true)?;
        sink(&[0.0; 9_600], false)?;
        sink(&[0.7; 19_200], true)
    })
    .expect("report");
    let bars = report.windows(&scan_key(1)).expect("current");
    for bar in [1, 3] {
        let peak = bars[bar].true_peak().expect("true peak");
        assert!((peak - 0.7).abs() < 0.01, "bar {bar}: {peak}");
    }
}

#[test]
fn mix_mf02_tiled_feed_matches_continuous_feed() {
    // Tile edges fall inside sine cycles, loudness blocks and the bar edge.
    let samples: Vec<f32> = (0..48_000)
        .flat_map(|frame| {
            let level: f32 = if frame < 24_000 { 0.5 } else { 0.05 };
            let value = level * (std::f32::consts::TAU * frame as f32 / 37.0).sin();
            [value, value]
        })
        .collect();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let edges = [0, 24_000, 48_000];
    let whole =
        super::measure(&edges, scan_key(1), &cancel, |sink| sink(&samples, true)).expect("report");
    let expected = whole.windows(&scan_key(1)).expect("current");
    for frames in [1, 221, 512, 4_096] {
        let tiled = super::measure(&edges, scan_key(1), &cancel, |sink| {
            for tile in samples.chunks(frames * 2) {
                sink(tile, true)?;
            }
            Ok(())
        })
        .expect("report");
        let actual = tiled.windows(&scan_key(1)).expect("current");
        for bar in [0, 1] {
            let (a, b) = (&actual[bar], &expected[bar]);
            let lufs = a.lufs().expect("tiled") - b.lufs().expect("whole");
            assert!(lufs.abs() < 0.01, "{frames} frames, bar {bar}: {lufs} LU");
            let peak = a.peak().expect("tiled") / b.peak().expect("whole");
            assert!(
                (20.0 * peak.log10()).abs() < 0.01,
                "{frames} frames, bar {bar}"
            );
            let true_peak = a.true_peak().expect("tiled") / b.true_peak().expect("whole");
            assert!(
                (20.0 * true_peak.log10()).abs() < 0.01,
                "{frames} frames, bar {bar}"
            );
        }
    }
}
