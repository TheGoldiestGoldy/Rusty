// SPDX-License-Identifier: GPL-3.0-or-later
//! One edited patch, two views. The landscape reads the knobs in this frame.
use super::*;
use daw_core::native_params::june::PRESETS;
use daw_core::native_params::june::*;
use std::f32::consts::{PI, TAU};

const INK: Color32 = EG_BONE;
const RIM: Color32 = EG_LINE2;
const BLUE: Color32 = EG_COBALT;
const ORANGE: Color32 = EG_EMBER;
const BLACK: Color32 = EG_VOID;
const YELLOW: Color32 = EG_AMBER;
const BG: Color32 = EG_CARBON;
const COLOURS: [Color32; 4] = [BLUE, YELLOW, INK, ORANGE];
const EDIT: &str = "june editor";

#[derive(Clone, Default)]
struct Editor {
    key: (u64, u64),
    octave: i8,
    hold: bool,
    sounding: Vec<(u32, u8)>,
    last: Option<u8>,
    bend: Option<(u32, u16)>,
}

struct Panel {
    painter: egui::Painter,
    origin: egui::Pos2,
    scale: f32,
}
impl Panel {
    fn new(ui: &mut egui::Ui, w: f32, h: f32, s: f32) -> Self {
        let (r, _) = ui.allocate_exact_size(Vec2::new(w, h) * s, Sense::hover());
        Self {
            painter: ui.painter_at(r),
            origin: r.min,
            scale: s,
        }
    }
    fn pt(&self, x: f32, y: f32) -> egui::Pos2 {
        self.origin + Vec2::new(x, y) * self.scale
    }
    fn rect(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(self.pt(x, y), Vec2::new(w, h) * self.scale)
    }
    fn fill(&self, r: Rect, c: Color32) {
        self.painter.rect_filled(r, 1.0, c);
    }
    fn outline(&self, r: Rect, c: Color32) {
        self.painter
            .rect_stroke(r, 3.0, Stroke::new(1.0_f32, c), egui::StrokeKind::Inside);
    }
    fn dot(&self, x: f32, y: f32, r: f32, c: Color32) {
        self.painter.circle_filled(self.pt(x, y), r * self.scale, c);
    }
    fn line(&self, points: &[(f32, f32)], w: f32, c: Color32) {
        self.painter.add(egui::Shape::line(
            points.iter().map(|&(x, y)| self.pt(x, y)).collect(),
            Stroke::new((self.scale * w).max(0.75), c),
        ));
    }
    fn text(&self, x: f32, y: f32, label: &str, size: f32, c: Color32) {
        self.painter.text(
            self.pt(x, y),
            egui::Align2::CENTER_CENTER,
            label,
            eg_display((size * self.scale).max(9.0)),
            c,
        );
    }
    fn value(&self, x: f32, y: f32, label: &str, size: f32, c: Color32) {
        self.painter.text(
            self.pt(x, y),
            egui::Align2::CENTER_CENTER,
            label,
            eg_mono((size * self.scale).max(8.0)),
            c,
        );
    }
    fn strip(&self, x: f32, y: f32, w: f32, label: &str) {
        self.fill(self.rect(x, y, w, 20.0), BLUE);
        self.fill(self.rect(x, y + 22.0, w, 3.0), ORANGE);
        self.text(x + w / 2.0, y + 10.0, label, 13.0, BLACK);
    }
    fn action(&self, ui: &egui::Ui, r: Rect, label: &str, on: bool, help: &str) -> bool {
        let a = ui
            .interact(r, ui.id().with(("action", label)), Sense::click())
            .help(&label.to_uppercase(), help);
        self.fill(r, if on { EG_EMBER_LO } else { BG });
        self.outline(
            r,
            if on {
                ORANGE
            } else if a.hovered() {
                BLUE
            } else {
                RIM
            },
        );
        self.painter.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            label,
            eg_mono(13.0 * self.scale),
            if on { ORANGE } else { INK },
        );
        a.clicked()
    }
    fn drag(&self, ui: &egui::Ui, r: Rect, i: usize, p: &mut [f32], reset: &[f32]) -> bool {
        let spec = &SPECS[i];
        let a = ui
            .interact(r, ui.id().with(("drag", i)), Sense::click_and_drag())
            .help(&spec.name.to_uppercase(), spec.help);
        if a.double_clicked() {
            p[i] = reset[i];
        } else if a.dragged() {
            let fine = ui.input(|s| s.modifiers.shift);
            let speed = if fine { 0.1 } else { 1.0 };
            let d = ui.input(|s| s.pointer.delta().y);
            let drag = if a.drag_started() {
                a.drag_delta().y
            } else {
                d
            };
            p[i] = (p[i] - speed * drag / (108.0 * self.scale)).clamp(0.0, 1.0);
        }
        if i == HP && a.drag_stopped() {
            p[i] = step(p[i], 3) as f32 / 3.0;
        }
        a.hovered() || a.dragged()
    }
    fn slider(&self, ui: &egui::Ui, i: usize, x: f32, p: &mut [f32], reset: &[f32], compact: bool) {
        let (y, h) = if compact {
            (165.0, 78.0)
        } else {
            (243.0, 108.0)
        };
        let active = self.drag(
            ui,
            self.rect(x - 23.0, y - 33.0, 46.0, h + 62.0),
            i,
            p,
            reset,
        );
        let val = if i == HP {
            step(p[i], 3) as f32 / 3.0
        } else {
            p[i]
        };
        let accent = if i == CUT { ORANGE } else { INK };
        self.text(
            x,
            y - 23.0,
            SPECS[i].short,
            if compact { 12.0 } else { 14.0 },
            INK,
        );
        let n = if i == HP { 3 } else { 10 };
        for j in 0..=n {
            let dy = y + j as f32 * h / n as f32;
            let len = if j % 5 == 0 || i == HP { 18.0 } else { 13.0 };
            for s in [-1.0, 1.0] {
                self.line(&[(x + s * 7.0, dy), (x + s * len, dy)], 1.0, RIM);
            }
        }
        let rail = self.rect(x - 4.0, y - 5.0, 8.0, h + 10.0);
        self.fill(rail, BLACK);
        self.outline(rail, EG_LINE);
        let cy = y + (1.0 - val) * h;
        let cap = self.rect(x - 17.0, cy - 10.0, 34.0, 20.0);
        self.fill(cap, BLACK);
        self.outline(cap, if active { BLUE } else { EG_ASH });
        self.fill(self.rect(x - 14.0, cy - 7.0, 28.0, 14.0), EG_UNLIT);
        self.fill(self.rect(x - 14.0, cy - 1.0, 28.0, 2.0), accent);
        self.value(
            x,
            y + h + 24.0,
            &(SPECS[i].format)(p[i]),
            if compact { 10.5 } else { 12.5 },
            accent,
        );
    }
    fn knobs(&self, ui: &egui::Ui, p: &mut [f32], reset: &[f32], small: bool) {
        for (n, c) in COLOURS.into_iter().enumerate() {
            let i = DRIFT + n;
            let (x, y) = if small {
                (291.0 + 106.0 * n as f32, 206.0)
            } else {
                (1008.0 + 116.0 * n as f32, 86.0)
            };
            let active = self.drag(ui, self.rect(x - 44.0, y - 63.0, 88.0, 126.0), i, p, reset);
            let angle = |v: f32| PI * (0.75 + 1.5 * v);
            let pt = |v: f32, r: f32| (x + r * angle(v).cos(), y + r * angle(v).sin());
            self.text(x, y - 50.0, SPECS[i].short, 14.0, INK);
            for j in 0..=16 {
                let v = j as f32 / 16.0;
                self.line(
                    &[pt(v, 33.0), pt(v, if j % 4 == 0 { 40.0 } else { 36.0 })],
                    1.3,
                    if j % 4 == 0 { EG_ASH } else { RIM },
                );
            }
            for (v, col) in [(1.0, EG_LINE), (p[i], c)] {
                let arc: Vec<_> = (0..=44).map(|j| pt(v * j as f32 / 44.0, 29.0)).collect();
                self.line(&arc, 5.0, col);
            }
            self.painter.circle_stroke(
                self.pt(x, y),
                23.0 * self.scale,
                Stroke::new(1.5_f32, if active { c } else { RIM }),
            );
            self.line(&[pt(p[i], 3.0), pt(p[i], 21.0)], 3.0, INK);
            self.value(x, y + 51.0, &(SPECS[i].format)(p[i]), 14.0, c);
        }
    }
    fn button(&self, ui: &egui::Ui, r: Rect, id: (usize, usize), label: &str, lit: bool) -> bool {
        let (i, k) = id;
        let a = ui
            .interact(r, ui.id().with(("switch", id)), Sense::click())
            .help(&SPECS[i].name.to_uppercase(), SPECS[i].help);
        let lamp = r.center_top() - Vec2::new(0.0, 9.0) * self.scale;
        self.painter
            .circle_filled(lamp, self.scale * 4.0, if lit { EG_EMBER_LO } else { RIM });
        if lit {
            self.painter.circle_filled(lamp, self.scale * 3.0, ORANGE);
            self.painter.circle_filled(lamp, self.scale * 1.35, INK);
        }
        let bg = if i == CHORUS {
            if k == 0 { ORANGE } else { BLUE }
        } else if lit {
            INK
        } else {
            EG_LINE
        };
        self.fill(r, bg);
        self.fill(
            Rect::from_min_max(r.left_bottom() - Vec2::new(0.0, 4.0 * self.scale), r.max),
            Color32::from_black_alpha(65),
        );
        self.outline(r, if a.hovered() || lit { INK } else { RIM });
        let fg = if lit || i == CHORUS { BLACK } else { INK };
        let x = (r.center().x - self.origin.x) / self.scale;
        let y = (r.center().y - self.origin.y) / self.scale;
        if matches!(i, PULSE | SUB_ON | SAW) {
            if i == SAW {
                self.line(
                    &[
                        (x - 13.0, y + 5.0),
                        (x, y - 6.0),
                        (x, y + 5.0),
                        (x + 13.0, y - 6.0),
                        (x + 13.0, y + 5.0),
                    ],
                    2.0,
                    fg,
                );
            } else {
                let w = if i == PULSE { 6.0 } else { 9.0 };
                self.line(
                    &[
                        (x - 13.0, y + 5.0),
                        (x - w, y + 5.0),
                        (x - w, y - 6.0),
                        (x + w, y - 6.0),
                        (x + w, y + 5.0),
                        (x + 13.0, y + 5.0),
                    ],
                    2.0,
                    fg,
                );
            }
        } else {
            self.value(x, y, label, 14.0, fg);
        }
        a.clicked()
    }
    fn chorus(&self, ui: &egui::Ui, p: &mut [f32], small: bool) {
        let (x, y) = if small {
            (685.0, 138.0)
        } else {
            (1272.0, 176.0)
        };
        self.strip(x, y, 148.0, "C H O R U S");
        let cy = y + if small { 47.0 } else { 90.0 };
        if !small {
            self.text(x + 74.0, y + 45.0, "mode", 14.0, INK);
        }
        let mode = step(p[CHORUS], 2);
        for (i, s) in ["OFF", "I", "II"].iter().enumerate() {
            if self.button(
                ui,
                self.rect(x + 50.0 * i as f32, cy, 47.0, 36.0),
                (CHORUS, i),
                s,
                mode == i,
            ) {
                p[CHORUS] = i as f32 / 2.0;
            }
        }
        if small {
            return;
        }
        let box_y = cy + 52.0;
        self.fill(self.rect(x, box_y, 148.0, 54.0), BLACK);
        self.outline(self.rect(x, box_y, 148.0, 54.0), EG_LINE);
        for (sign, c) in [(-1.0, BLUE), (1.0, ORANGE)] {
            let points: Vec<_> = (0..=90)
                .map(|i| {
                    let v = i as f32 / 90.0;
                    (
                        x + 8.0 + 132.0 * v,
                        box_y
                            + 27.0
                            + (v * TAU * (1.1 + 0.38 * mode as f32) + sign * p[WIDTH] * 1.8).sin()
                                * if mode == 0 { 0.0 } else { 10.0 },
                    )
                })
                .collect();
            self.line(&points, 2.0, c);
        }
    }
}

