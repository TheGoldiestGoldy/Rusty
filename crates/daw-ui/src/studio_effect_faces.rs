// SPDX-License-Identifier: GPL-3.0-or-later
// Native insert faces. The stage shows settings, never invented audio.
// Reserve the stage first and paint after input so a drag is visible this frame.

use super::*;

const FX_CARD_WIDTH: f32 = 332.0;
/// The box with the controls of a mastering or bus chain.
pub(super) const RECIPE_BOX_WIDTH: f32 = 480.0;

/// Effects share one width unless their controls need more to stay in view.
pub(super) fn effect_box_width(kind: BuiltinEffectKind) -> f32 {
    match kind {
        BuiltinEffectKind::Eq8 => 520.0,
        BuiltinEffectKind::Chorus => 572.0,
        BuiltinEffectKind::Multiband => 470.0,
        BuiltinEffectKind::Filter => 420.0,
        BuiltinEffectKind::Utility => 372.0,
        _ => FX_CARD_WIDTH,
    }
}

/// A drop owns a device ID and a gap, never a stale index into the chain.
pub(super) fn move_master_insert(
    chain: &mut [BuiltinEffect],
    uid: u64,
    before: Option<u64>,
) -> bool {
    let Some(from) = chain.iter().position(|fx| fx.uid == uid) else {
        return false;
    };
    let gap = match before {
        Some(next) => match chain.iter().position(|fx| fx.uid == next) {
            Some(index) => index,
            None => return false,
        },
        None => chain.len(),
    };
    if gap < from {
        chain[gap..=from].rotate_right(1);
    } else if gap > from + 1 {
        chain[from..gap].rotate_left(1);
    } else {
        return false;
    }
    true
}

pub(super) fn fx_stage(ui: &mut egui::Ui) -> Rect {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 112.0), Sense::hover());
    rect
}

pub(super) fn paint_fx_stage(ui: &egui::Ui, rect: Rect, fx: &BuiltinEffect) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter_at(rect);
    let at = |x: f32, y: f32| rect.center() + Vec2::new(x, y);
    let line = |a, b, ink| {
        p.line_segment([a, b], Stroke::new(2.0_f32, ink));
    };
    let block = |c, w, h, ink| {
        p.rect_filled(Rect::from_center_size(c, Vec2::new(w, h)), 0.0, ink);
    };
    let eyes = |x, y| {
        for dx in [-5.0, 5.0] {
            p.circle_filled(at(x + dx, y), 2.0, EG_VOID);
        }
    };
    let inks = if fx.enabled {
        [EG_COBALT, EG_AMBER, EG_BONE, EG_EMBER]
    } else {
        [EG_ASH; 4]
    };
    let [blue, amber, bone, ember] = inks;
    p.rect_filled(rect, 0.0, EG_VOID);
    p.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.0_f32, EG_LINE),
        egui::StrokeKind::Inside,
    );
    let columns = ((rect.width() * 0.5 - 16.0) / 18.0) as i32;
    for x in -columns..=columns {
        for y in -2..=2 {
            p.circle_filled(at(x as f32 * 18.0, y as f32 * 18.0), 0.8, EG_LINE);
        }
    }
    match fx.kind {
        BuiltinEffectKind::Eq3 => {
            p.hline(
                rect.x_range(),
                rect.center().y,
                Stroke::new(1.0_f32, EG_LINE2),
            );
            for (slot, ink) in [blue, amber, bone].into_iter().enumerate() {
                let x = (slot as f32 - 1.0) * 84.0;
                let y = -fx.gains_db[slot].clamp(-24.0, 24.0) * 1.25;
                for dx in [-23.0, 23.0] {
                    line(at(x + dx, -44.0), at(x + dx, 44.0), EG_LINE2);
                }
                for tick in -3..=3 {
                    let t = tick as f32 * 10.0;
                    line(at(x - 30.0, t), at(x - 27.0, t), EG_LINE2);
                }
                line(at(x, -46.0), at(x, y - 12.0), ink);
                p.circle_filled(at(x, -46.0), 3.0, ink);
                block(at(x, y), 34.0, 24.0, ink);
                eyes(x, y);
                line(at(x - 18.0, y + 16.0), at(x + 18.0, y + 16.0), ink);
            }
        }
        BuiltinEffectKind::Compressor => {
            let jaw = -24.0 - fx.threshold_db.clamp(-60.0, 0.0) * 0.72;
            let coils = 3 + (fx.ratio.clamp(1.0, 20.0) / 2.0).round() as usize;
            let step = (jaw + 38.0) / coils as f32;
            for x in [-56.0, 56.0] {
                line(at(x, -44.0), at(x, 42.0), EG_LINE2);
            }
            block(at(0.0, -44.0), 92.0, 6.0, EG_LINE2);
            for i in 0..coils {
                let y = -41.0 + step * i as f32;
                line(at(-16.0, y), at(16.0, y + step * 0.5), amber);
                line(at(16.0, y + step * 0.5), at(-16.0, y + step), amber);
            }
            block(at(0.0, jaw), 96.0, 8.0, blue);
            block(at(0.0, (jaw + 46.0) * 0.5), 56.0, 34.0 - jaw, bone);
            eyes(0.0, (jaw + 46.0) * 0.5);
            line(at(-66.0, 42.0), at(66.0, 42.0), EG_LINE2);
            for (x, t, ink) in [
                (-82.0, fx.attack_ms / 200.0, bone),
                (82.0, fx.release_ms / 2000.0, ember),
            ] {
                line(at(x, -36.0), at(x, 36.0), EG_LINE2);
                for i in -4..=4 {
                    let y = i as f32 * 9.0;
                    let dx = x.signum() * 8.0;
                    line(at(x + dx, y), at(x + 1.6 * dx, y), EG_LINE2);
                }
                p.circle_filled(at(x, 36.0 - t.clamp(0.0, 1.0).sqrt() * 72.0), 5.0, ink);
            }
        }
        BuiltinEffectKind::Limiter => {
            let bar = -36.0 - fx.beat.ceiling_db.clamp(-12.0, 0.0) * 2.5;
            let ball = 26.0 - fx.beat.limiter_gain_db.clamp(0.0, 24.0) * 0.65;
            for x in [-104.0_f32, 104.0] {
                line(at(x, -44.0), at(x, 44.0), EG_LINE2);
                for y in -4..=4 {
                    line(
                        at(x, y as f32 * 9.0),
                        at(x * 1.08, y as f32 * 9.0),
                        EG_LINE2,
                    );
                }
                p.circle_filled(at(x, bar), 5.0, amber);
            }
            line(at(-116.0, 44.0), at(116.0, 44.0), EG_LINE2);
            line(at(-104.0, bar), at(104.0, bar), amber);
            p.circle_filled(at(-44.0, ball), 14.0, blue);
            eyes(-42.0, ball - 2.0);
            for x in [-50.0, -38.0] {
                line(at(x, ball + 12.0), at(x, 41.0), blue);
            }
            let end = 4.0 + 88.0 * (fx.release_ms / 1000.0).clamp(0.0, 1.0).sqrt();
            line(at(-20.0, 34.0), at(end, 34.0), bone);
            for dy in [-5.0, 5.0] {
                line(at(end - 6.0, 34.0 + dy), at(end, 34.0), bone);
            }
        }
        BuiltinEffectKind::Bitcrusher => paint_bitcrusher(&p, rect, fx, inks),
        BuiltinEffectKind::Utility => paint_utility(&p, rect, fx, inks),
        BuiltinEffectKind::Chorus => paint_chorus(&p, rect, fx, inks),
        _ => {}
    }
}

