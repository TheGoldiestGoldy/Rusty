// SPDX-License-Identifier: GPL-3.0-or-later

//! Native compensation ownership, bound and opt-in release cost evidence.

use super::*;

#[test]
fn native_history_ownership_preserves_the_retiring_read_horizon() {
    const CAPACITY: usize = 1024;
    let frame = |i: usize| StereoFrame {
        left: i as f32 + 1.0,
        right: -(i as f32 + 1.0),
    };
    for (from, to) in [
        (0, 485),
        (485, 0),
        (485, 242),
        (242, 485),
        (485, 485),
        (0, 0),
    ] {
        for warm in [0, 17, 200, 600, 1500] {
            let mut old = DelayLine::new(from);
            old.reserve_native_history(CAPACITY);
            let mut next = DelayLine::new(to);
            next.reserve_native_history(CAPACITY);
            let mut old_ref = DelayLine::new(from);
            let mut new_ref = DelayLine::new(to);
            for i in 0..warm {
                old.process(frame(i));
                old_ref.process(frame(i));
                new_ref.process(frame(i));
            }
            let old_ring = old.buffer.as_ptr();
            let new_ring = next.buffer.as_ptr();
            next.adopt_native_history_from(&mut old, 485);
            assert_eq!(
                next.buffer.as_ptr(),
                old_ring,
                "transfer warmed ring ownership"
            );
            assert_eq!(
                old.buffer.as_ptr(),
                new_ring,
                "retiring buffer ownership remains distinct"
            );
            let fade = crate::engine::LIVE_SWAP_FADE_FRAMES as usize;
            for i in warm..warm + fade {
                assert_eq!(
                    old.process(frame(i)),
                    old_ref.process(frame(i)),
                    "old {from}→{to}, warm {warm}, frame {i}"
                );
                assert_eq!(
                    next.process(frame(i)),
                    new_ref.process(frame(i)),
                    "new {from}→{to}, warm {warm}, frame {i}"
                );
            }
            for i in warm + fade..warm + 2 * fade {
                assert_eq!(next.process(frame(i)), new_ref.process(frame(i)));
            }
            next.clear();
            new_ref.clear();
            for i in warm + 2 * fade..warm + 4 * fade {
                assert_eq!(
                    next.process(frame(i)),
                    new_ref.process(frame(i)),
                    "reset must ignore retained samples"
                );
            }
        }
    }
}

#[test]
fn incompatible_native_history_copies_only_the_target_horizon() {
    let frame = |i: usize| StereoFrame {
        left: i as f32 + 1.0,
        right: 0.125,
    };
    let mut old = DelayLine::new(0);
    old.reserve_native_history(4096);
    let mut next = DelayLine::new(485);
    next.reserve_native_history(8192);
    let mut reference = DelayLine::new(485);
    for i in 0..5000 {
        old.process(frame(i));
        reference.process(frame(i));
    }
    let original = old.buffer.as_ptr();
    next.adopt_native_history_from(&mut old, 485);
    assert_eq!(
        old.buffer.as_ptr(),
        original,
        "incompatible capacity is not swapped"
    );
    assert_eq!(
        next.valid_frames, 485,
        "do not bulk-copy the dormant reserve"
    );
    for i in 5000..5500 {
        assert_eq!(next.process(frame(i)), reference.process(frame(i)));
    }
}

