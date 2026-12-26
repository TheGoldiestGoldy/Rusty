// SPDX-License-Identifier: GPL-3.0-or-later
// The pictures of BITCRUSH, UTILITY and CHORUS. Like the older stages in
// `paint_fx_stage`, every part is drawn from a setting and stands still until
// one changes. A part has the colour of the knob that moves it.

use super::*;
use std::f32::consts::TAU;

/// Control colours in knob order: cobalt, amber, bone, ember.
pub(super) type Inks = [Color32; 4];

struct Stage<'a> {
    painter: &'a egui::Painter,
    rect: Rect,
}

impl Stage<'_> {
    fn at(&self, x: f32, y: f32) -> Pos2 {
        self.rect.center() + Vec2::new(x, y)
    }

    fn line(&self, a: Pos2, b: Pos2, ink: Color32) {
        self.painter.line_segment([a, b], Stroke::new(2.0_f32, ink));
    }

    fn path(&self, points: Vec<Pos2>, ink: Color32) {
        self.painter.line(points, Stroke::new(2.0_f32, ink));
    }

    fn block(&self, center: Pos2, w: f32, h: f32, ink: Color32) {
        let rect = Rect::from_center_size(center, Vec2::new(w, h));
        self.painter.rect_filled(rect, 0.0, ink);
    }

    fn ball(&self, center: Pos2, radius: f32, ink: Color32) {
        self.painter.circle_filled(center, radius, ink);
    }

    fn eyes(&self, center: Pos2) {
        for dx in [-5.0, 5.0] {
            self.ball(center + Vec2::new(dx, 0.0), 2.0, EG_VOID);
        }
    }
}

/// A round creature between the sound that goes in and the one that comes out.
/// Fewer bits build it from bigger blocks. Downsampling widens the steps of
/// the wave behind it, and the arrow under them is the wet level.
pub(super) fn paint_bitcrusher(
    painter: &egui::Painter,
    rect: Rect,
    fx: &BuiltinEffect,
    inks: Inks,
) {
    const RADIUS: f32 = 32.0;
    let stage = Stage { painter, rect };
    let [blue, amber, bone, _] = inks;
    let wave = |x: f32| -(x / 96.0 * TAU * 1.5).sin() * 20.0 - 6.0;

    let smooth = (0..=48).map(|i| i as f32 * 2.0);
    stage.path(
        smooth.map(|x| stage.at(x - 140.0, wave(x))).collect(),
        EG_LINE2,
    );
    // From 32 steps at 1x to 3 at 50x, one for each bend of the wave.
    let hold = fx.beat.downsample.clamp(1.0, 50.0).ln() / 50.0_f32.ln();
    let tread = 96.0 / (32.0 * (3.0_f32 / 32.0).powf(hold));
    let mut steps = Vec::new();
    let mut x = 0.0;
    while x < 95.9 {
        let end = (x + tread).min(96.0);
        steps.extend([
            stage.at(x + 44.0, wave(x + tread * 0.5)),
            stage.at(end + 44.0, wave(x + tread * 0.5)),
        ]);
        x += tread;
    }
    stage.path(steps, amber);

    stage.line(stage.at(-140.0, 42.0), stage.at(140.0, 42.0), EG_LINE2);
    for x in [-9.0, 9.0] {
        stage.line(stage.at(x, 20.0), stage.at(x, 41.0), blue);
    }
    let bits = fx.beat.bits.clamp(1.0, 16.0);
    let middle = stage.at(0.0, -6.0);
    if bits > 15.5 {
        stage.ball(middle, RADIUS, blue);
        stage.eyes(middle - Vec2::new(0.0, 6.0));
    } else {
        let cells = 1 + bits.round() as usize;
        let cell = 2.0 * RADIUS / cells as f32;
        let place = |i: usize| (i as f32 + 0.5) * cell - RADIUS;
        for row in 0..cells {
            let y = place(row);
            let inside = |column: &usize| place(*column).hypot(y) <= RADIUS;
            // The row is one run of blocks, so it is one rectangle.
            let width = (0..cells).filter(inside).count() as f32 * cell;
            stage.block(middle + Vec2::new(0.0, y), width, cell + 0.2, blue);
        }
        // Seams show how big the blocks are while they are big.
        if cell > 8.0 {
            for seam in 1..cells {
                let along = seam as f32 * cell - RADIUS;
                let (across, end) = (Vec2::new(along, 0.0), Vec2::new(0.0, RADIUS));
                stage.line(middle + across - end, middle + across + end, EG_VOID);
                let (down, end) = (across.rot90(), end.rot90());
                stage.line(middle + down - end, middle + down + end, EG_VOID);
            }
        }
        // A plain face, so no seam runs through the eyes.
        stage.block(middle - Vec2::new(0.0, 6.0), 36.0, 18.0, blue);
        let eye = (cell * 0.5).clamp(4.0, 10.0);
        for dx in [-9.0, 9.0] {
            stage.block(middle + Vec2::new(dx, -6.0), eye, eye, EG_VOID);
        }
    }

    let end = 50.0 + 86.0 * fx.wet.clamp(0.0, 1.0);
    stage.line(stage.at(44.0, 33.0), stage.at(end, 33.0), bone);
    for dy in [-4.0, 4.0] {
        stage.line(stage.at(end - 5.0, 33.0 + dy), stage.at(end, 33.0), bone);
    }
}