impl Panel {
    fn logo(&self, small: bool, held: usize) {
        let z = if small { 0.755 } else { 0.955 };
        self.painter.text(
            self.pt(12.0, 28.0 * z),
            egui::Align2::LEFT_CENTER,
            "rusty",
            eg_display(33.0 * z * self.scale),
            INK,
        );
        self.value(153.0 * z, 29.0 * z, "voices", 11.0, EG_ASH);
        for i in 0..6 {
            self.fill(
                self.rect((182.0 + i as f32 * 14.0) * z, 22.0 * z, 10.0 * z, 14.0 * z),
                if i < held { ORANGE } else { RIM },
            );
        }
        // Slanted monoline lettering stays crisp without another font asset.
        let glyphs: &[&[(f32, f32)]] = &[
            &[
                (37., 0.),
                (37., 32.),
                (30., 40.),
                (7., 40.),
                (0., 33.),
                (0., 26.),
            ],
            &[
                (57., 0.),
                (57., 33.),
                (64., 40.),
                (86., 40.),
                (93., 33.),
                (93., 0.),
            ],
            &[
                (112., 40.),
                (112., 0.),
                (117., 0.),
                (144., 40.),
                (149., 40.),
                (149., 0.),
            ],
            &[(202., 0.), (169., 0.), (169., 40.), (202., 40.)],
            &[(169., 20.), (197., 20.)],
            &[(213., 23.), (230., 23.)],
            &[
                (271., 8.),
                (265., 0.),
                (247., 0.),
                (240., 8.),
                (240., 33.),
                (247., 40.),
                (264., 40.),
                (271., 33.),
                (271., 24.),
                (265., 18.),
                (241., 18.),
            ],
        ];
        for (i, glyph) in glyphs.iter().enumerate() {
            let pts: Vec<_> = glyph
                .iter()
                .map(|&(x, y)| ((19.0 + x + (40.0 - y) * 0.14) * z, (61.0 + y) * z))
                .collect();
            self.line(&pts, 12.0 * z, if i == 6 { ORANGE } else { INK });
        }
        self.text(
            157.0 * z,
            130.0 * z,
            "P O L Y P H O N I C    S Y N T H E S I S E R",
            12.5 * z,
            INK,
        );
    }
    fn sunset(&self, ui: &egui::Ui, p: &[f32], small: bool, held: usize) {
        let (x, w) = if small {
            (236.0, 397.0)
        } else {
            (307.0, 413.0)
        };
        let r = self.rect(x, 5.0, w, if small { 128.0 } else { 137.0 });
        if !ui.is_rect_visible(r) {
            return;
        }
        let stage = Self {
            origin: r.min + Vec2::new(0., (r.height() - r.width() * 137. / 640.) * 0.5),
            scale: r.width() / 640.0,
            painter: self.painter.with_clip_rect(r),
        };
        let s = &stage;
        s.fill(r, BLACK);
        for y in 1..=8 {
            for x in 1..=35 {
                s.dot(18.0 * x as f32, 18.0 * y as f32, 0.84, EG_LINE);
            }
        }
        for (x, y, w) in [
            (71.0, 50.0, 82.0),
            (173.0, 35.0, 52.0),
            (417.0, 61.0, 58.0),
            (489.0, 45.0, 90.0),
        ] {
            let y = y - p[AIR] * 23.0;
            let h = w * 0.17;
            s.line(
                &[
                    (x, y),
                    (x + w * 0.16, y),
                    (x + w * 0.16, y - h * 0.45),
                    (x + w * 0.31, y - h * 0.45),
                    (x + w * 0.31, y - h),
                    (x + w * 0.62, y - h),
                    (x + w * 0.62, y - h * 0.45),
                    (x + w * 0.76, y - h * 0.45),
                    (x + w * 0.76, y),
                    (x + w, y),
                ],
                2.2,
                INK,
            );
        }
        for (x, y) in [
            (43., 26.),
            (152., 59.),
            (249., 26.),
            (392., 44.),
            (483., 23.),
            (599., 54.),
        ] {
            s.line(&[(x, y - 5.), (x, y + 5.)], 2., INK);
            s.line(&[(x - 3., y), (x + 3., y)], 2., INK);
        }
        for sign in [-1.0, 1.0] {
            let mut x = 304.0;
            let mut ridge = Vec::new();
            for i in 0..5 {
                let h = (5 - i) as f32 * (4.5 + 3.5 * p[DRIFT]);
                ridge.push((320.0 + sign * x, 91.0 - 0.18 * h));
                x -= 66.0 - 7.0 * i as f32;
                ridge.push((320.0 + sign * x, 91.0 - h));
            }
            ridge.push((320.0 + sign * x, 92.0));
            s.line(&ridge, 2.4, BLUE);
        }
        s.line(&[(16.0, 92.0), (624.0, 92.0)], 2.0, BLUE);
        let y = 76.0 - 23.0 * p[DRIVE];
        s.dot(320.0, y, 46.0, YELLOW);
        for (a, b) in [(78.0, 2.0), (86.0, 3.0), (92.0, 42.0)] {
            s.fill(s.rect(272.0, a, 96.0, b), BLACK);
        }
        let id = ui.id().with(("blink", small));
        let now = ui.input(|s| s.time);
        let last = ui.ctx().data(|d| d.get_temp::<f64>(id)).unwrap_or(now);
        let last = if ui.rect_contains_pointer(self.painter.clip_rect())
            && ui.input(|i| !i.events.is_empty())
        {
            now
        } else {
            last
        };
        ui.ctx().data_mut(|d| d.insert_temp(id, last));
        let age = (now - last).max(0.0);
        let blink = age < 60.0
            && age % 4.0 > 3.84
            && held == 0
            && ui.ctx().style().animation_time > 0.0
            && repaint::lively(ui.ctx());
        for x in [308.0, 332.0] {
            s.painter.rect_filled(
                s.rect(x, y - 16.0, 6.0, if blink { 2.0 } else { 11.0 }),
                3.0,
                BLACK,
            );
        }
        if held > 0 {
            s.dot(320.0, y - 1.0, 5.0, BLACK);
        } else {
            s.line(
                &[
                    (314.0, y - 3.0),
                    (318.0, y + 0.5),
                    (322.0, y + 0.5),
                    (326.0, y - 3.0),
                ],
                2.4,
                BLACK,
            );
        }
        for i in 0..4 {
            let half = (50.0 + 50.0 * i as f32) * (0.43 + 0.81 * p[WIDTH]);
            let wave: Vec<_> = (0..=96)
                .map(|j| {
                    let a = j as f32 / 96.0;
                    (
                        320.0 + (2.0 * a - 1.0) * half,
                        99.0 + i as f32 * 9.0
                            + (a * TAU * (1.3 + 0.54 * i as f32) + i as f32).sin()
                                * (2.2 + 0.6 * i as f32),
                    )
                })
                .collect();
            s.line(&wave, 2.0, ORANGE);
        }
        s.outline(r, RIM);
    }
    fn switches(&self, ui: &egui::Ui, p: &mut [f32]) {
        for (x, label) in [(178.0, "range"), (354.0, "wave"), (927.0, "mode")] {
            self.text(x, 220.0, label, 14.0, INK);
        }
        for (i, label) in ["16′", "8′", "4′"].iter().enumerate() {
            let y = 248.0 + i as f32 * 46.0;
            if self.button(
                ui,
                self.rect(156.0, y, 44.0, 30.0),
                (RANGE, i),
                label,
                step(p[RANGE], 2) == i,
            ) {
                p[RANGE] = i as f32 / 2.0;
            }
            let w = [PULSE, SAW, SUB_ON][i];
            if self.button(ui, self.rect(332.0, y, 44.0, 30.0), (w, 0), "", p[w] >= 0.5) {
                p[w] = f32::from(p[w] < 0.5);
            }
        }
        for (i, label) in ["env", "gate"].iter().enumerate() {
            if self.button(
                ui,
                self.rect(905.0, 259.0 + i as f32 * 64.0, 44.0, 34.0),
                (GATE, i),
                label,
                step(p[GATE], 1) == i,
            ) {
                p[GATE] = i as f32;
            }
        }
    }
    fn full(&self, ui: &egui::Ui, p: &mut [f32], reset: &[f32]) {
        for (x, w, name) in [
            (12., 120., "L F O"),
            (140., 358., "D C O"),
            (506., 72., "H P F"),
            (586., 300., "V C F"),
            (894., 118., "V C A"),
            (1020., 244., "E N V"),
        ] {
            self.strip(x, 176.0, w, name);
            self.line(&[(x + w + 4.0, 211.0), (x + w + 4.0, 392.0)], 1.0, EG_LINE);
        }
        for (i, x) in [
            42., 102., 239., 297., 414., 474., 542., 616., 676., 736., 796., 856., 986., 1050.,
            1111., 1172., 1233.,
        ]
        .into_iter()
        .enumerate()
        {
            self.slider(ui, i, x, p, reset, false);
        }
        self.switches(ui, p);
        self.knobs(ui, p, reset, false);
        self.chorus(ui, p, false);
    }
}