/// The two room reverbs: the tail and mix in lights over their dials.
pub(super) fn draw_reverb(
    ui: &mut egui::Ui,
    effect: &mut BuiltinEffect,
    track: u64,
    index: usize,
) -> bool {
    let defaults = BuiltinEffect::new(effect.kind);
    let lcd = fx_stage(ui);
    let mut changed = false;
    fx_dials(ui, 3, |ui| {
        changed |= eg_device_knob(
            ui,
            ("verb-mix", track, index),
            "MIX",
            &mut effect.wet,
            0.0..=1.0,
            defaults.wet,
            percent,
            "dry to wet blend. double-click resets.",
        );
        changed |= eg_device_knob(
            ui,
            ("verb-decay", track, index),
            "DECAY",
            &mut effect.decay_s,
            0.2..=8.0,
            defaults.decay_s,
            |v| format!("{v:.1} s"),
            "length of the tail. double-click resets.",
        );
        changed |= eg_device_knob(
            ui,
            ("verb-damp", track, index),
            "DAMP",
            &mut effect.tone,
            0.0..=1.0,
            defaults.tone,
            |v| format!("{:.0}", v * 100.0),
            "higher is a darker tail. double-click resets.",
        );
    });
    let painter = ui.painter_at(lcd);
    eg_lcd_backdrop(&painter, lcd);
    let at = |x: f32, y: f32| lcd.left_top() + Vec2::new(x, y);
    let decay = format!("{:.1}S", effect.decay_s);
    eg_dot_matrix(&painter, at(16.0, 18.0), &decay, 5.0, EG_EMBER, true);
    let mix = format!("MIX {:.0}", effect.wet * 100.0);
    eg_dot_matrix(&painter, at(16.0, 78.0), &mix, 2.4, EG_EMBER_HI, false);
    eg_scanlines(&painter, lcd);
    changed
}

pub(super) fn fx_dials(ui: &mut egui::Ui, count: usize, draw: impl FnOnce(&mut egui::Ui)) {
    let gap = ((ui.available_width() - 58.0 * count as f32) / count as f32).max(0.0);
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        ui.add_space(gap * 0.5);
        draw(ui);
    });
}

pub(super) fn fx_meter(ui: &mut egui::Ui, uid: u64, gain_reduction: f32, enabled: bool) {
    ui.menu_button("meter", |ui| {
        let (vu, _) = ui.allocate_exact_size(Vec2::new(216.0, 104.0), Sense::hover());
        let shown = if enabled { gain_reduction } else { 0.0 };
        let needle = eg_spring_needle(ui.ctx(), ui.id().with(("fx-meter", uid)), shown);
        eg_gain_reduction_vu(&ui.painter_at(vu), vu, needle, enabled);
        ui.small("channel gain reduction");
    })
    .response
    .help("METER", "see gain reduction for this channel.");
}
