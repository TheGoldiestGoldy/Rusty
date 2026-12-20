// SPDX-License-Identifier: GPL-3.0-or-later
// The small toolbar OLED: one sparse, original dot-grid drawing at a time.
//
// This painter is deliberately independent of the audio graph. Musical phase
// selects the pose while playing, with slower motion for dense scenes and short bars.
// The stopped pose uses only egui's UI clock.

const OLED_IDLE_CYCLE: f64 = 4.0;
const OLED_IDLE_TIMEOUT: f64 = 60.0;
const OLED_SLOW_CYCLE: f64 = 2.0;
const OLED_IDLE_REPAINT: Duration = Duration::from_millis(250);
const OLED_TRANSITION_REPAINT: Duration = Duration::from_millis(34);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum OledScene {
    BeatCat,
    Fern,
    Tunnel,
    Orbit,
    PaperFan,
    Ripple,
    Loom,
    Moon,
    Staircase,
    Spirograph,
    Comet,
    Kite,
    Dominoes,
    Kaleidoscope,
    JumpRope,
    SeedPod,
    FoldedCube,
    Pendulums,
    Fireflies,
    Vinyl,
}

impl OledScene {
    const ALL: [Self; 20] = [
        Self::BeatCat,
        Self::Fern,
        Self::Tunnel,
        Self::Orbit,
        Self::PaperFan,
        Self::Ripple,
        Self::Loom,
        Self::Moon,
        Self::Staircase,
        Self::Spirograph,
        Self::Comet,
        Self::Kite,
        Self::Dominoes,
        Self::Kaleidoscope,
        Self::JumpRope,
        Self::SeedPod,
        Self::FoldedCube,
        Self::Pendulums,
        Self::Fireflies,
        Self::Vinyl,
    ];
}

struct OledState {
    bag: [OledScene; 20],
    index: usize,
    seed: u64,
    last_position: Option<(u64, f32)>,
    last_frame: Option<(u64, u64, Option<f64>)>,
    last_input: Option<f64>,
    idle_start: Option<f64>,
    transition: Option<f64>,
}

impl Default for OledState {
    fn default() -> Self {
        Self::new(0x52_55_53_54_59_4f_4c)
    }
}

impl OledState {
    fn new(seed: u64) -> Self {
        let mut state = Self {
            bag: OledScene::ALL,
            index: 0,
            seed,
            last_position: None,
            last_frame: None,
            last_input: None,
            idle_start: None,
            transition: None,
        };
        state.shuffle();
        state
    }

