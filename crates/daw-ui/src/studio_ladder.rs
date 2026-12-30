// SPDX-License-Identifier: GPL-3.0-or-later
//! LDR-3. Keep the approved walnut and green local to this face.
//! The fixed-size channel strip zooms the entire drawing as a unit.
use super::*;
use daw_core::native_params::ladder::{PAGES, PRESETS, SPECS, choice};
use std::f32::consts::{PI, TAU};

const GREEN: Color32 = Color32::from_rgb(124, 239, 137);
const INKS: [Color32; 4] = [GREEN, EG_EMBER, EG_BONE, EG_AMBER];
const TABS: [(&str, usize, &[&str]); 7] = [
    ("osc", 2, &["one", "two", "three"]),
    ("mix", 5, &["levels", "output"]),
    ("filter", 0, &["tone", "sweep"]),
    ("amp", 7, &[]),
    ("mod", 8, &["lfo", "glide"]),
    ("arp", 10, &["notes", "clock"]),
    ("fx", 12, &[]),
];

fn text(p: &egui::Painter, at: Pos2, label: &str, font: FontId, colour: Color32) {
    p.text(at, egui::Align2::CENTER_CENTER, label, font, colour);
}
fn line(p: &egui::Painter, a: Pos2, b: Pos2, width: f32, c: Color32) {
    p.line_segment([a, b], Stroke::new(width, c));
}
fn panel(p: &egui::Painter, r: Rect) {
    p.rect_filled(r, 2., EG_CARBON);
    for side in [r.left(), r.right() - 16.] {
        let cheek = Rect::from_min_size(Pos2::new(side, r.top()), Vec2::new(16., r.height()));
        p.rect_filled(cheek, 2., Color32::from_rgb(130, 69, 34));
        let wood = p.with_clip_rect(cheek);
        for i in 0..15 {
            let f = i as f32;
            let col = if i % 3 == 0 {
                Color32::from_rgb(166, 91, 47)
            } else {
                Color32::from_rgb(92, 46, 26)
            };
            let grain = (0..=32)
                .map(|k| {
                    let y = k as f32 / 32.;
                    Pos2::new(
                        side + f
                            + 1.
                            + (9. * y + f * 0.41).sin() * 1.4
                            + (17. * y + f).sin() * 0.55,
                        r.top() + y * r.height(),
                    )
                })
                .collect();
            wood.add(egui::Shape::line(grain, Stroke::new(0.65_f32, col)));
        }
        for y in [r.top() + 10., r.bottom() - 10.] {
            let c = Pos2::new(side + 8., y);
            p.circle_filled(c, 4., EG_GRAPHITE);
            line(p, c - Vec2::splat(1.7), c + Vec2::splat(1.7), 1., EG_ASH);
        }
    }
}

fn button(ui: &mut egui::Ui, r: Rect, key: &str, active: bool, help: &str) -> bool {
    let response = ui
        .interact(r, ui.id().with(("ldr-key", key)), Sense::click())
        .help("LDR-3", help);
    let p = ui.painter();
    p.rect_filled(
        r,
        2.,
        if active {
            EG_EMBER
        } else if response.hovered() || response.has_focus() {
            EG_LINE2
        } else {
            EG_GRAPHITE
        },
    );
    text(
        p,
        r.center(),
        key,
        eg_ui(12.),
        if active { EG_VOID } else { EG_BONE },
    );
    response.clicked()
}

