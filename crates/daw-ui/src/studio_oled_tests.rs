// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
#[test]
fn oled_uses_only_unclaimed_toolbar_space() {
    let ctx = eg_test_context();
    let creation = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut studio = Studio::new(&creation, None);
    // The COUNT/AUTO row shortened the wide toolbar, so the smallest
    // window that still has room for a 64 px scene is now 1864 px
    // (measured). 1883/1884 were the old boundary and are rechecked at
    // the new threshold.
    for width in [
        1920, 980, 1100, 1180, 1280, 1366, 1499, 1500, 1540, 1863, 1864, 1883, 1884,
    ] {
        let frame = studio.playhead_frame;
        let mut draw = || {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        Pos2::ZERO,
                        Vec2::new(width as f32, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    studio.begin_hover_help(ctx);
                    studio.studio_transport(ctx);
                    studio.finish_hover_help(ctx);
                },
            )
        };
        let _ = draw(); // settle egui sizing
        let output = draw();
        assert_eq!(frame, studio.playhead_frame);
        let slots: Vec<_> = output
            .shapes
            .iter()
            .filter(|s| {
                s.clip_rect.size() == Vec2::new(64., 24.) && matches!(s.shape, egui::Shape::Mesh(_))
            })
            .collect();
        assert_eq!(slots.len(), usize::from(width >= 1864), "width {width}");
        if let Some(slot) = slots.first() {
            let help = studio.hover_help.slot.unwrap().1;
            assert_eq!(help.width(), HOVER_HELP_MAX_W);
            assert!(slot.clip_rect.left() >= studio.top_bar_left_end + 4.);
            assert!(slot.clip_rect.right() <= help.left() - 4.);
        }
    }
}
#[test]
fn seeded_shuffle_visits_twenty_per_bag_without_repeating_the_seam() {
    for seed in 0..80 {
        let mut state = OledState::new(seed);
        let mut prior = None;
        for _ in 0..2 {
            let mut seen = std::collections::HashSet::new();
            for _ in 0..20 {
                let scene = state.bag[state.index];
                assert_ne!(prior, Some(scene));
                assert!(seen.insert(scene));
                prior = Some(scene);
                state.advance(0.);
            }
        }
    }
}

#[test]
fn bar_idle_loop_and_fast_tempo_boundaries() {
    let mut state = OledState::new(42);
    assert!(state.pose(0., None, false, false).2);
    state.pose(3.99, None, false, false);
    assert_eq!(state.index, 0);
    assert_eq!(state.pose(4., None, false, false), (0., 0., true));
    assert_eq!(state.index, 1);
    assert_eq!(
        state.pose(5., Some((3, 0.25)), false, false),
        (0.25, 1., false)
    );
    state.pose(16., Some((3, 0.98)), false, false);
    assert_eq!(state.index, 1);
    state.pose(16.1, Some((4, 0.01)), false, false);
    assert_eq!(state.index, 2);
    state.pose(16.2, Some((5, 0.02)), false, false);
    assert_eq!(state.index, 2);
    state.pose(16.5, Some((5, 0.85)), false, false);
    state.pose(16.6, Some((6, 0.03)), false, false);
    assert_eq!(state.index, 3);
    state.pose(17., Some((6, 0.99)), false, false);
    state.pose(17.5, Some((6, 0.01)), false, false);
    assert_eq!(state.index, 4);
    state.pose(18., None, false, false);
    assert_eq!(state.index, 4);
}

#[test]
fn visibility_gaps_and_seeks_do_not_advance_the_scene() {
    let mut state = OledState::new(42);
    state.observe_frame(5, 3, Some(1.0));
    state.pose(1.0, Some((4, 0.95)), false, false);
    state.observe_frame(7, 3, Some(1.1)); // Hidden or recording during frame 6.
    assert_eq!(state.pose(1.1, Some((5, 0.05)), false, false).1, 1.);
    assert_eq!(state.index, 0);

    state.observe_frame(8, 3, Some(1.2));
    state.pose(1.2, Some((5, 0.95)), false, false);
    state.observe_frame(9, 4, Some(1.3));
    assert_eq!(state.pose(1.3, Some((9, 0.05)), false, false).1, 1.);
    state.pose(1.4, Some((9, 0.60)), false, false);
    state.pose(1.5, Some((12, 0.60)), false, false);
    assert_eq!(state.index, 0);

    state.observe_frame(10, 4, Some(2.0)); // UI frames were suspended.
    assert_eq!(state.pose(2.0, Some((13, 0.1)), false, false).1, 1.);
    assert_eq!(state.index, 0);
    state.pose(2.1, Some((13, 0.9)), false, false);
    state.observe_frame(11, 4, Some(2.2));
    state.pose(2.2, Some((14, 0.1)), false, false);
    assert_eq!(state.index, 1);
}

#[test]
fn dense_scenes_and_fast_short_bars_use_a_slow_clock() {
    for scene in [OledScene::Moon, OledScene::Ripple, OledScene::Tunnel] {
        for bar_seconds in [0.05, 0.125, 2.] {
            let from = oled_motion_phase(scene, 0.95, 0.25, bar_seconds, true);
            let to = oled_motion_phase(scene, 0.02, 0.375, bar_seconds, true);
            assert_eq!((from, to), (0.125, 0.1875));
            assert_eq!(
                oled_motion_phase(scene, 0.36, 0.375, bar_seconds, false),
                0.36
            );
        }
    }
    for scene in OledScene::ALL {
        assert_eq!(oled_motion_phase(scene, 0.02, 0.375, 0.05, true), 0.1875);
    }
    assert_eq!(
        oled_motion_phase(OledScene::BeatCat, 0.9, 0.375, 2., true),
        0.9
    );
}

