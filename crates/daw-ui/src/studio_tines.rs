// SPDX-License-Identifier: GPL-3.0-or-later
//! Tines 73 shares the effect strip's stage, knob gestures and colour order.
use super::*;
use daw_core::native_params::tines::{PAGES, PRESETS, SPECS};

#[cfg(test)]
#[path = "studio_tines_tests.rs"]
mod tests;

impl Studio {
    pub(super) fn tines_panel(
        &mut self,
        ui: &mut egui::Ui,
        track: u64,
        values: &mut [f32],
        state: &mut NativePanelState,
        preset: Option<usize>,
        edited: bool,
    ) -> Option<usize> {
        ui.push_id(("tines", track), |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8., 4.);
            let mut load = None;
            ui.with_layout(native_columns(ui, 732.), |ui| {
                ui.vertical(|ui| {
                    ui.set_width(344.0_f32.min(ui.available_width()));
                    title(ui);
                    ui.add_space(4.);
                    load = preset_keys(ui, preset, edited);
                    ui.add_space(4.);
                    self.tines_keyboard(ui);
                });
                ui.add_space(8.);
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width().min(424.));
                    let pressed = self.keyboard_mouse_note.is_some()
                        || !self.keyboard_held.is_empty()
                        || !self.computer_keyboard_held.is_empty();
                    if let Some(i) = load {
                        values.copy_from_slice(PRESETS[i].values);
                    }
                    controls(ui, state, values, load.or(preset), pressed);
                });
            });
            load
        })
        .inner
    }
}

fn title(ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("rusty tines 73")
                .font(eg_display(28.))
                .color(EG_BONE),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new("32 voices")
                    .font(eg_mono(10.))
                    .color(EG_ASH),
            );
        });
    });
    let credit = BuiltinKind::Tines.credit();
    let source = "https://github.com/sfzinstruments/jlearman.jRhodes3d";
    let licence = "https://creativecommons.org/licenses/by/4.0/";
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.;
        ui.hyperlink_to(egui::RichText::new("jRhodes3d").font(eg_ui(11.)), source)
            .help("SAMPLES", "Stereo recordings decoded losslessly to PCM. Rusty adapts the key map and adds effects.");
        ui.label(egui::RichText::new(format!("by {}  ·",credit.authors)).font(eg_ui(11.)).color(EG_ASH));
        ui.hyperlink_to(egui::RichText::new(credit.licence).font(eg_ui(11.)), licence)
            .help("LICENCE","Read the attribution licence for the samples.");
    });
}

fn preset_keys(ui: &mut egui::Ui, preset: Option<usize>, edited: bool) -> Option<usize> {
    let mut load = None;
    for (row, pair) in PRESETS.chunks(2).enumerate() {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 8.) * 0.5;
            for (col, sound) in pair.iter().enumerate() {
                let i = 2 * row + col;
                let current = preset == Some(i);
                let label = if current && edited {
                    format!("{} *", sound.name)
                } else {
                    sound.name.into()
                };
                if eg_key(
                    ui,
                    ("sound", i),
                    Vec2::new(width, 24.),
                    &label,
                    current,
                    EgKeyStyle::Toggle,
                )
                .help(
                    "PRESET",
                    "Load this sound. A star marks changes to the current preset.",
                )
                .clicked()
                {
                    load = Some(i);
                }
            }
        });
    }
    load
}