impl Editor {
    fn release_keys(&mut self, studio: &mut Studio) {
        for note in self.sounding.drain(..) {
            studio.stop_audition_note(note);
        }
        self.last = None;
    }
    fn centre(&mut self, studio: &mut Studio) {
        if let Some((node, _)) = self.bend.take() {
            studio.midi_send(node, 0, LiveMidiMessage::PitchBend(8192));
        }
    }
    fn stop(&mut self, studio: &mut Studio) {
        self.release_keys(studio);
        self.centre(studio);
    }
    fn keyboard(&mut self, studio: &mut Studio, ui: &egui::Ui, p: &Panel) {
        p.line(&[(12.0, 404.0), (1420.0, 404.0)], 1.0, EG_LINE);
        p.text(74.0, 428.0, "octave", 14.0, INK);
        for (x, name, amount) in [(12.0, "−", -1), (98.0, "+", 1)] {
            if p.action(
                ui,
                p.rect(x, 444.0, 42.0, 30.0),
                name,
                false,
                "Shift the audition keyboard by one octave.",
            ) {
                self.release_keys(studio);
                self.octave = (self.octave + amount).clamp(-3, 3);
            }
        }
        p.value(76.0, 460.0, &self.octave.to_string(), 14.0, INK);
        if p.action(
            ui,
            p.rect(148.0, 444.0, 57.0, 30.0),
            "hold",
            self.hold,
            "Latch up to six keys. Press a key again to release it.",
        ) {
            self.hold = !self.hold;
            if !self.hold {
                self.release_keys(studio);
            }
        }
        p.text(108.0, 499.0, "bend", 14.0, INK);
        let wheel = p.rect(12.0, 516.0, 193.0, 40.0);
        let resp = ui
            .interact(wheel, ui.id().with("wheel"), Sense::drag())
            .help(
                "BEND",
                "Drag to bend up or down by two semitones. Release to centre.",
            );
        if resp.is_pointer_button_down_on() && ui.input(|i| i.focused) {
            if let Some(pos) = resp.interact_pointer_pos()
                && let Ok(node) = Studio::track_midi_node(self.key.0)
            {
                let v = (((pos.x - wheel.center().x) / (wheel.width() * 0.4)).clamp(-1.0, 1.0)
                    * 8192.0
                    + 8192.0)
                    .min(16383.0) as u16;
                if self.bend.is_some_and(|(old, _)| old != node) {
                    self.centre(studio);
                }
                if self.bend != Some((node, v))
                    && studio.midi_send(node, 0, LiveMidiMessage::PitchBend(v))
                {
                    self.bend = Some((node, v));
                }
            }
        } else {
            self.centre(studio);
        }
        p.fill(wheel, BLACK);
        p.outline(wheel, RIM);
        for i in 0..=12 {
            let x = 24.0 + 14.0 * i as f32;
            p.line(&[(x, 521.), (x, 530.)], 1., RIM);
        }
        let offset = self.bend.map_or(0.0, |(_, n)| (n as f32 - 8192.0) / 8192.0);
        let handle = p.rect(92.0 + offset * 77.0, 520.0, 33.0, 32.0);
        p.fill(handle, EG_GRAPHITE);
        p.outline(handle, RIM);
        p.line(
            &[(108.5 + offset * 77.0, 522.), (108.5 + offset * 77.0, 550.)],
            2.,
            ORANGE,
        );
        let keys = p.rect(224.0, 418.0, 1196.0, 138.0);
        let resp = ui
            .interact(keys, ui.id().with("audition keys"), Sense::drag())
            .help(
                "JUNE-6 KEYBOARD",
                "Press a key or drag across the keyboard to audition the patch.",
            );
        let down = resp.is_pointer_button_down_on() && ui.input(|s| s.focused);
        let base = (36 + 12 * self.octave) as u8;
        let layout = keyboard_layout(keys, base);
        let note = resp
            .interact_pointer_pos()
            .filter(|_| down)
            .and_then(|at| hit(&layout, at));
        if note != self.last {
            if !self.hold {
                self.release_keys(studio);
            }
            if let Some(n) = note {
                if let Some(i) = self.sounding.iter().position(|&(_, key)| key == n) {
                    studio.stop_audition_note(self.sounding.remove(i));
                } else if self.sounding.len() < 6
                    && let Some(key) = studio.start_audition_note_velocity(self.key.0, n, 100)
                {
                    self.sounding.push(key);
                }
            }
            self.last = note;
        }
        for (n, r, black) in layout {
            let lit = self.sounding.iter().any(|&(_, key)| key == n);
            p.fill(
                r,
                if lit {
                    ORANGE
                } else if black {
                    BG
                } else {
                    INK
                },
            );
            p.fill(
                Rect::from_min_max(r.left_bottom() - Vec2::new(0.0, 5.0 * p.scale), r.max),
                if black {
                    BLACK
                } else {
                    Color32::from_black_alpha(42)
                },
            );
            if n % 12 == 0 {
                p.painter.text(
                    r.left_bottom() + Vec2::new(5.0, -10.0) * p.scale,
                    egui::Align2::LEFT_BOTTOM,
                    format!("C{}", (n / 12) as i32 - 1),
                    eg_mono(11.0 * p.scale),
                    BG,
                );
            }
        }
    }
}

