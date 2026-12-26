// SPDX-License-Identifier: GPL-3.0-or-later
// LNF-1 native device panel. Ember/Grid gives native devices a light chassis
// (EG_CHASSIS) inside the black DAW, with a black display and light knobs
// whose value arcs glow ember. Parameters are applied by rebuilding only after
// the drag ends, keeping the audio callback lock-free.

use super::*;

const LNF_CHASSIS: Color32 = EG_CHASSIS;
const LNF_EDGE: Color32 = Color32::from_rgb(189, 186, 178);
const LNF_KEY: Color32 = Color32::from_rgb(245, 244, 240);
const LNF_KEY_DARK: Color32 = EG_CHASSIS_INK;
const LNF_INK: Color32 = EG_CHASSIS_INK;
const LNF_DIM: Color32 = Color32::from_rgb(111, 108, 102);
const LNF_ORANGE: Color32 = EG_EMBER;

const LNF_DISPLAY_WIDTH: f32 = 448.0;

impl Studio {
    pub(super) fn draw_lnf1_device(&mut self, ui: &mut egui::Ui) {
        let selected = self.selected_track.and_then(|id| {
            self.project
                .tracks
                .iter()
                .find(|track| track.id == id && track.kind == TrackKind::Midi)
                .map(|track| track.id)
        });
        let Some(track_id) = selected else {
            ui.weak("select a midi track to place the LNF-1 piano device.");
            return;
        };
        let assigned = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .is_some_and(|instrument| instrument.bank == LNF1_INSTRUMENT_BANK);
        if !assigned {
            ui.label(
                egui::RichText::new("LNF-1 · PIANO DEVICE")
                    .size(12.0)
                    .color(LNF_INK),
            );
            ui.weak("original two-mode piano engine. no gpl source or sample data is bundled.");
            if ui
                .button("load LNF-1 on selected midi track")
                .help("LOAD LNF-1", "load the piano on the selected midi track.")
                .clicked()
            {
                if !self.can_assign_flat_instrument(track_id) {
                    return;
                }
                if let Some(track) = self.project.track_mut(track_id) {
                    track.instrument = Some(BuiltinInstrument::lnf1(
                        *daw_engine::Lnf1Params::default().values(),
                    ));
                }
                self.soundfont_rebuild_pending = true;
                self.dirty = true;
                self.status =
                    "LNF-1 loaded — start playback or use the keyboard to audition".into();
            }
            ui.separator();
            ui.weak("the existing instrument tab remains available for soundfont tracks.");
            return;
        }

        let mut params = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.lnf1_params)
            .map(daw_engine::Lnf1Params::from_values)
            .unwrap_or_default();
        let mut changed = false;
        let values_before = *params.values();
        let electric = params.get(daw_engine::Lnf1ParamId::Instrument) >= 0.5;
        egui::Frame::new()
            .fill(LNF_CHASSIS)
            .stroke(Stroke::new(1.0_f32, LNF_EDGE))
            .corner_radius(egui::CornerRadius::same(6))
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (led, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                    eg_led(ui.painter(), led.center(), true, EG_EMBER);
                    ui.label(
                        egui::RichText::new("LNF-1")
                            .font(eg_display(15.0))
                            .color(LNF_INK),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new("PIANO · NATIVE · 32 VOICES")
                            .font(eg_mono(9.0))
                            .color(LNF_DIM),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!("{}k", self.sample_rate / 1000))
                                .monospace()
                                .size(10.0)
                                .color(LNF_DIM),
                        );
                    });
                });
                ui.add_space(6.0);
                ui.with_layout(native_columns(ui, 880.0), |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(LNF_DISPLAY_WIDTH.min(ui.available_width()));
                        ui.horizontal(|ui| {
                            let mut acoustic = !electric;
                            if ui
                                .selectable_label(acoustic, "a · acoustic")
                                .help("ACOUSTIC", "play the acoustic piano model.")
                                .clicked()
                            {
                                acoustic = true;
                                params.set(daw_engine::Lnf1ParamId::Instrument, 0.0);
                                changed = true;
                            }
                            if ui
                                .selectable_label(!acoustic, "e · electric")
                                .help("ELECTRIC", "play the electric piano model.")
                                .clicked()
                            {
                                params.set(daw_engine::Lnf1ParamId::Instrument, 1.0);
                                changed = true;
                            }
                            ui.add_space(14.0);
                            for page in daw_engine::Lnf1Page::ALL {
                                let label = match page {
                                    daw_engine::Lnf1Page::Tune => "1 tune",
                                    daw_engine::Lnf1Page::Envelope => "2 env",
                                    daw_engine::Lnf1Page::Tone => "3 tone",
                                    daw_engine::Lnf1Page::Fx => "4 fx",
                                    daw_engine::Lnf1Page::Room => "5 room",
                                };
                                if ui
                                    .selectable_label(self.lnf1_page == page, label)
                                    .help("PAGE", format!("show the {} controls.", &label[2..]))
                                    .clicked()
                                {
                                    self.lnf1_page = page;
                                }
                            }
                        });
                        ui.add_space(6.0);
                        draw_lnf1_display(ui, &params, self.lnf1_page);
                    });
                    ui.add_space(14.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            for (slot, param) in self
                                .lnf1_page
                                .controls(params.get(daw_engine::Lnf1ParamId::Instrument) >= 0.5)
                                .into_iter()
                                .enumerate()
                            {
                                let column = egui::Layout::top_down(egui::Align::Center);
                                ui.allocate_ui_with_layout(Vec2::new(84.0, 96.0), column, |ui| {
                                    ui.set_width(84.0);
                                    if let Some(id) = param {
                                        let spec = daw_engine::PARAM_SPECS[id.index()];
                                        let mut value = params.get(id);
                                        if draw_lnf1_encoder(ui, slot, spec.name, &mut value, spec)
                                        {
                                            params.set(id, value);
                                            changed = true;
                                        }
                                    } else {
                                        draw_lnf1_empty_encoder(ui, slot);
                                    }
                                });
                                if slot != 3 {
                                    ui.add_space(8.0);
                                }
                            }
                        });
                        ui.separator();
                        self.draw_lnf1_keyboard(ui);
                    });
                });
            });
        if changed {
            if let Some(track) = self.project.track_mut(track_id)
                && let Some(instrument) = track.instrument.as_mut()
            {
                instrument.lnf1_params = Some(*params.values());
                self.instrument_handles
                    .publish_lnf1((track_id, instrument.uid), params);
            }
            self.dirty = true;
            // Maker a moved encoder a confirmed gesture: write its lane.
            let uid = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .and_then(|track| track.instrument.as_ref())
                .map(|instrument| instrument.uid);
            if let Some(uid) = uid {
                let values_after = *params.values();
                for (param, (before, after)) in
                    values_before.iter().zip(values_after.iter()).enumerate()
                {
                    if before != after
                        && let Some(info) = daw_core::params::instrument_param_info(
                            self.project
                                .tracks
                                .iter()
                                .find(|track| track.id == track_id)
                                .and_then(|track| track.instrument.as_ref())
                                .expect("instrument checked above"),
                            param as u16,
                        )
                    {
                        self.automation_knob_change(
                            track_id,
                            AutomationTarget::DeviceParam {
                                device_uid: uid,
                                param: info.index,
                            },
                            info.normalize(*after),
                        );
                    }
                }
            }
        }
    }

    pub(super) fn draw_lnf1_keyboard(&mut self, ui: &mut egui::Ui) -> bool {
        let whites: [u8; 14] = [0, 2, 4, 5, 7, 9, 11, 12, 14, 16, 17, 19, 21, 23];
        let base = 60 + i32::from(self.keyboard_octave) * 12;
        ui.label(
            egui::RichText::new("keyboard · z/x octave · sustain via midi cc64")
                .monospace()
                .size(9.0)
                .color(LNF_DIM),
        );
        let width = ui.available_width().min(620.0);
        let key_width = width / whites.len() as f32;
        let (area, _) = ui.allocate_exact_size(Vec2::new(width, 56.0), Sense::hover());
        help_at(ui, area, "KEYBOARD", "click a key to hear the piano.");
        let painter = ui.painter_at(area);
        let mut target = None;
        for (index, semitone) in whites.iter().enumerate() {
            let rect = Rect::from_min_size(
                Pos2::new(area.left() + index as f32 * key_width, area.top()),
                Vec2::new(key_width - 2.0, 54.0),
            );
            let note = (base + i32::from(*semitone)).clamp(0, 127) as u8;
            let response = ui.interact(
                rect,
                ui.id().with(("lnf_white", index)),
                Sense::click_and_drag(),
            );
            if response.is_pointer_button_down_on() {
                target = Some(note);
            }
            let held = self
                .keyboard_mouse_note
                .is_some_and(|(_, active)| active == note);
            painter.rect_filled(
                rect,
                3.0,
                if held {
                    LNF_ORANGE.gamma_multiply(0.65)
                } else {
                    LNF_KEY
                },
            );
            painter.rect_stroke(
                rect,
                3.0,
                Stroke::new(1.0_f32, LNF_EDGE),
                egui::StrokeKind::Inside,
            );
            if semitone % 12 == 0 {
                painter.text(
                    rect.center_bottom() - Vec2::new(0.0, 9.0),
                    egui::Align2::CENTER_CENTER,
                    format!(
                        "C{}",
                        4 + self.keyboard_octave + i8::try_from(*semitone / 12).unwrap_or(0)
                    ),
                    FontId::monospace(9.0),
                    LNF_DIM,
                );
            }
        }
        // Deliberately flat black-key row: this preserves the LNF device-grid
        // language instead of drawing a perspective piano keyboard.
        for before_white in [0_usize, 1, 3, 4, 5, 7, 8, 10, 11, 12] {
            let x = area.left() + (before_white + 1) as f32 * key_width - key_width * 0.24;
            let black =
                Rect::from_min_size(Pos2::new(x, area.top()), Vec2::new(key_width * 0.46, 26.0));
            painter.rect_filled(black, 2.0, LNF_KEY_DARK);
            painter.rect_stroke(
                black,
                2.0,
                Stroke::new(1.0_f32, Color32::BLACK),
                egui::StrokeKind::Inside,
            );
        }
        let changed = !studio_tines::held(ui.ctx(), false)
            && self.keyboard_mouse_note.map(|(_, note)| note) != target;
        if changed {
            if let Some(previous) = self.keyboard_mouse_note.take() {
                self.stop_audition_note(previous);
            }
            self.keyboard_mouse_note = target.and_then(|note| self.start_audition_note(note));
        }
        changed
    }
}