fn controls(
    ui: &mut egui::Ui,
    state: &mut NativePanelState,
    values: &mut [f32],
    preset: Option<usize>,
    pressed: bool,
) {
    ui.horizontal(|ui| {
        let width = (ui.available_width() - 24.) / 4.;
        for (i, page) in PAGES.iter().enumerate() {
            let label = format!("{} {}", i + 1, page.label);
            if eg_key(
                ui,
                ("page", i),
                Vec2::new(width, 24.),
                &label,
                state.page == i,
                EgKeyStyle::Toggle,
            )
            .help("PAGE", format!("Show the {} controls.", page.label))
            .clicked()
            {
                state.page = i;
            }
        }
    });
    let stage = fx_stage(ui);
    let reset = PRESETS[preset.unwrap_or(0)].values;
    fx_dials(ui, 4, |ui| {
        for &index in PAGES[state.page].params {
            let spec = SPECS[index];
            if eg_device_knob(
                ui,
                index,
                spec.short,
                &mut values[index],
                0.0..=1.,
                reset[index],
                spec.format,
                spec.help,
            ) {
                state.focus = Some(index);
            }
        }
    });
    paint_tines(ui, stage, state.page, values, pressed);
}

// One small eye blink every four seconds. Do not schedule idle frames for
// offscreen panels, reduced motion, a drag or a resting application.
fn blinking(ui: &egui::Ui) -> bool {
    if ui.ctx().style().animation_time <= 0. {
        return false;
    }
    let id = ui.id().with("last-tines-input");
    let (now, input) = ui.input(|i| (i.time, !i.events.is_empty()));
    let age = ui.ctx().data_mut(|d| {
        let stamp = d.get_temp_mut_or_insert_with(id, || now);
        if input {
            *stamp = now;
        }
        now - *stamp
    });
    if age >= 60. || input {
        return false;
    }
    let phase = now.rem_euclid(4.);
    let blink = phase < 0.12;
    ui.ctx()
        .request_repaint_after(Duration::from_secs_f64(if blink {
            0.12 - phase
        } else {
            4. - phase
        }));
    blink
}