#[test]
#[ignore = "opt-in release adoption memory/timing measurement"]
fn q15_native_compensation_adoption_probe() {
    use daw_core::{BuiltinEffect, BuiltinEffectKind, Project, Tempo, Track, TrackKind};
    use std::{sync::Arc, time::Instant};
    const RATE: u32 = 96_000;
    let frame_bytes = std::mem::size_of::<StereoFrame>();
    for (label, serial, effects_per, siblings) in [
        ("ordinary", 1_u32, 1_usize, 15_u32),
        ("dense", 4, 2, 28),
        ("high_end", 32, 8, 96),
    ] {
        let mut project = Project::new("route bound", Tempo::default());
        for id in 1..=serial {
            let mut track = Track::new(
                u64::from(id),
                "serial",
                if id == 1 {
                    TrackKind::Audio
                } else {
                    TrackKind::Group
                },
            );
            track.group_id = (id < serial).then_some(u64::from(id + 1));
            track.effects = (0..effects_per)
                .map(|_| BuiltinEffect::new(BuiltinEffectKind::Flanger))
                .collect();
            project.tracks.push(track);
        }
        for id in (serial + 1)..=(serial + siblings) {
            project
                .tracks
                .push(Track::new(u64::from(id), "parallel", TrackKind::Audio));
        }
        assert!(project.tracks.len() <= daw_core::session::MAX_TRACKS);
        project.validate_groups().expect("valid nested group chain");
        assert_eq!(
            project.group_ancestors(&project.tracks[0]).count(),
            serial as usize - 1
        );
        let dormant =
            serial as usize * effects_per * crate::beat_effects::flanger_reference_frames(RATE);
        let samples: Arc<[StereoFrame]> = vec![
            StereoFrame {
                left: 0.001,
                right: 0.001
            };
            dormant + 8192
        ]
        .into();
        let make = |through_zero: bool| {
            let mut builder = GraphBuilder::new(RATE);
            for id in 1..=serial {
                let mut node = if id == 1 {
                    NodeSpec::audio(id, Source::Silence)
                } else {
                    NodeSpec::returns(id)
                };
                let mut effects: Vec<_> = (0..effects_per)
                    .map(|_| BuiltinEffect::new(BuiltinEffectKind::Flanger))
                    .collect();
                if through_zero && id == 1 {
                    effects[0].beat.flanger.through_zero = true;
                }
                node.effects = EffectRack::prepare(&effects, RATE);
                builder.add_node(node);
                if id > 1 {
                    builder.route(id - 1, id, 1.0);
                }
            }
            let master = serial + siblings + 1;
            for id in (serial + 1)..master {
                builder.add_node(NodeSpec::audio(
                    id,
                    Source::Samples {
                        frames: samples.clone(),
                        start_frame: 0,
                    },
                ));
                builder.route(id, master, 1.0);
            }
            builder
                .add_node(NodeSpec::master(master))
                .route(serial, master, 1.0);
            builder.build().unwrap()
        };
        for retain in [true, false] {
            // Timing-only comparison: remove exactly the new dormant reserve
            // (old nominal-delay behavior) before any callbacks.
            let make_profile = |toggle| {
                let mut graph = make(toggle);
                if !retain {
                    for edge in &mut graph.edges {
                        if edge.delay.native_history != 0 {
                            edge.delay.native_history = 0;
                            edge.delay.buffer = vec![StereoFrame::ZERO; edge.delay.delay].into();
                        }
                    }
                }
                graph
            };
            let mut old = make_profile(false);
            let bytes = |graph: &AudioGraph| {
                graph
                    .edges
                    .iter()
                    .filter(|edge| edge.delay.native_history != 0)
                    .map(|edge| edge.delay.buffer.len() * frame_bytes)
                    .sum::<usize>()
            };
            let dormant_bytes = bytes(&old);
            let mut pcm = [StereoFrame::ZERO; MAX_BLOCK];
            let warm = (dormant + MAX_BLOCK).div_ceil(MAX_BLOCK) * MAX_BLOCK;
            for offset in (0..warm).step_by(MAX_BLOCK) {
                old.render_block(offset as u64, &mut pcm);
            }
            let retained = old
                .edges
                .iter()
                .map(|edge| edge.delay.valid_frames * frame_bytes)
                .sum::<usize>();
            let mut steady = Vec::new();
            let mut position = warm;
            for _ in 0..32 {
                let start = Instant::now();
                old.render_block(position as u64, &mut pcm);
                steady.push(start.elapsed().as_secs_f64() * 1000.0);
                position += MAX_BLOCK;
            }
            let mut adoption = Vec::new();
            let mut transition_adoption = Vec::new();
            for (i, toggle) in [false, false, false, true, false, true, false]
                .into_iter()
                .enumerate()
            {
                let mut next = make_profile(toggle);
                next.set_previous(&old.node_keys());
                let start = Instant::now();
                std::hint::black_box(next.adopt_state_from(&mut old));
                let ms = start.elapsed().as_secs_f64() * 1000.0;
                if i < 3 {
                    adoption.push(ms);
                } else {
                    transition_adoption.push(ms);
                }
                old = next;
                // Continue the adopted graph at the same project clock.
                old.render_block(position as u64, &mut pcm);
                position += MAX_BLOCK;
            }
            steady.sort_by(f64::total_cmp);
            eprintln!(
                "Q15 {label} retain={retain}: tracks={} serial={serial} effects/node={effects_per} sibling={siblings} dormant_frames={dormant} retained_bytes={retained} native_capacity_bytes={dormant_bytes} steady_min_ms={:.4} steady_median_ms={:.4} steady_max_ms={:.4} same_mode_adopt_ms={adoption:?} toggle_adopt_ms={transition_adoption:?}",
                serial + siblings,
                steady[0],
                steady[steady.len() / 2],
                steady[steady.len() - 1]
            );
        }
    }
}

#[test]
fn flanger_swap_history_is_bounded_to_competing_audio_routes() {
    use daw_core::{BuiltinEffect, BuiltinEffectKind};
    let make = |with_flanger, through_zero| {
        let mut builder = GraphBuilder::new(96_000);
        let mut affected = NodeSpec::audio(1, Source::Silence);
        if with_flanger {
            let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
            flanger.beat.flanger.through_zero = through_zero;
            affected.effects = EffectRack::prepare(&[flanger], 96_000);
        }
        builder
            .add_node(affected)
            .add_node(NodeSpec::audio(2, Source::Silence))
            .add_node(NodeSpec::audio(3, Source::Silence))
            .add_node(NodeSpec::returns(4))
            .add_node(NodeSpec::master(9));
        builder
            .route(1, 9, 1.0)
            .route(2, 9, 1.0)
            .route(3, 4, 1.0)
            .route(4, 9, 1.0);
        builder.build().unwrap()
    };
    for (with_flanger, through_zero) in [(false, false), (true, false), (true, true)] {
        let graph = make(with_flanger, through_zero);
        let expected = if with_flanger {
            crate::beat_effects::flanger_reference_frames(96_000)
        } else {
            0
        };
        for edge in &graph.edges {
            let from = graph.nodes[edge.source].id;
            let to = graph.nodes[edge.destination].id;
            let retained = if to == 9 && from != 1 { expected } else { 0 };
            assert_eq!(
                edge.delay.delay_samples(),
                if through_zero { retained } else { 0 }
            );
            assert!(
                edge.delay.taps.is_none(),
                "native-only graph has no dynamic tap planner"
            );
            assert_eq!(edge.delay.buffer.len(), retained, "{from}→{to}");
            assert_eq!(edge.delay.native_history, retained, "{from}→{to}");
        }
    }
}