/// Two channels on a seesaw. Gain lifts it, pan tips it and width moves the
/// twins apart. The foot grows with bass mono. The left twin is square and the
/// right one round, so a swap shows, and an inverted one hangs upside down.
pub(super) fn paint_utility(painter: &egui::Painter, rect: Rect, fx: &BuiltinEffect, inks: Inks) {
    let stage = Stage { painter, rect };
    let [blue, amber, bone, ember] = inks;
    let set = &fx.utility;

    // The DC filter holds the ground in one piece.
    if set.dc_filter {
        stage.line(stage.at(-130.0, 46.0), stage.at(130.0, 46.0), EG_LINE2);
    } else {
        for dash in -6..=6 {
            let x = dash as f32 * 20.0;
            stage.line(stage.at(x - 6.0, 46.0), stage.at(x + 6.0, 46.0), EG_LINE2);
        }
    }
    let bass = (set.bass_mono_hz / 500.0).clamp(0.0, 1.0);
    let foot = Rect::from_center_size(stage.at(0.0, 40.0), Vec2::new(28.0 + 92.0 * bass, 9.0));
    if bass > 0.0 {
        painter.rect_filled(foot, 0.0, ember);
    } else {
        let edge = Stroke::new(1.0_f32, EG_LINE2);
        painter.rect_stroke(foot, 0.0, edge, egui::StrokeKind::Inside);
    }

    let gain = (set.gain_db.clamp(-60.0, 24.0) + 60.0) / 84.0;
    let plank = 14.0 - 26.0 * gain;
    let height = |x: f32| plank + x * 0.1 * set.pan.clamp(-1.0, 1.0);
    stage.block(stage.at(0.0, (plank + 35.0) * 0.5), 8.0, 35.0 - plank, blue);
    stage.line(
        stage.at(-116.0, height(-116.0)),
        stage.at(116.0, height(116.0)),
        amber,
    );
    for x in [-116.0, 116.0] {
        stage.ball(stage.at(x, height(x)), 3.0, amber);
    }

    // Folding removes stereo width, but polarity and swap still act on two
    // outputs. Leave a seat on each side so neither twin hides the other.
    let width = if set.mono {
        0.0
    } else {
        set.width.clamp(0.0, 2.0)
    };
    let apart = 16.0 + 38.0 * width;
    let left = if set.swap { apart } else { -apart };
    let twins = [
        (left, set.phase.inverts_left()),
        (-left, set.phase.inverts_right()),
    ];
    for (twin, (x, inverted)) in twins.into_iter().enumerate() {
        let up = if inverted { -1.0 } else { 1.0 };
        let center = stage.at(x, height(x) - up * 13.0);
        if twin == 0 {
            stage.block(center, 24.0, 24.0, bone);
        } else {
            stage.ball(center, 12.0, bone);
        }
        stage.eyes(center - Vec2::new(0.0, up * 3.0));
    }
    stage.ball(stage.at(0.0, plank), 5.0, blue);
}