fn knob(p: &egui::Painter, c: Pos2, x: f32, ink: Color32) {
    let angle = |v: f32| Vec2::angled(PI * (0.75 + 1.5 * v));
    for n in 0..=12 {
        let dir = angle(n as f32 / 12.);
        line(
            p,
            c + dir * 27.,
            c + dir * if n % 3 == 0 { 31. } else { 29. },
            1.,
            EG_ASH,
        );
    }
    for (v, col) in [(1., EG_LINE2), (x, ink)] {
        let arc = (0..=40)
            .map(|i| c + angle(v * i as f32 / 40.) * 24.5)
            .collect();
        p.add(egui::Shape::line(arc, Stroke::new(2.6_f32, col)));
    }
    p.circle_filled(c, 21., EG_VOID);
    p.circle_stroke(c, 20., Stroke::new(1.2_f32, EG_SMOKE));
    for i in 0..24 {
        let dir = Vec2::angled(TAU * i as f32 / 24.);
        line(p, c + dir * 16., c + dir * 19., 1.5, EG_LINE);
    }
    p.circle_filled(c, 15., EG_GRAPHITE);
    for i in 0..24 {
        let a = TAU * i as f32 / 24.;
        let shade = (171. + 48. * (a * 2. + 1.).cos()) as u8;
        p.add(egui::Shape::convex_polygon(
            vec![
                c,
                c + Vec2::angled(a) * 10.,
                c + Vec2::angled(a + TAU / 24.) * 10.,
            ],
            Color32::from_gray(shade),
            Stroke::NONE,
        ));
    }
    line(p, c + angle(x) * 10., c + angle(x) * 21., 2.8, EG_BONE);
}
fn controls(
    ui: &mut egui::Ui,
    r: Rect,
    state: &mut NativePanelState,
    v: &mut [f32],
    reset: &[f32],
) {
    let params = PAGES[state.page].params;
    let width = r.width() / params.len() as f32;
    for (slot, &i) in params.iter().enumerate() {
        let spec = &SPECS[i];
        let c = Pos2::new(r.left() + width * (slot as f32 + 0.5), r.top() + 47.);
        let resp = ui
            .interact(
                Rect::from_center_size(c, Vec2::new(72., 64.)),
                ui.id().with(("ldr-dial", i)),
                Sense::click_and_drag(),
            )
            .help(
                spec.name,
                format!(
                    "{} Drag vertically. Shift adjusts finely. Double-click resets.",
                    spec.help
                ),
            );
        let old = v[i];
        if resp.double_clicked() {
            v[i] = reset[i];
        } else if resp.dragged() {
            let scale = if ui.input(|k| k.modifiers.shift) {
                0.0007
            } else {
                0.007
            };
            v[i] = (v[i] - resp.drag_delta().y * scale).clamp(0., 1.);
        }
        if old != v[i] {
            state.focus = Some(i);
        }
        let ink = INKS[slot];
        let p = ui.painter();
        if resp.hovered() || resp.has_focus() {
            p.circle_stroke(c, 33., Stroke::new(1.0_f32, ink));
        }
        knob(p, c, v[i], ink);
        text(
            p,
            Pos2::new(c.x, r.top() + 7.),
            if i == 1 { "resonance" } else { spec.short },
            eg_ui(12.),
            EG_BONE,
        );
        text(
            p,
            Pos2::new(c.x, r.bottom() - 8.),
            &(spec.format)(v[i]),
            eg_mono(11.),
            ink,
        );
    }
}

fn filter(p: &egui::Painter, r: Rect, v: &[f32], live: (usize, u32)) {
    let (voices, hz) = live;
    let pos = if voices > 0 && hz > 0 {
        ((hz as f32 / 20.).log10() / 3.).clamp(0., 1.)
    } else {
        v[0]
    };
    let x = r.left() + 24. + (r.width() - 48.) * pos;
    let y = r.top() + r.height() * 0.56;
    let h = v[1] * (y - r.top() - 22.);
    let base = r.bottom() - 4.;
    // A parameter diagram, not a measured spectrum.
    let curve = (0..=160)
        .map(|i| {
            let at = r.left() + r.width() * i as f32 / 160.;
            let d = (at - x) / r.width();
            let bump = (-d * d * 155.).exp();
            let fall = 1. - (-d.max(0.).powi(2) * 47.).exp();
            Pos2::new(at, y - h * bump + (base - y) * fall)
        })
        .collect();
    p.add(egui::Shape::line(curve, Stroke::new(2.0_f32, GREEN)));
    let top = y - h;
    for dx in [-5., 5.] {
        line(
            p,
            Pos2::new(x + dx, top),
            Pos2::new(x + dx, base),
            1.6,
            GREEN,
        );
    }
    for n in 1..=((base - top) / 8.) as usize {
        p.hline(
            x - 5. ..=x + 5.,
            top + 8. * n as f32,
            Stroke::new(1.4_f32, GREEN),
        );
    }
    let head = Pos2::new(x, top - 12.);
    for dx in [-3., 3.] {
        line(
            p,
            head + Vec2::new(dx, 6.),
            Pos2::new(x + dx, top),
            1.4,
            EG_BONE,
        );
    }
    p.rect_filled(
        Rect::from_center_size(head, Vec2::new(19., 16.)),
        0.,
        EG_EMBER,
    );
    for dx in [-3.6, 3.6] {
        p.circle_filled(head + Vec2::new(dx, -1.), 1.55, EG_VOID);
    }
    let depth = 2. * v[2] - 1.;
    if depth.abs() > 0.001 {
        let start = Pos2::new(x + depth.signum() * 10., base - 11.);
        let end = Pos2::new(
            (start.x + depth * 0.22 * r.width()).clamp(r.left() + 3., r.right() - 3.),
            start.y,
        );
        p.arrow(start, end - start, Stroke::new(1.5_f32, EG_BONE));
    }
    let mut at = Pos2::new(
        if pos < 0.24 {
            r.right() - 110.
        } else {
            r.left() + 10.
        },
        base,
    );
    for _ in 0..5 {
        let next = at + Vec2::new(17., 0.);
        line(p, at, next, 1.8, EG_AMBER);
        at = next - Vec2::new(0., v[3] * 4.);
        line(p, next, at, 1.8, EG_AMBER);
    }
}