fn paint_tines(ui: &egui::Ui, rect: Rect, page: usize, values: &[f32], pressed: bool) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter_at(rect);
    let at = |x: f32, y: f32| rect.center() + Vec2::new(x * rect.width() / 400., y);
    let line = |x, y, u, v, ink| {
        p.line_segment([at(x, y), at(u, v)], Stroke::new(2.0_f32, ink));
    };
    let block = |x, y, w, h, ink| {
        p.rect_filled(Rect::from_center_size(at(x, y), Vec2::new(w, h)), 0., ink);
    };
    let circle = |x, y, r, ink| {
        p.circle_filled(at(x, y), r, ink);
    };
    let ring = |x, y, r, ink| {
        p.circle_stroke(at(x, y), r, Stroke::new(2.0_f32, ink));
    };
    let blink = blinking(ui);
    let eyes = |x, y| {
        for dx in [-4., 4.] {
            if blink {
                line(x + dx - 2., y, x + dx + 2., y, EG_VOID);
            } else {
                circle(x + dx, y, 1.8, EG_VOID);
            }
        }
    };
    p.rect_filled(rect, 0., EG_VOID);
    p.rect_stroke(
        rect,
        0.,
        Stroke::new(1.0_f32, EG_LINE),
        egui::StrokeKind::Inside,
    );
    for x in -10..=10 {
        for y in -2..=2 {
            circle(x as f32 * 18., y as f32 * 18., 0.8, EG_LINE);
        }
    }
    let [a, b, c, d] = std::array::from_fn(|i| values[PAGES[page].params[i]]);
    let [blue, gold, white, red] = [EG_COBALT, EG_AMBER, EG_BONE, EG_EMBER];
    let base = EG_LINE2;
    match page {
        0 => {
            // A hammer pivots up to strike a long steel tine.
            let y = if pressed { -10. } else { 22. - 26. * a };
            line(-174., 34., -102., 34., base);
            line(-162., 30., -87., y, blue);
            circle(-162., 30., 6., blue);
            block(-87., y, 26., 20., blue);
            eyes(-87., y - 2.);
            line(-168., -20., 74., -20., white);
            block(-166., -20., 12., 32., base);
            block(54., -20., 12. + 18. * c, 12., white);
            for n in -2..=2 {
                let t = n as f32;
                line(
                    -87. + t * 7.,
                    -28. + t.abs() * 2.,
                    -87. + t * (9. + b * 6.),
                    -32. - b * 15. + t.abs() * 4.,
                    gold,
                );
            }
            for n in 0..3 {
                let r = 9. + n as f32 * 7.;
                line(52. - r, -4., 52., -4. + (n as f32 + 1.) * 9. * c, white);
                line(52., -4. + (n as f32 + 1.) * 9. * c, 52. + r, -4., white);
            }
            let x = 155. - 44. * d;
            block(x, -20., 42., 14., red);
            for n in -2..=2 {
                block(x + n as f32 * 6., -20., 3., 30., red);
            }
            line(x + 22., -20., 184., -20., red);
            line(184., -20., 184., 32., base);
            circle(184., 32., 4., red);
        }
        1 => {
            let end = -163. + 92. * a;
            block(-168., -4., 12., 36., base);
            line(-164., -4., end, -4., blue);
            circle(end, -4., 5., blue);
            let y = if pressed { -35. } else { -12. - 22. * b };
            block(-51., y, 36., 16., gold);
            eyes(-51., y);
            line(-51., y - 8., -51., -46., gold);
            line(end, -4., 42., -4., base);
            block(40., 27., 66., 12., white);
            block(40., 7., 6., 28., white);
            for i in -1..=1 {
                let t = i as f32;
                line(
                    40. + t * 10.,
                    -14.,
                    40. + t * (12. + c * 12.),
                    -18. - 22. * c,
                    white,
                );
            }
            line(91., 0., 180., 0., base);
            line(98., 28. * (d - 0.5), 166., -56. * (d - 0.5), red);
            circle(166., -56. * (d - 0.5), 6., red);
        }
        2 => {
            block(-101., 0., 172., 86., base);
            block(-101., 0., 168., 82., EG_VOID);
            ring(-143., 0., 34., blue);
            circle(-143., 0., 11. + 20. * a, blue);
            eyes(-143., -2.);
            circle(-143., 5., 2.8, EG_VOID);
            ring(-54., 0., 23., gold);
            circle(-54., 0., 5. + 15. * b, gold);
            for i in 0..72 {
                let y =
                    |k: f32| ((k * std::f32::consts::TAU / 36.).sin() * (1. + c * 5.)).tanh() * 27.;
                let t = i as f32;
                line(10. + t, y(t), 11. + t, y(t + 1.), white);
            }
            for i in 0..10 {
                block(
                    146.,
                    36. - i as f32 * 8.,
                    44.,
                    5.,
                    if i as f32 + 0.5 <= d * 10. { red } else { base },
                );
            }
        }
        _ => {
            let x = 105. + 57. * c;
            for side in [-1., 1.] {
                let y = side * 17. * a;
                ring(x * side, 0., 34., white);
                circle(x * side, y, 14., blue);
                eyes(x * side, y - 2.);
                circle(x * side, y + 5., 3., EG_VOID);
            }
            for i in 0..128 {
                let t = i as f32;
                let wave =
                    |x: f32| -16. + (x * std::f32::consts::TAU * (1. + 4. * b) / 128.).sin() * 14.;
                line(t - 64., wave(t), t - 63., wave(t + 1.), gold);
            }
            for i in 0..24 {
                let x = -60. + i as f32 * 5.;
                let h = if i % 2 == 0 {
                    3. + 11. * d
                } else {
                    -3. - 11. * d
                };
                line(x, 22. - h, x + 5., 22. + h, red);
            }
        }
    }
}

// Whites first for painting, blacks first for hit testing.
type Keybed = [(u8, Rect, bool); 24];