fn draw_lnf1_display(
    ui: &mut egui::Ui,
    params: &daw_engine::Lnf1Params,
    page: daw_engine::Lnf1Page,
) {
    let width = ui.available_width().min(LNF_DISPLAY_WIDTH);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 168.0), Sense::hover());
    help_at(
        ui,
        rect,
        "LNF-1 DISPLAY",
        "the current page. the encoders below change it.",
    );
    let painter = ui.painter_at(rect);
    eg_lcd_backdrop(&painter, rect);
    let title = match page {
        daw_engine::Lnf1Page::Tune => "tune",
        daw_engine::Lnf1Page::Envelope => "env",
        daw_engine::Lnf1Page::Tone => "tone",
        daw_engine::Lnf1Page::Fx => "fx",
        daw_engine::Lnf1Page::Room => "room",
    };
    let instrument = if params.get(daw_engine::Lnf1ParamId::Instrument) >= 0.5 {
        "E"
    } else {
        "A"
    };
    painter.text(
        rect.left_top() + Vec2::new(10.0, 8.0),
        egui::Align2::LEFT_TOP,
        title,
        FontId::monospace(11.0),
        Color32::WHITE,
    );
    painter.text(
        rect.right_top() + Vec2::new(-10.0, 8.0),
        egui::Align2::RIGHT_TOP,
        format!("{}  01 grand", instrument),
        FontId::monospace(10.0),
        Color32::WHITE,
    );
    let center = rect.center() + Vec2::new(0.0, 10.0);
    match page {
        daw_engine::Lnf1Page::Tune => {
            painter.line_segment(
                [
                    Pos2::new(rect.left() + 18.0, center.y),
                    Pos2::new(rect.right() - 18.0, center.y),
                ],
                Stroke::new(1.0_f32, Color32::DARK_GRAY),
            );
            let stretch = params.get(daw_engine::Lnf1ParamId::StretchTuning) / 50.0;
            let fine = params.get(daw_engine::Lnf1ParamId::FineTuning) / 50.0;
            let mut last = Pos2::new(rect.left() + 18.0, center.y - fine * 26.0);
            for step in 1..64 {
                let x = rect.left() + 18.0 + step as f32 * (rect.width() - 36.0) / 63.0;
                let fold = ((step as f32 / 63.0) - 0.48).max(0.0);
                let point = Pos2::new(x, center.y - fine * 26.0 - stretch * fold * fold * 34.0);
                painter.line_segment([last, point], Stroke::new(1.0_f32, Color32::WHITE));
                last = point;
            }
        }
        daw_engine::Lnf1Page::Envelope => {
            let start = Pos2::new(rect.left() + 44.0, rect.bottom() - 38.0);
            for (offset, shade) in [(0.0, 255), (11.0, 175), (22.0, 95)] {
                let end = Pos2::new(rect.right() - 36.0, rect.top() + 48.0 + offset);
                painter.line_segment(
                    [start + Vec2::new(0.0, -offset), end],
                    Stroke::new(1.0_f32, Color32::from_gray(shade)),
                );
            }
            painter.line_segment(
                [
                    Pos2::new(center.x, rect.top() + 34.0),
                    Pos2::new(center.x, rect.bottom() - 28.0),
                ],
                Stroke::new(1.0_f32, Color32::DARK_GRAY),
            );
        }
        daw_engine::Lnf1Page::Tone => {
            painter.circle_stroke(center, 28.0, Stroke::new(1.0_f32, Color32::WHITE));
            painter.line_segment(
                [
                    center + Vec2::new(-68.0, 0.0),
                    center + Vec2::new(68.0, 0.0),
                ],
                Stroke::new(2.0_f32, Color32::WHITE),
            );
            painter.text(
                center + Vec2::new(0.0, 42.0),
                egui::Align2::CENTER_CENTER,
                if instrument == "A" {
                    "hammer / string"
                } else {
                    "tine / tonebar"
                },
                FontId::monospace(9.0),
                Color32::GRAY,
            );
        }
        daw_engine::Lnf1Page::Fx => {
            for x in [0.25, 0.5, 0.75] {
                painter.line_segment(
                    [
                        Pos2::new(rect.left() + rect.width() * x, rect.top() + 42.0),
                        Pos2::new(rect.left() + rect.width() * x, rect.bottom() - 32.0),
                    ],
                    Stroke::new(1.0_f32, Color32::DARK_GRAY),
                );
            }
            painter.line_segment(
                [
                    Pos2::new(rect.left() + 38.0, rect.bottom() - 40.0),
                    Pos2::new(center.x, rect.top() + 48.0),
                ],
                Stroke::new(1.0_f32, Color32::WHITE),
            );
            painter.line_segment(
                [
                    Pos2::new(center.x, rect.top() + 48.0),
                    Pos2::new(rect.right() - 38.0, rect.bottom() - 70.0),
                ],
                Stroke::new(1.0_f32, Color32::WHITE),
            );
        }
        daw_engine::Lnf1Page::Room => {
            let cube = Rect::from_center_size(center, Vec2::new(78.0, 58.0));
            painter.rect_stroke(
                cube,
                0.0,
                Stroke::new(1.0_f32, Color32::WHITE),
                egui::StrokeKind::Inside,
            );
            painter.line_segment(
                [cube.left_top(), cube.left_top() + Vec2::new(18.0, -12.0)],
                Stroke::new(1.0_f32, Color32::WHITE),
            );
            painter.line_segment(
                [cube.right_top(), cube.right_top() + Vec2::new(18.0, -12.0)],
                Stroke::new(1.0_f32, Color32::WHITE),
            );
        }
    }
}