fn stage(p: &egui::Painter, r: Rect, page: usize, v: &[f32], live: (usize, u32)) {
    p.rect_filled(r, 0., EG_VOID);
    p.rect_stroke(
        r,
        0.,
        Stroke::new(1.0_f32, EG_LINE2),
        egui::StrokeKind::Inside,
    );
    let r = r.shrink(2.);
    let p = &p.with_clip_rect(r);
    for i in 1..(r.width() / 18.) as usize {
        for y in 1..5 {
            p.circle_filled(
                r.min + Vec2::new(i as f32 * 18., y as f32 * 16.),
                0.8,
                EG_LINE,
            );
        }
    }
    let ids = PAGES[page].params;
    if page == 0 {
        filter(p, r, v, live);
    } else if page == 1 || page == 7 {
        let mut point = r.left_bottom() + Vec2::new(12., -7.);
        let height = r.height() - 14.;
        let sustain = height * v[ids[2]];
        let spans = [v[ids[0]], v[ids[1]], 0.55, v[ids[3]]];
        let len = spans.iter().sum::<f32>() + 0.4;
        for (slot, level) in [height, sustain, sustain, 0.].into_iter().enumerate() {
            let next = Pos2::new(
                point.x + (r.width() - 24.) * (spans[slot] + 0.1) / len,
                r.bottom() - 7. - level,
            );
            line(p, point, next, 2., INKS[slot]);
            p.circle_filled(next, 3., INKS[slot]);
            point = next;
        }
    } else if (2..=4).contains(&page) || page == 8 {
        let cycles = if page == 8 {
            1. + 12. * v[33]
        } else {
            // Always show a full waveform, even at the lowest tuning.
            1. + (choice(v[ids[1]], 4) as f32 - 1.
                + (choice(v[ids[2]], 24) as f32 - 12.) / 12.
                + (v[ids[3]] - 0.5) / 12.)
                .exp2()
        };
        let depth = if page == 8 { v[34] } else { 1. };
        let shape = choice(v[ids[0]], 3);
        let path = (0..=384)
            .map(|i| {
                let t = i as f32 / 384.;
                let q = (cycles * t).fract();
                let a = match shape {
                    0 => (q * TAU).sin(),
                    1 => 2. * q - 1.,
                    2 => {
                        if q < 0.5 {
                            1.
                        } else {
                            -1.
                        }
                    }
                    _ => 4. * (q - 0.5).abs() - 1.,
                };
                Pos2::new(
                    r.left() + t * r.width(),
                    r.center().y - a * depth * 0.37 * r.height(),
                )
            })
            .collect();
        p.add(egui::Shape::line(path, Stroke::new(1.8_f32, GREEN)));
    } else {
        for (slot, i) in ids.iter().enumerate() {
            let x = r.left() + r.width() * (slot as f32 + 0.5) / ids.len() as f32;
            let y = r.bottom() - 12. - (r.height() - 24.) * v[*i];
            let ink = INKS[slot];
            line(p, Pos2::new(x, r.top()), Pos2::new(x, y), 2., ink);
            p.rect_filled(
                Rect::from_center_size(Pos2::new(x, y), Vec2::new(26., 18.)),
                0.,
                ink,
            );
            for dx in [-5., 5.] {
                p.circle_filled(Pos2::new(x + dx, y), 1.7, EG_VOID);
            }
        }
    }
}