    fn next_random(&mut self) -> u64 {
        // SplitMix64 is deterministic, tiny and local to the UI decoration.
        self.seed = self.seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.seed;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn shuffle(&mut self) {
        for end in (1..self.bag.len()).rev() {
            let swap = self.next_random() as usize % (end + 1);
            self.bag.swap(end, swap);
        }
    }

    fn advance(&mut self, now: f64) {
        let previous = self.bag[self.index];
        self.index += 1;
        if self.index == self.bag.len() {
            self.shuffle();
            if self.bag[0] == previous {
                self.bag.swap(0, 1);
            }
            self.index = 0;
        }
        self.transition = Some(now);
    }

    // One position snapshot from the same LCD pass, including meter changes and
    // external clock. Only the stopped display needs to schedule its own frames.
    fn pose(
        &mut self,
        now: f64,
        position: Option<(u64, f32)>,
        input: bool,
        still: bool,
    ) -> (f32, f32, bool) {
        if input {
            self.last_input = Some(now);
        }
        let inactive = now - *self.last_input.get_or_insert(now) >= OLED_IDLE_TIMEOUT;
        if still || (inactive && position.is_none()) {
            self.reset_motion();
            return (0.36, 1.0, false);
        }
        let phase = if let Some((bar, phase)) = position {
            self.idle_start = None;
            // A one-bar loop can cross the downbeat without changing bar number.
            let boundary = self.last_position.is_some_and(|(last, prior)| {
                if last == bar {
                    prior > 0.75 && phase < 0.25
                } else {
                    phase < 0.5 && phase < prior
                }
            });
            if boundary && self.transition.is_none_or(|last| now - last >= 0.4) {
                self.advance(now);
            }
            self.last_position = position;
            phase
        } else {
            self.last_position = None;
            let elapsed = now - *self.idle_start.get_or_insert(now);
            if elapsed >= OLED_IDLE_CYCLE {
                self.advance(now);
                self.idle_start = Some(now);
                0.0
            } else {
                (elapsed / OLED_IDLE_CYCLE) as f32
            }
        };
        let reveal = self
            .transition
            .map_or(1.0, |start| ((now - start) / 0.09).clamp(0., 1.) as f32);
        (phase, reveal, position.is_none())
    }

    fn reset_motion(&mut self) {
        self.last_position = None;
        self.idle_start = None;
        self.transition = None;
    }

    fn observe_frame(&mut self, frame: u64, seek_revision: u64, playing_at: Option<f64>) {
        // Hidden layouts can skip paint, and a suspended window can stop running UI frames.
        if self
            .last_frame
            .is_some_and(|(last_frame, last_seek, last_playing_at)| {
                let resumed = playing_at
                    .zip(last_playing_at)
                    .is_some_and(|(now, last)| now - last > 0.5);
                frame.saturating_sub(last_frame) > 1 || seek_revision != last_seek || resumed
            })
        {
            self.reset_motion();
        }
        self.last_frame = Some((frame, seek_revision, playing_at));
    }

    fn paint(
        &mut self,
        ui: &egui::Ui,
        gap: Rect,
        position: Option<(u64, f32)>,
        bar_seconds: f64,
        seek_revision: u64,
    ) {
        let ppp = ui.ctx().pixels_per_point();
        let Some((rect, step)) = oled_slot(gap, ppp) else {
            return;
        };
        if !ui.is_rect_visible(rect) || ui.input(|i| i.viewport().minimized == Some(true)) {
            return;
        }
        let (time, input, focused) = ui.input(|i| (i.time, !i.events.is_empty(), i.focused));
        self.observe_frame(
            ui.ctx().cumulative_frame_nr(),
            seek_revision,
            position.map(|_| time),
        );
        let still = !focused || ui.ctx().style().animation_time <= 0.0;
        let (phase, reveal, repaint) = self.pose(time, position, input, still);
        let scene = self.bag[self.index];
        let moving = !still && (position.is_some() || repaint);
        let phase = oled_motion_phase(scene, phase, time, bar_seconds, moving);
        let grid = oled_scene(scene, phase, reveal);
        ui.painter_at(rect)
            .add(egui::Shape::mesh(grid.mesh(rect.min, step)));
        if repaint {
            let interval = if reveal < 1.0 {
                OLED_TRANSITION_REPAINT
            } else {
                OLED_IDLE_REPAINT
            };
            // egui subtracts the predicted frame time from delayed requests.
            let predicted = ui.input(|input| Duration::try_from_secs_f32(input.predicted_dt));
            ui.ctx()
                .request_repaint_after(interval + predicted.unwrap_or_default());
        }
    }
}

fn oled_motion_phase(
    scene: OledScene,
    phase: f32,
    now: f64,
    bar_seconds: f64,
    moving: bool,
) -> f32 {
    // Limit rapid brightness changes in dense scenes and preserve slow motion
    // even when very short bars wrap between consecutive UI frames.
    if moving
        && (bar_seconds < 1.0
            || matches!(
                scene,
                OledScene::Moon | OledScene::Ripple | OledScene::Tunnel
            ))
    {
        (now.rem_euclid(OLED_SLOW_CYCLE) / OLED_SLOW_CYCLE) as f32
    } else {
        phase
    }
}

fn oled_slot(gap: Rect, ppp: f32) -> Option<(Rect, f32)> {
    let room = gap.shrink(4.0);
    // Use whole physical pixels, with a full 64 × 24 point reservation even
    // at fractional scales. Rounding must not borrow from the margins.
    let pixels = ppp.floor();
    if room.width() < 64. || room.height() < 24. || pixels < 1. {
        return None;
    }
    let size = Vec2::new(64., 24.) * pixels;
    let origin = (gap.center() * ppp - size * 0.5).round();
    let rect = Rect::from_min_size(origin / ppp, size / ppp);
    room.contains_rect(rect).then_some((rect, pixels / ppp))
}

// One cell per dot. Batch adjacent cells of equal ink into a single quad.
#[derive(PartialEq, Eq, Hash)]
struct OledGrid([[u8; 64]; 24]);

impl OledGrid {
    fn dot(&mut self, x: f32, y: f32, ink: u8) {
        debug_assert!(x >= -0.49 && y >= -0.49);
        let (x, y) = (x.round() as usize, y.round() as usize);
        debug_assert!(x < 64 && y < 24);
        if let Some(cell) = self.0.get_mut(y).and_then(|row| row.get_mut(x)) {
            *cell = (*cell).max(ink);
        }
    }