fn draw_lnf1_encoder(
    ui: &mut egui::Ui,
    slot: usize,
    label: &str,
    value: &mut f32,
    spec: daw_engine::Lnf1ParamSpec,
) -> bool {
    let mut normal = spec.normalize(*value);
    let before = normal;
    let response = ui
        .push_id(("lnf1-encoder", slot), |ui| {
            eg_knob_wired(ui, &mut normal, 52.0, true, eg_control_color(slot))
        })
        .inner;
    let response = if response.hovered() || response.dragged() {
        response.help(
            &label.to_uppercase(),
            format!(
                "{:.2} ({} to {}). shift: fine. double-click resets.",
                *value, spec.min, spec.max
            ),
        )
    } else {
        response.on_hover_text("drag up or down. shift drags finely. double-click resets.")
    };
    let mut changed = false;
    if response.double_clicked() {
        *value = spec.default;
        changed = true;
    } else if response.changed() {
        let fine = ui.input(|input| input.modifiers.shift);
        let delta = (normal - before) * if fine { 0.1 } else { 1.0 };
        *value = spec.denormalize(before + delta);
        changed = true;
    }
    ui.label(
        egui::RichText::new(format!("{:.1}", *value))
            .font(eg_mono(10.0))
            .color(LNF_INK),
    );
    ui.label(
        egui::RichText::new(label.to_uppercase())
            .font(eg_mono(8.5))
            .color(LNF_DIM),
    );
    changed
}

fn draw_lnf1_empty_encoder(ui: &mut egui::Ui, _slot: usize) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(58.0), Sense::hover());
    ui.painter_at(rect)
        .circle_stroke(rect.center(), 20.0, Stroke::new(1.0_f32, LNF_EDGE));
    ui.label(egui::RichText::new("—").font(eg_mono(9.0)).color(LNF_DIM));
}