impl Studio {
    fn ladder_keyboard(&mut self, ui: &mut egui::Ui, area: Rect) {
        let resp = ui
            .interact(area, ui.id().with("ldr-keys"), Sense::click_and_drag())
            .help("KEYBOARD", "Play a note. Z and X change octave.");
        let pos = resp
            .interact_pointer_pos()
            .filter(|pos| resp.is_pointer_button_down_on() && area.contains(*pos));
        let p = ui.painter();
        let w = area.width() / 21.;
        let base = (48 + 12 * i32::from(self.keyboard_octave)).clamp(0, 84) as u8;
        let mut target = None;
        let mut keys = Vec::with_capacity(36);
        for black in [false, true] {
            for i in 0..21 {
                let white = [0, 2, 4, 5, 7, 9, 11][i % 7] + 12 * (i / 7) as u8;
                let x = area.left() + i as f32 * w;
                let key = if !black {
                    Rect::from_min_size(Pos2::new(x, area.top()), Vec2::new(w - 1., area.height()))
                } else if matches!(i % 7, 2 | 6) {
                    continue;
                } else {
                    Rect::from_min_size(
                        Pos2::new(x + w * 0.71, area.top()),
                        Vec2::new(w * 0.55, area.height() * 0.61),
                    )
                };
                let note = base + white + u8::from(black);
                if pos.is_some_and(|point| key.contains(point)) {
                    target = Some(note);
                }
                keys.push((key, note, black));
            }
        }
        if let Some(note) = target {
            self.hold_audition_key(ui.ctx(), note, 100);
        }
        for (r, n, black) in keys {
            p.rect_filled(
                r,
                1.,
                if self.keyboard_mouse_note.is_some_and(|(_, key)| key == n) {
                    GREEN
                } else if black {
                    EG_GRAPHITE
                } else {
                    EG_BONE
                },
            );
            if n.is_multiple_of(12) {
                text(
                    p,
                    r.center_bottom() - Vec2::new(0., 7.),
                    &format!("C{}", i16::from(n / 12) - 1),
                    eg_mono(9.),
                    EG_GRAPHITE,
                );
            }
        }
    }
    pub(super) fn ladder_face(
        &mut self,
        ui: &mut egui::Ui,
        track: u64,
        state: &mut NativePanelState,
        v: &mut [f32],
        name: &str,
        edited: bool,
    ) -> Option<usize> {
        let mut load = None;
        let index = BuiltinKind::Ladder.preset_index(name).unwrap_or(0);
        let live = self
            .instrument_key(track)
            .and_then(|key| self.instrument_handles.native(&key))
            .map(|s| s.ladder_snapshot());
        let width = ui.available_width().clamp(490., 800.);
        let (r, _) = ui.allocate_exact_size(Vec2::new(width, 270.), Sense::hover());
        if !ui.is_rect_visible(r) {
            return None;
        }
        let p = ui.painter_at(r);
        panel(&p, r);
        let inner = r.shrink2(Vec2::new(23., 0.));
        let row = |y: f32, h: f32| {
            Rect::from_min_size(inner.min + Vec2::new(0., y), Vec2::new(inner.width(), h))
        };
        let header = row(2., 24.);
        let centre = header.center();
        text(
            &p,
            header.left_center() + Vec2::new(29., 0.),
            "ladder",
            eg_display(18.),
            EG_BONE,
        );
        text(
            &p,
            header.left_center() + Vec2::new(83., 1.),
            "LDR-3",
            eg_mono(11.),
            EG_BONE,
        );
        help_at(
            ui,
            header,
            "LDR-3",
            "Three oscillators and eight voices. Adapted from rusted-moog by gpasquero, MIT licence.",
        );
        let mut display = name.to_lowercase();
        if edited {
            display.push('*');
        }
        let lcd = Rect::from_center_size(centre, Vec2::new(174., 22.));
        p.rect_filled(lcd, 1., EG_VOID);
        p.rect_stroke(
            lcd,
            1.,
            Stroke::new(1.0_f32, EG_LINE2),
            egui::StrokeKind::Inside,
        );
        text(&p, centre, &display, eg_mono(12.), GREEN);
        let choose = ui
            .interact(lcd, ui.id().with("ldr-patches"), Sense::click())
            .help(
                "PRESET",
                "Load a factory preset and replace the current settings.",
            );
        egui::Popup::menu(&choose).show(|ui| {
            egui::ScrollArea::vertical()
                .max_height(280.)
                .show(ui, |ui| {
                    for (i, preset) in PRESETS.iter().enumerate() {
                        if ui
                            .selectable_label(index == i, preset.name.to_lowercase())
                            .help("PRESET", "Replace current settings with this patch.")
                            .clicked()
                        {
                            load = Some(i);
                            ui.close();
                        }
                    }
                });
        });
        for (dx, label, next) in [
            (-101., "‹", (index + PRESETS.len() - 1) % PRESETS.len()),
            (101., "›", (index + 1) % PRESETS.len()),
        ] {
            if button(
                ui,
                Rect::from_center_size(centre + Vec2::new(dx, 0.), Vec2::new(24., 22.)),
                label,
                false,
                "Step through factory presets.",
            ) {
                load = Some(next);
            }
        }
        if let Some((count, _)) = live {
            let at = header.right_center() - Vec2::new(100., 0.);
            for i in 0..8 {
                p.circle_filled(
                    at + Vec2::new(i as f32 * 8., 0.),
                    2.7,
                    if i < count { GREEN } else { EG_LINE2 },
                );
            }
            text(
                &p,
                header.right_center() - Vec2::new(18., 0.),
                &format!("{count}/8"),
                eg_mono(11.),
                EG_BONE,
            );
            help_at(
                ui,
                Rect::from_center_size(
                    header.right_center() - Vec2::new(50., 0.),
                    Vec2::new(104., 22.),
                ),
                "VOICES",
                "Sounding voices on the last rendered instance, including releases.",
            );
        }
        let nav = row(29., 21.);
        let w = (nav.width() - 138.) / 7.;
        for (i, (tab, first, subs)) in TABS.iter().enumerate() {
            let active = (*first..first + subs.len().max(1)).contains(&state.page);
            let key = Rect::from_min_size(
                nav.min + Vec2::new(i as f32 * w, 0.),
                Vec2::new(w - 2., 21.),
            );
            if button(ui, key, tab, active, "Choose a section of the synthesizer.") {
                state.page = *first;
            }
        }
        for (_, first, subs) in TABS {
            if (first..first + subs.len()).contains(&state.page) {
                let span = 132. / subs.len() as f32;
                for (i, sub) in subs.iter().enumerate() {
                    let key = Rect::from_min_size(
                        nav.right_top() + Vec2::new(-132. + i as f32 * span, 0.),
                        Vec2::new(span - 2., 21.),
                    );
                    if button(
                        ui,
                        key,
                        sub,
                        first + i == state.page,
                        "Choose a set of controls in this section.",
                    ) {
                        state.page = first + i;
                    }
                }
            }
        }
        controls(ui, row(135., 89.), state, v, PRESETS[index].values);
        let stage_rect = row(54., 78.);
        let scope_width = (stage_rect.width() * 0.26).min(192.);
        let stage_controls = Rect::from_min_size(
            stage_rect.min,
            Vec2::new(stage_rect.width() - scope_width - 8., stage_rect.height()),
        );
        stage(&p, stage_controls, state.page, v, live.unwrap_or_default());
        let scope_rect = Rect::from_min_size(
            stage_rect.right_top() - Vec2::new(scope_width, 0.0),
            Vec2::new(scope_width, stage_rect.height()),
        );
        if let Some(key) = self.instrument_key(track) {
            self.draw_native_scope(ui, scope_rect, key);
        }
        help_at(
            ui,
            stage_controls,
            "LADDER",
            "A control diagram. The ladder follows the latest active voice when playing.",
        );
        self.ladder_keyboard(ui, row(228., 38.));
        load
    }
}