fn keyboard_layout(r: Rect, base: u8) -> Vec<(u8, Rect, bool)> {
    let w = r.width() / 29.0;
    let mut keys = Vec::with_capacity(49);
    for black in [false, true] {
        let mut x = r.left();
        for offset in 0..=48 {
            let accidental = matches!(offset % 12, 1 | 3 | 6 | 8 | 10);
            if accidental == black {
                let key = if black {
                    Rect::from_min_size(
                        egui::pos2(x - 0.31 * w, r.top()),
                        Vec2::new(w * 0.62, 0.61 * r.height()),
                    )
                } else {
                    Rect::from_min_size(
                        egui::pos2(x + 0.9, r.top()),
                        Vec2::new(w - 1.8, r.height()),
                    )
                };
                keys.push((base + offset, key, black));
            }
            if !accidental {
                x += w;
            }
        }
    }
    keys
}
fn hit(keys: &[(u8, Rect, bool)], at: egui::Pos2) -> Option<u8> {
    keys.iter()
        .rev()
        .find(|(_, r, _)| r.contains(at))
        .map(|k| k.0)
}

impl Studio {
    fn june_change(&mut self, key: (u64, u64), before: &[f32], p: &[f32]) {
        if before == p {
            return;
        }
        self.set_native_values(key.0, p, None);
        for (i, &value) in p.iter().enumerate() {
            if before[i] != value {
                self.automation_knob_change(
                    key.0,
                    AutomationTarget::DeviceParam {
                        device_uid: key.1,
                        param: i as u16,
                    },
                    value,
                );
            }
        }
    }
    pub(super) fn june_card(&mut self, ui: &mut egui::Ui, track: u64, p: &mut [f32], name: &str) {
        let Some(key) = self.instrument_key(track) else {
            return;
        };
        let before = p.to_vec();
        let reset = PRESETS[BuiltinKind::June.preset_index(name).unwrap_or(0)].values;
        let s = (ui.available_width() / 844.0).min(1.0);
        let card = Panel::new(ui, 844.0, 272.0, s);
        let id = egui::Id::new(EDIT);
        let editor = ui
            .ctx()
            .data(|d| d.get_temp::<Editor>(id))
            .filter(|e| e.key == key);
        card.strip(10.0, 112.0, 100.0, "V C F");
        card.strip(116.0, 112.0, 100.0, "E N V");
        for (i, x) in [(CUT, 35.), (RES, 85.), (ATTACK, 141.), (RELEASE, 191.)] {
            card.slider(ui, i, x, p, reset, true);
        }
        card.knobs(ui, p, reset, true);
        card.chorus(ui, p, true);
        let held = editor.as_ref().map_or(0, |e| e.sounding.len());
        card.logo(true, held);
        card.sunset(ui, p, true, held);
        self.draw_native_scope(ui, card.rect(641., 5., 192., 128.), key);
        if card.action(
            ui,
            card.rect(685., 233., 148., 31.),
            if editor.is_some() { "close" } else { "expand" },
            editor.is_some(),
            "Open or close the full JUNE-6 panel and keyboard.",
        ) {
            let old = ui.ctx().data_mut(|d| d.remove_temp::<Editor>(id));
            if let Some(mut old) = old {
                old.stop(self);
            }
            if editor.is_none() {
                ui.ctx().data_mut(|d| {
                    d.insert_temp(
                        id,
                        Editor {
                            key,
                            ..Editor::default()
                        },
                    )
                });
            }
        }
        self.june_change(key, &before, p);
    }
    pub(super) fn june_window(&mut self, ctx: &egui::Context) {
        let id = egui::Id::new(EDIT);
        let Some(mut e) = ctx.data_mut(|d| d.remove_temp::<Editor>(id)) else {
            return;
        };
        let track = e.key.0;
        if self.displayed_channel() != Some(track) || self.instrument_key(track) != Some(e.key) {
            e.stop(self);
            return;
        }
        let Some((BuiltinKind::June, mut p, name)) = self.native_device_of(track) else {
            e.stop(self);
            return;
        };
        if !ctx.input(|i| i.focused) {
            e.stop(self);
        }
        let idx = BuiltinKind::June.preset_index(&name).unwrap_or(0);
        let reset = PRESETS[idx].values;
        let before = p.clone();
        let screen = ctx.content_rect();
        let geometry =
            NativeWindowGeometry::new(Vec2::new(1432.0, 568.0), Vec2::new(0.0, 48.0), 0.52);
        let scale = geometry.fit_scale(screen.size() - Vec2::new(36.0, 92.0));
        let size = geometry.preferred_outer(scale);
        let mut close = false;
        let mut preset = None;
        let mut action = None;
        let editing = !self.audio_take_active();
        eg_window("june-6")
            .title_bar(false)
            .resizable(true)
            .scroll([true, true])
            .default_pos(screen.center() - size * 0.5)
            .default_size(size)
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(BG)
                    .stroke(Stroke::new(1.0_f32, RIM))
                    .inner_margin(8),
            )
            .show(ctx, |ui| {
                let width = ui
                    .available_width()
                    .max(geometry.design.x * geometry.min_scale);
                ui.set_width(width);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(
                        egui::RichText::new("instrument")
                            .font(eg_display(16.0))
                            .color(INK),
                    );
                    if let Some(info) =
                        self.preset_info(PresetTarget::Instrument { track }, editing)
                    {
                        action = preset_row_ui(ui, &info);
                    }
                    if width < 1150.0 {
                        ui.end_row();
                    } else {
                        ui.add_space(12.);
                    }
                    ui.label(egui::RichText::new("memory").color(EG_ASH));
                    ui.add_enabled_ui(editing, |ui| {
                        for (i, memory) in PRESETS.iter().enumerate() {
                            if eg_key(
                                ui,
                                ("june memory", i),
                                Vec2::new(32.0, 25.0),
                                &(i + 1).to_string(),
                                idx == i,
                                EgKeyStyle::Toggle,
                            )
                            .help("MEMORY", format!("Load {}.", memory.name))
                            .clicked()
                            {
                                preset = Some(i);
                            }
                        }
                        if eg_key(
                            ui,
                            "reset june",
                            Vec2::new(58., 25.),
                            "reset",
                            false,
                            EgKeyStyle::Toggle,
                        )
                        .help("RESET", "Restore the original factory memory.")
                        .clicked()
                        {
                            preset = Some(idx);
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close = eg_key(
                            ui,
                            "close june",
                            Vec2::new(55., 25.),
                            "close",
                            false,
                            EgKeyStyle::Toggle,
                        )
                        .help(
                            "CLOSE",
                            "Release the keyboard and return to the compact view.",
                        )
                        .clicked();
                        if ui.available_width() > 154.0 {
                            ui.label(
                                egui::RichText::new(if before != reset {
                                    "edited".to_owned()
                                } else {
                                    format!("memory {:02}", idx + 1)
                                })
                                .font(eg_mono(13.))
                                .color(ORANGE),
                            );
                        }
                    });
                });
                ui.separator();
                let available = ui.available_size();
                let scale = (available.x / geometry.design.x)
                    .min(available.y / geometry.design.y)
                    .max(geometry.min_scale);
                let body = Panel::new(ui, 1432., 568., scale);
                body.full(ui, &mut p, reset);
                for (i, x, w, left, right) in [
                    (PWM_LFO, 179., 211., "pwm · man", "pwm · lfo"),
                    (INVERT, 601., 201., "env · +", "env · −"),
                ] {
                    let on = p[i] >= 0.5;
                    if body.action(
                        ui,
                        body.rect(x, 147., w, 24.),
                        if on { right } else { left },
                        on,
                        SPECS[i].help,
                    ) {
                        p[i] = f32::from(!on);
                    }
                }
                e.keyboard(self, ui, &body);
                let held = e.sounding.len();
                body.logo(false, held);
                body.sunset(ui, &p, false, held);
                self.draw_native_scope(ui, body.rect(728., 5., 216., 137.), e.key);
            });
        if let Some(a) = action {
            self.apply_preset_action(a);
        } else if let Some(i) = preset {
            let patch = &PRESETS[i];
            self.set_native_values(track, patch.values, Some(patch.name));
        } else {
            self.june_change(e.key, &before, &p);
        }
        if close {
            e.stop(self);
        } else {
            ctx.data_mut(|d| d.insert_temp(id, e));
        }
    }
}

#[cfg(test)]
#[path = "studio_june_tests.rs"]
mod tests;