fn keys(area: Rect) -> Keybed {
    let width = area.width() / 14.;
    std::array::from_fn(|i| {
        let (key, x, w, h) = if i < 14 {
            let key = [0, 2, 4, 5, 7, 9, 11][i % 7] + 12 * (i / 7) as u8;
            (key, i as f32, 1., 1.)
        } else {
            let j = i - 14;
            let key = [1, 3, 6, 8, 10][j % 5] + 12 * (j / 5) as u8;
            let boundary = [1, 2, 4, 5, 6][j % 5] + 7 * (j / 5);
            (key, boundary as f32 - 0.27, 0.54, 0.56)
        };
        let rect = Rect::from_min_size(
            area.min + Vec2::new(x * width, 0.),
            Vec2::new(w * width, h * area.height()),
        );
        (key, rect, i >= 14)
    })
}

fn hit(keys: &Keybed, pos: Pos2) -> Option<(u8, u8)> {
    let &(key, rect, _) = keys.iter().rev().find(|(_, rect, _)| rect.contains(pos))?;
    let depth = (pos.y - rect.top()) / rect.height();
    Some((key, (20. + 107. * depth).round() as u8))
}

// The channel strip and the floating editor can both show the same instrument.
// Only the view holding the pointer may keep the shared audition voice alive.
fn pointer_id() -> egui::Id {
    egui::Id::new("tines-held-pass")
}
pub(super) fn held(ctx: &egui::Context, previous: bool) -> bool {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<u64>(pointer_id()))
        .is_some_and(|seen| seen == pass || (previous && seen + 1 == pass))
}

impl Studio {
    fn tines_keyboard(&mut self, ui: &mut egui::Ui) {
        let base = (60 + 12 * i32::from(self.keyboard_octave)).clamp(24, 84) as u8;
        ui.label(
            egui::RichText::new("soft at the top  ·  strike harder near the front")
                .font(eg_ui(11.))
                .color(EG_ASH),
        );
        let (area, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 60.),
            Sense::click_and_drag(),
        );
        let keys = keys(area);
        let target = response
            .interact_pointer_pos()
            .filter(|_| {
                response.is_pointer_button_down_on()
                    && ui.input(|i| i.focused && i.pointer.primary_down())
            })
            .and_then(|pos| hit(&keys, pos));
        response.help(
            "KEYBOARD",
            "Press or drag across the keys. Strike closer to the front for a harder sound.",
        );
        if let Some((key, velocity)) = target {
            let note = base + key;
            let pass = ui.ctx().cumulative_pass_nr();
            ui.ctx().data_mut(|d| d.insert_temp(pointer_id(), pass));
            if self.keyboard_mouse_note.map(|(_, held)| held) != Some(note) {
                if let Some(old) = self.keyboard_mouse_note.take() {
                    self.stop_audition_note(old);
                }
                self.keyboard_mouse_note = self.start_audition_note_velocity(note, velocity);
            }
        }
        let p = ui.painter_at(area);
        for (key, rect, black) in keys {
            let note = base + key;
            let on = self.keyboard_mouse_note.is_some_and(|(_, n)| n == note)
                || self.keyboard_held.values().any(|&(_, n)| n == note)
                || self
                    .computer_keyboard_held
                    .values()
                    .any(|&(n, _, _)| n == note);
            let ink = if on {
                EG_EMBER
            } else if black {
                EG_VOID
            } else {
                EG_BONE
            };
            p.rect_filled(rect.shrink2(Vec2::new(0.75, 0.)), 0., ink);
            if key.is_multiple_of(12) {
                p.text(
                    rect.center_bottom() - Vec2::new(0., 10.),
                    egui::Align2::CENTER_CENTER,
                    format!("C{}", note / 12 - 1),
                    eg_mono(10.),
                    EG_CARBON,
                );
            }
        }
    }

    pub(super) fn finish_tines_pointer(&mut self, ctx: &egui::Context) {
        if held(ctx, true) && !held(ctx, false) {
            ctx.data_mut(|d| d.remove::<u64>(pointer_id()));
            if let Some(old) = self.keyboard_mouse_note.take() {
                self.stop_audition_note(old);
            }
        }
    }
}
