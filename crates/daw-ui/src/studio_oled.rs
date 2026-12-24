// SPDX-License-Identifier: GPL-3.0-or-later
// The small toolbar OLED: one sparse, original dot-grid drawing at a time.
//
// This painter is deliberately independent of the audio graph. Musical phase
// selects the pose while playing, with slower motion for dense scenes and short bars.
// The stopped pose uses only egui's UI clock.

use super::*;

const OLED_IDLE_CYCLE: f64 = 4.0;
const OLED_IDLE_TIMEOUT: f64 = 60.0;
const OLED_SLOW_CYCLE: f64 = 2.0;
const OLED_IDLE_REPAINT: Duration = Duration::from_millis(250);
const OLED_TRANSITION_REPAINT: Duration = Duration::from_millis(34);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum OledScene {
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
    pub(super) const ALL: [Self; 20] = [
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

pub(super) struct OledState {
    bag: [OledScene; 20],
    pub(super) index: usize,
    pub(super) seed: u64,
    last_position: Option<(u64, f32)>,
    last_frame: Option<(u64, u64, Option<f64>)>,
    pub(super) last_input: Option<f64>,
    idle_start: Option<f64>,
    transition: Option<f64>,
}

impl Default for OledState {
    fn default() -> Self {
        Self::new(0x52_55_53_54_59_4f_4c)
    }
}

impl OledState {
    pub(super) fn new(seed: u64) -> Self {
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

    pub(super) fn advance(&mut self, now: f64) {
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

    pub(super) fn reset_motion(&mut self) {
        self.last_position = None;
        self.idle_start = None;
        self.transition = None;
    }

    pub(super) fn observe_frame(
        &mut self,
        frame: u64,
        seek_revision: u64,
        playing_at: Option<f64>,
    ) {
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

    pub(super) fn paint(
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
pub(super) struct OledGrid(pub(super) [[u8; 64]; 24]);

impl OledGrid {
    pub(super) fn dot(&mut self, x: f32, y: f32, ink: u8) {
        debug_assert!(x >= -0.49 && y >= -0.49);
        let (x, y) = (x.round() as usize, y.round() as usize);
        debug_assert!(x < 64 && y < 24);
        if let Some(cell) = self.0.get_mut(y).and_then(|row| row.get_mut(x)) {
            *cell = (*cell).max(ink);
        }
    }

    pub(super) fn line(&mut self, (x, y): (f32, f32), (u, v): (f32, f32), ink: u8) {
        let n = (u - x).abs().max((v - y).abs()).ceil().max(1.) as usize;
        for i in 0..=n {
            let f = i as f32 / n as f32;
            self.dot(x + (u - x) * f, y + (v - y) * f, ink);
        }
    }

    pub(super) fn ring(&mut self, x: f32, y: f32, rx: f32, ry: f32, ink: u8) {
        let n = (8. * rx.max(ry)).ceil().max(8.) as usize;
        for i in 0..n {
            let a = std::f32::consts::TAU * i as f32 / n as f32;
            self.dot(x + rx * a.cos(), y + ry * a.sin(), ink);
        }
    }

    pub(super) fn path(&mut self, points: &[(f32, f32)], ink: u8) {
        for pair in points.windows(2) {
            self.line(pair[0], pair[1], ink);
        }
    }

    pub(super) fn mesh(&self, origin: Pos2, step: f32) -> egui::Mesh {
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
#[path = "studio_oled_tests.rs"]
mod oled_tests;