/// A choir with one singer per voice. Depth moves the singers apart in height,
/// delay raises their steps and ensemble dresses them up. The wave below has
/// the speed of the modulation and the strength and sign of the feedback. The
/// lamps stand as wide as the spread and are as big as the mix.
pub(super) fn paint_chorus(painter: &egui::Painter, rect: Rect, fx: &BuiltinEffect, inks: Inks) {
    const GROUND: f32 = 34.0;
    let stage = Stage { painter, rect };
    let [blue, amber, bone, ember] = inks;
    let set = &fx.beat.chorus;
    let half = rect.width() * 0.5 - 24.0;

    // Sync shows musical divisions, independent of tempo or meter. Four
    // short ticks mark quarters of a whole note, tall ticks mark four bars.
    // Only the free oscillator uses the logarithmic Hz scale.
    use daw_core::LfoSync;
    let cycles = if let Some(period) = set.sync.quarters(1.0) {
        // With one unit per bar, period counts bars for bar sync and
        // quarter notes for note sync. No conversion to seconds is needed.
        let bars = matches!(set.sync, LfoSync::Bar | LfoSync::Bars2 | LfoSync::Bars4);
        let bottom = if bars { 54.0 } else { 42.0 };
        for i in 0..4 {
            let x = half * (i as f32 * 0.5 - 1.0);
            stage.line(stage.at(x, 38.0), stage.at(x, bottom), EG_LINE2);
        }
        4.0 / period
    } else {
        let speed = (set.rate_hz.clamp(0.05, 20.0) / 0.05).ln() / 400.0_f32.ln();
        1.0 + 15.0 * speed
    };
    let feedback = (set.feedback / 0.75).clamp(-1.0, 1.0);
    let swing = (2.0 + 5.0 * feedback.abs()) * if feedback < 0.0 { -1.0 } else { 1.0 };
    let song = (0..=240).map(|i| {
        let t = i as f32 / 240.0;
        let y = 46.0 - (t * cycles * TAU).sin() * swing;
        stage.at((t * 2.0 - 1.0) * half, y)
    });
    stage.path(song.collect(), blue);
    stage.line(stage.at(-half, GROUND), stage.at(half, GROUND), EG_LINE2);

    let lamp = half * (0.66 + 0.34 * set.spread.clamp(0.0, 1.0));
    let glow = 4.0 + 9.0 * fx.wet.clamp(0.0, 1.0);
    for x in [-lamp, lamp] {
        stage.line(stage.at(x, GROUND), stage.at(x, -20.0), EG_LINE2);
        stage.ball(stage.at(x, -24.0), glow, ember);
    }

    let voices = set.voices.clamp(2, 4);
    let step = 3.0 + 19.0 * ((set.delay_ms - 2.0) / 28.0).clamp(0.0, 1.0);
    for voice in 0..voices {
        let x = (f32::from(voice) - f32::from(voices - 1) * 0.5) * 84.0;
        let phase = f32::from(voice) / f32::from(voices) * TAU + 0.8;
        let y = -20.0 - phase.sin() * 15.0 * set.depth.clamp(0.0, 1.0);
        stage.block(stage.at(x, GROUND - step * 0.5), 34.0, step, bone);
        stage.line(stage.at(x, y), stage.at(x, GROUND - step), amber);
        stage.ball(stage.at(x, y), 14.0, amber);
        stage.eyes(stage.at(x, y - 4.0));
        // Mid-note.
        stage.ball(stage.at(x, y + 5.0), 3.0, EG_VOID);
        if set.ensemble {
            for dx in [-5.0, 5.0] {
                stage.ball(stage.at(x + dx, y + 17.0), 4.0, bone);
            }
            stage.block(stage.at(x, y + 17.0), 6.0, 3.0, bone);
        }
    }
}

#[cfg(test)]
#[path = "studio_effect_stages_tests.rs"]
mod effect_stages_tests;