#[test]
fn still_and_timeout_hold_even_when_other_widgets_repaint() {
    let mut state = OledState::new(7);
    state.pose(1., None, true, false);
    let held = state.pose(61., None, false, false);
    assert!(!held.2);
    assert_eq!(state.pose(77., None, false, false), held);
    assert_eq!(state.pose(80., Some((7, 0.25)), true, true), held);
    assert_eq!(state.pose(82., Some((8, 0.8)), false, true), held);
    assert_eq!(state.index, 0);
    assert!(state.pose(83., None, true, false).2);
}

#[test]
fn all_twenty_move_and_join_through_one_dot_inside_the_slot() {
    let mut poses = std::collections::HashSet::new();
    for scene in OledScene::ALL {
        assert!(poses.insert(oled_scene(scene, 0.36, 1.)), "{scene:?}");
        let mut frames = std::collections::HashSet::new();
        for frame in 0..=120 {
            let phase = frame as f32 / 120.;
            let grid = oled_scene(scene, phase, 1.);
            let lit = grid.0.iter().flatten().filter(|v| **v != 0).count();
            assert!((1..=230).contains(&lit), "{scene:?} {phase} {lit}");
            frames.insert(grid);
            let mesh = oled_scene(scene, phase, phase).mesh(Pos2::ZERO, 1.);
            assert!(!mesh.indices.is_empty());
            assert!(
                mesh.vertices
                    .iter()
                    .all(|v| (0. ..=64.).contains(&v.pos.x) && (0. ..=24.).contains(&v.pos.y))
            );
            if frame == 0 {
                assert_eq!(mesh.vertices.len(), 4);
                assert_eq!(mesh.vertices[0].color, EG_AMBER);
            }
        }
        assert!(frames.len() >= 8, "{scene:?} has {} poses", frames.len());
    }
}

#[test]
fn physical_pixels_and_margins_survive_fractional_scaling() {
    for ppp in [1., 1.25, 1.5, 2.] {
        let gap = Rect::from_min_size(Pos2::new(1244.4, 10.), Vec2::new(108.6, 40.));
        let (rect, step) = oled_slot(gap, ppp).unwrap();
        assert!(gap.shrink(4.).contains_rect(rect));
        assert_eq!((step * ppp).fract(), 0.);
        assert_eq!((rect.min * ppp).round(), rect.min * ppp);
        assert!(oled_slot(gap.shrink(20.), ppp).is_none());
    }
}
#[test]
fn native_still_and_minimized_frames_do_not_schedule_idle_wakes() {
    let ctx = eg_test_context();
    let mut state = OledState::new(1);
    let mut draw = |now: f64, minimized: bool, still: bool| {
        let mut raw = egui::RawInput {
            time: Some(now),
            ..Default::default()
        };
        raw.viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .minimized = Some(minimized);
        ctx.style_mut(|style| style.animation_time = if still { 0. } else { 0.1 });
        let output = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                state.paint(
                    ui,
                    Rect::from_min_size(Pos2::new(100., 100.), Vec2::new(100., 40.)),
                    None,
                    4.0,
                    0,
                );
            });
        });
        let vertices = output.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Mesh(mesh) if s.clip_rect.size() == Vec2::new(64., 24.) => {
                Some(mesh.vertices.clone())
            }
            _ => None,
        });
        (
            vertices,
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
        )
    };
    for time in 0..4 {
        draw(time as f64, false, true);
    }
    let held = draw(5., false, true);
    assert!(held.0.is_some());
    assert_eq!(held.1, Duration::MAX);
    assert_eq!(held, draw(12., false, true));
    let animated = draw(13., false, false);
    assert_eq!(animated.1, OLED_IDLE_REPAINT);
    assert_ne!(animated.0, draw(14., false, false).0);
    assert_eq!(draw(17., false, false).1, OLED_TRANSITION_REPAINT);
    assert_eq!(draw(17.12, false, false).1, OLED_IDLE_REPAINT);
    draw(18., true, false);
    assert_eq!(draw(19., true, false), (None, Duration::MAX));
    draw(70., false, false);
    assert_eq!(draw(80., false, false).1, Duration::MAX);
}

#[test]
#[ignore = "manual OLED CPU paint measurement on an idle host"]
fn measure_oled_paint() {
    let ctx = eg_test_context();
    let mut costs = Vec::new();
    let mut state = OledState::new(42);
    for frame in 0..=100 {
        let _ = ctx.run(
            egui::RawInput {
                time: Some(frame as f64 / 30.),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let gap = Rect::from_min_size(Pos2::new(100., 100.), Vec2::new(108.6, 40.));
                    for index in 0..state.bag.len() {
                        state.index = index;
                        let start = Instant::now();
                        state.paint(ui, gap, Some((0, frame as f32 / 100.)), 4.0, 0);
                        if frame != 0 {
                            costs.push(start.elapsed());
                        }
                    }
                });
            },
        );
    }
    costs.sort_unstable();
    let n = costs.len();
    eprintln!(
        "OLED CPU paint {n} samples, median {:?}, p95 {:?}, p99 {:?}, max {:?}",
        costs[n / 2],
        costs[n * 95 / 100],
        costs[n * 99 / 100],
        costs[n - 1]
    );
    assert!(costs[n * 99 / 100] < Duration::from_millis(1));
}