    fn line(&mut self, (x, y): (f32, f32), (u, v): (f32, f32), ink: u8) {
        let n = (u - x).abs().max((v - y).abs()).ceil().max(1.) as usize;
        for i in 0..=n {
            let f = i as f32 / n as f32;
            self.dot(x + (u - x) * f, y + (v - y) * f, ink);
        }
    }

    fn ring(&mut self, x: f32, y: f32, rx: f32, ry: f32, ink: u8) {
        let n = (8. * rx.max(ry)).ceil().max(8.) as usize;
        for i in 0..n {
            let a = std::f32::consts::TAU * i as f32 / n as f32;
            self.dot(x + rx * a.cos(), y + ry * a.sin(), ink);
        }
    }

    fn path(&mut self, points: &[(f32, f32)], ink: u8) {
        for pair in points.windows(2) {
            self.line(pair[0], pair[1], ink);
        }
    }

    fn mesh(&self, origin: Pos2, step: f32) -> egui::Mesh {
        let colors = [EG_VOID, EG_EMBER.gamma_multiply(0.55), EG_EMBER, EG_AMBER];
        let mut mesh = egui::Mesh::default();
        for (y, row) in self.0.iter().enumerate() {
            let mut x = 0;
            while x < row.len() {
                let start = x;
                let ink = row[x];
                while x < row.len() && row[x] == ink {
                    x += 1;
                }
                if ink != 0 {
                    let min = origin + Vec2::new(start as f32, y as f32) * step;
                    mesh.add_colored_rect(
                        Rect::from_min_size(min, Vec2::new((x - start) as f32, 1.) * step),
                        colors[ink as usize],
                    );
                }
            }
        }
        mesh
    }
}

fn oled_scene(scene: OledScene, phase: f32, reveal: f32) -> OledGrid {
    use OledScene::*;
    use std::f32::consts::TAU;
    let mut g = OledGrid([[0; 64]; 24]);
    let t = phase * TAU;
    let (s, c) = t.sin_cos();
    match scene {
        BeatCat => {
            let y = 3. + (1. - (2. * t).cos());
            g.path(
                &[
                    (22., y + 11.),
                    (22., y - 1.),
                    (28., y + 3.),
                    (36., y + 3.),
                    (42., y - 1.),
                    (42., y + 11.),
                    (37., y + 15.),
                    (27., y + 15.),
                    (22., y + 11.),
                ],
                2,
            );
            for d in [-1., 1.] {
                let x = 32. + 4. * d;
                g.line((x, y + 7.), (x, y + 9.), 3);
                for i in [-1., 1.] {
                    g.line(
                        (32. + d * 8., y + 11. + i),
                        (32. + d * 15., y + 11. + 2. * i),
                        1,
                    );
                }
            }
            g.path(&[(30., y + 11.), (32., y + 12.), (34., y + 11.)], 3);
        }
        Fern => {
            let spread = 7. - 4. * c;
            g.line((32., 22.), (32., 2.), 2);
            for i in 0..3 {
                let y = 20. - i as f32 * 6.;
                for d in [-1., 1.] {
                    let x = 32. + d * (spread - i as f32);
                    g.line((32., y), (x, y - 5.), 2);
                    g.line((x, y - 5.), (x + 3. * d, y - 6.), 1);
                    g.dot(x, y - 5., 3);
                }
            }
        }
        Tunnel => {
            for i in 0..3 {
                let r = ((i as f32 + phase) / 3.).powi(2);
                let (x, y) = (2. + 21. * r, 1. + 8. * r);
                g.path(
                    &[
                        (32. - x, 12. - y),
                        (32. + x, 12. - y),
                        (32. + x, 12. + y),
                        (32. - x, 12. + y),
                        (32. - x, 12. - y),
                    ],
                    if i % 2 == 0 { 1 } else { 2 },
                );
            }
            g.dot(32., 12., 3);
        }
        Orbit => {
            for i in 0..144 {
                let (y, x) = (TAU * i as f32 / 144.).sin_cos();
                g.dot(32. + 20. * x, 12. + 5. * y + 4. * s * x, 1);
            }
            for d in [-1., 1.] {
                g.ring(
                    32. + d * 20. * c,
                    12. + d * (5. * s + 4. * s * c),
                    1.,
                    1.,
                    3,
                );
            }
            g.ring(32., 12., 2., 2., 2);
        }
        PaperFan => {
            for i in -2..=2 {
                let angle = i as f32 * (0.36 - 0.3 * c);
                g.line(
                    (32., 21.),
                    (32. + 20. * angle.sin(), 21. - 19. * angle.cos()),
                    2,
                );
            }
            g.dot(32., 21., 3);
        }
        Ripple => {
            let wave = (phase - 0.32).max(0.) / 0.68;
            g.dot(32., 2. + 14. * (phase / 0.32).min(1.).powi(2), 3);
            g.line((13., 16.), (51., 16.), 1);
            for delay in [0., 0.25, 0.5] {
                let r = 18. * (wave - delay);
                if r > 0. {
                    g.ring(32., 16., r, r * 0.18, 2);
                }
            }
        }
        Loom => {
            for pin in 0..7 {
                let x = 14. + pin as f32 * 6.;
                for y in (3..=21).step_by(2) {
                    g.dot(x, y as f32, 1);
                }
            }
            for i in 0..=48 {
                let x = i as f32;
                for row in 0..3 {
                    let y = 6. + 6. * row as f32;
                    g.dot(
                        8. + x,
                        y + 2. * (x * TAU / 12. + t + row as f32 * TAU / 2.).sin(),
                        2,
                    );
                }
            }
            g.dot(32. + 24. * s, 12. + 2. * c, 3);
        }
        Moon => {
            for i in -8..=8 {
                let y = i as f32;
                let x = (64. - y * y).sqrt();
                g.line((31. + c * x, 12. + y), (31. + x, 12. + y), 2);
            }
            g.dot(46. + 5. * s, 7. + 2. * c, 3);
            g.dot(16., 17., 1);
        }
        Staircase => {
            for i in 0..4 {
                let x = 12. + 8. * i as f32;
                let y = 20. - 3. * i as f32;
                g.path(&[(x, y), (x + 8., y), (x + 8., y - 3.)], 2);
            }
            g.line((44., 8.), (52., 8.), 2);
            g.line((44., 8.), (12., 20.), 1);
            let q = (6. * phase).min(12. * (1. - phase));
            let hop = if phase < 2. / 3. {
                3. * (q * TAU * 0.5).sin().abs()
            } else {
                0.
            };
            g.ring(12. + 8. * q, 17. - 3. * q - hop, 1.5, 1.5, 3);
        }
        Spirograph => {
            for i in 0..=120 {
                let a = t - i as f32 * 0.048;
                let r = 0.68 + 0.32 * (3. * a).cos();
                g.dot(
                    32. + 18. * r * a.cos(),
                    12. + 10. * r * a.sin(),
                    if i == 0 {
                        3
                    } else if i > 60 {
                        1
                    } else {
                        2
                    },
                );
            }
        }
        Comet => {
            g.ring(28., 12., 4., 4., 1);
            for i in 0..12 {
                let a = t - 0.09 * i as f32;
                g.dot(
                    32. + 21. * a.cos(),
                    12. + 9. * a.sin(),
                    if i < 6 { 2 } else { 1 },
                );
            }
            g.ring(32. + 21. * c, 12. + 9. * s, 1., 1., 3);
        }
        Kite => {
            let x = 32. + 10. * s;
            let peak = (x + 3. * c, 1.);
            let foot = (x - 3. * c, 14.);
            g.path(&[peak, (x + 8., 6. + c), foot, (x - 8., 6. - c), peak], 2);
            g.line(peak, foot, 1);
            for i in 0..9 {
                let k = i as f32;
                g.dot(foot.0 - k + 2. * (t + k * 0.6).sin(), foot.1 + k, 2);
            }
            g.dot(foot.0, foot.1, 3);
        }
        Dominoes => {
            for i in 0..5 {
                let x = 9. + 9. * i as f32;
                let a = 1.38 * ((1. - c) * 4. - i as f32).clamp(0., 1.);
                let end = (x + 12. * a.sin(), 19. - 12. * a.cos());
                g.line((x, 19.), end, 2);
                g.dot(end.0, end.1, 3);
            }
        }
        Kaleidoscope => {
            for i in 0..6 {
                let a = TAU * i as f32 / 6. + t / 3.;
                let b = a + 0.52 + 0.28 * s;
                let root = (32. + 2. * a.cos(), 12. + 2. * a.sin());
                g.path(
                    &[
                        root,
                        (32. + 13. * b.cos(), 12. + 10. * b.sin()),
                        (32. + 7. * (a + 1.).cos(), 12. + 6. * (a + 1.).sin()),
                        root,
                    ],
                    2,
                );
            }
            g.dot(32., 12., 3);
        }
        JumpRope => {
            for i in 0..=40 {
                let x = i as f32;
                g.dot(12. + x, 12. + 9. * s * (x * TAU / 80.).sin(), 2);
            }
            g.dot(12., 12., 3);
            g.dot(52., 12., 3);
            g.ring(32., 14. - 7. * s.max(0.), 2., 2., 3);
        }
        SeedPod => {
            let open = (1. - c) * 0.5;
            for d in [-1., 1.] {
                g.path(
                    &[
                        (32., 21.),
                        (32. + d * 9., 17.),
                        (32. + d * (3. + 13. * open), 7. + 5. * open),
                        (32., 21.),
                    ],
                    2,
                );
            }
            for i in -2..=2 {
                let x = i as f32;
                g.dot(32. + x * 5. * s, 16. - open * (14. - x.abs()), 3);
            }
        }
        FoldedCube => {
            let fold = (1. - c) * 0.5;
            let dx = 5. * (1. - fold);
            let dy = -4. * (1. - fold);
            let x = 26. + 3. * fold;
            let y = 11. - 2. * fold;
            for (u, v) in [
                (0., 0.),
                (dx, dy),
                (-6. * fold, 0.),
                (6. * fold, 0.),
                (12. * fold, 0.),
                (0., -6. * fold),
                (0., 6. * fold),
            ] {
                let (a, b) = (x + u, y + v);
                g.path(
                    &[(a, b), (a + 6., b), (a + 6., b + 6.), (a, b + 6.), (a, b)],
                    if u == 0. && v == 0. { 2 } else { 1 },
                );
            }
            for (a, b) in [(x, y), (x + 6., y), (x, y + 6.), (x + 6., y + 6.)] {
                g.line((a, b), (a + dx, b + dy), 2);
            }
            g.dot(x + dx, y + dy, 3);
        }
        Pendulums => {
            g.line((9., 2.), (55., 2.), 2);
            for i in 0..4 {
                let x = 14. + 12. * i as f32;
                let a = 0.5 * (t * (1. + i as f32 * 0.5)).sin();
                let end = (x + 15. * a.sin(), 2. + 15. * a.cos());
                g.line((x, 2.), end, 1);
                g.ring(end.0, end.1, 1.5, 1.5, if i == 0 { 3 } else { 2 });
            }
        }
        Fireflies => {
            for i in 0..12 {
                let a = i as f32 * 2.4;
                let x = 32. + 24. * (a + t).cos() * (0.66 + 0.34 * c);
                let y = 12. + 9. * (2. * a + t).sin();
                g.dot(x, y, if i % 3 == 0 { 3 } else { 2 });
                if i % 3 == 0 {
                    g.dot(x + 1., y, 2);
                    g.dot(x, y + 1., 2);
                }
            }
        }
        Vinyl => {
            for r in [10., 7., 3.] {
                g.ring(28., 12., r, r, if r == 7. { 1 } else { 2 });
            }
            let radius = 6. - 4. * phase;
            g.dot(28. + radius * c, 12. + radius * s, 3);
            g.ring(45., 5., 2., 2., 2);
            g.path(&[(45., 7.), (45., 12.), (37. + 5. * c, 16. - 2. * c)], 2);
        }
    }
    // A single amber dot opens into a symmetric wipe in 90 ms.
    if reveal < 1. {
        for row in &mut g.0 {
            for (x, cell) in row.iter_mut().enumerate() {
                if x.abs_diff(32) as f32 >= reveal * 32. {
                    *cell = 0;
                }
            }
        }
        g.dot(32., 12., 3);
    }
    g
}
#[cfg(test)]
mod oled_tests {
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
                    s.clip_rect.size() == Vec2::new(64., 24.)
                        && matches!(s.shape, egui::Shape::Mesh(_))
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
}
