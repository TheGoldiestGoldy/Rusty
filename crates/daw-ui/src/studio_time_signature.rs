// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

const SHOW_SPLIT_TIME_SIGNATURE: &str = "show_split_time_signature";
const TIME_SIGNATURE_POPUP: &str = "time_signature_popup";
const DENOMINATORS: [u8; 6] = [1, 2, 4, 8, 16, 32];
const COMMON_SIGNATURES: [(u8, u8); 6] = [(2, 4), (3, 4), (4, 4), (5, 4), (6, 8), (7, 8)];

/// Beat values offered by the BEAT VALUE control, in stepping order.
const BEAT_VALUES: [u8; 5] = [1, 2, 4, 8, 16];
/// Largest BEATS/BAR the top-bar control steps to.
const MAX_BEATS_PER_BAR: u8 = 16;

/// BEATS/BAR after `steps` (+ up, - down), within 1..=16. A larger imported
/// value only ever steps down.
pub(super) fn step_beats_per_bar(current: u8, steps: i32) -> u8 {
    let next = i32::from(current) + steps;
    if steps > 0 {
        next.min(i32::from(MAX_BEATS_PER_BAR))
            .max(i32::from(current)) as u8
    } else {
        next.max(1) as u8
    }
}

/// BEAT VALUE after `steps` through `BEAT_VALUES`, clamped at either end.
/// A value outside the list (1/32 from a MIDI file) only steps back in.
pub(super) fn step_beat_value(current: u8, steps: i32) -> u8 {
    let last = BEAT_VALUES.len() as i32 - 1;
    let index = match BEAT_VALUES.iter().position(|value| *value == current) {
        Some(index) => index as i32,
        None if steps < 0 => last + 1,
        None => return current,
    };
    BEAT_VALUES[(index + steps).clamp(0, last) as usize]
}

// Title plus the LCD, decrement and increment explanations, in UI order.
pub(super) const TIME_SIGNATURE_HELP: [(&str, [&str; 3]); 2] = [
    (
        "BEATS PER BAR",
        [
            "How many beats in each bar (1-16). Drag, scroll or click.",
            "One beat fewer in each bar.",
            "One beat more in each bar.",
        ],
    ),
    (
        "BEAT VALUE",
        [
            "Which note gets one beat: 1/4 for 4/4, 1/8 for 6/8. Drag, scroll or click.",
            "Longer beat: 1/8 to 1/4.",
            "Shorter beat: 1/4 to 1/8.",
        ],
    ),
];

pub(super) fn time_signature_view_toggle(ui: &mut egui::Ui) {
    let id = egui::Id::new(SHOW_SPLIT_TIME_SIGNATURE);
    let mut shown = ui.data(|data| data.get_temp::<bool>(id)).unwrap_or(false);
    if ui
        .add(EgMenuItem::new("split time signature controls").switch(shown))
        .help(
            "SPLIT TIME SIGNATURE CONTROLS",
            "show separate beats per bar and beat value controls above the time signature.",
        )
        .clicked()
    {
        shown = !shown;
        ui.data_mut(|data| data.insert_temp(id, shown));
        ui.close();
    }
}

pub(super) fn time_signature_popup_open(ctx: &egui::Context) -> bool {
    egui::Popup::is_id_open(ctx, egui::Id::new(TIME_SIGNATURE_POPUP))
}

fn signature_option(
    ui: &mut egui::Ui,
    current: TimeSignature,
    numerator: u8,
    denominator: u8,
) -> egui::Response {
    ui.add_sized(
        Vec2::new(44.0, 20.0),
        egui::Button::selectable(
            current.numerator == numerator && current.denominator == denominator,
            egui::RichText::new(format!("{numerator}/{denominator}")).font(eg_mono(11.0)),
        ),
    )
    .help("TIME SIGNATURE", "set the opening time signature.")
}

fn time_signature_menu(ui: &mut egui::Ui, current: TimeSignature) -> Option<(u8, u8)> {
    eg_menu_body(ui);
    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
    let mut picked = None;
    ui.label(egui::RichText::new("common").color(EG_ASH));
    ui.horizontal(|ui| {
        for (numerator, denominator) in COMMON_SIGNATURES {
            if signature_option(ui, current, numerator, denominator).clicked() {
                picked = Some((numerator, denominator));
            }
        }
    });
    ui.separator();
    ui.label(egui::RichText::new("all time signatures").color(EG_ASH));
    egui::ScrollArea::vertical()
        .max_height(196.0)
        .animated(false)
        .show(ui, |ui| {
            for numerator in 1..=32 {
                ui.horizontal(|ui| {
                    for denominator in DENOMINATORS {
                        let option = signature_option(ui, current, numerator, denominator);
                        let fully_visible = option.interact_rect.contains_rect(option.rect);
                        let clicked = option.clicked();
                        // Reveal keyboard focus before it can activate a clipped choice.
                        if !fully_visible && (option.gained_focus() || clicked) {
                            option.scroll_to_me(Some(egui::Align::Center));
                        }
                        if clicked
                            && (fully_visible || option.clicked_by(egui::PointerButton::Primary))
                        {
                            picked = Some((numerator, denominator));
                        }
                    }
                });
            }
        });
    if picked.is_some() {
        ui.close();
    }
    picked
}

impl Studio {
    pub(super) fn time_signature_block(
        &mut self,
        ui: &mut egui::Ui,
        metrics: &TopBarMetrics,
        recording: bool,
    ) -> bool {
        let show_split = ui
            .data(|data| data.get_temp::<bool>(egui::Id::new(SHOW_SPLIT_TIME_SIGNATURE)))
            .unwrap_or(false);
        let height = if show_split { 84.0 } else { 46.0 };
        let (block, _) =
            ui.allocate_exact_size(Vec2::new(metrics.signature_block, height), Sense::hover());
        let mut changed = false;
        if show_split {
            changed =
                self.split_time_signature_controls(ui, block, metrics.signature_pitch, recording);
        }
        let picker = Rect::from_min_max(
            Pos2::new(block.left(), block.bottom() - 38.0),
            block.right_bottom(),
        );
        changed |= self.time_signature_picker(ui, picker, recording);
        changed
    }

    fn time_signature_picker(&mut self, ui: &mut egui::Ui, rect: Rect, recording: bool) -> bool {
        let signature = self.opening_time_signature();
        let value = format!("{}/{}", signature.numerator, signature.denominator);
        let response = ui
            .interact(
                rect,
                egui::Id::new("time_signature_picker"),
                if recording {
                    Sense::hover()
                } else {
                    Sense::click()
                },
            )
            .help("TIME SIGNATURE", "choose the opening time signature.");
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::ComboBox,
                !recording,
                format!("time signature {value}"),
            )
        });
        let popup_id = egui::Id::new(TIME_SIGNATURE_POPUP);
        let painter = ui.painter_at(rect);
        let color = if recording { EG_ASH } else { EG_EMBER_HI };
        eg_lcd_backdrop(&painter, rect);
        eg_label(
            &painter,
            rect.left_top() + Vec2::new(8.0, 3.0),
            egui::Align2::LEFT_TOP,
            "time signature",
            EG_ASH,
        );
        eg_dot_matrix(
            &painter,
            rect.left_top() + Vec2::new(8.0, 18.0),
            &value,
            1.8,
            color,
            true,
        );
        eg_scanlines(&painter, rect);
        let arrow = Pos2::new(rect.right() - 14.0, rect.bottom() - 13.0);
        painter.add(egui::Shape::line(
            vec![
                arrow + Vec2::new(-4.0, -2.0),
                arrow + Vec2::new(0.0, 2.0),
                arrow + Vec2::new(4.0, -2.0),
            ],
            Stroke::new(1.0_f32, color),
        ));
        if recording {
            egui::Popup::close_id(ui.ctx(), popup_id);
            return false;
        }
        if response.hovered() || response.has_focus() || egui::Popup::is_id_open(ui.ctx(), popup_id)
        {
            painter.rect_stroke(
                rect.shrink(1.5),
                3.0,
                Stroke::new(1.0_f32, EG_COBALT),
                egui::StrokeKind::Inside,
            );
        }
        egui::Popup::from_toggle_button_response(&response)
            .id(popup_id)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| time_signature_menu(ui, signature))
            .and_then(|popup| popup.inner)
            .is_some_and(|(numerator, denominator)| self.set_time_signature(numerator, denominator))
    }

    /// Drag, scroll or click either split readout, or step with its keys.
    fn split_time_signature_controls(
        &mut self,
        ui: &mut egui::Ui,
        block: Rect,
        pitch: f32,
        recording: bool,
    ) -> bool {
        let key = 16.0;
        let lcd_w = (eg_dot_matrix_width("1/16", pitch) + 8.0).ceil();
        let mut changed = false;
        for (row, beats) in [(0.0, true), (1.0, false)] {
            let top = block.top() + 2.0 + row * 22.0;
            let row_rect = Rect::from_min_max(
                Pos2::new(block.left(), top),
                Pos2::new(block.right(), top + 20.0),
            );
            let up_rect = Rect::from_center_size(
                Pos2::new(row_rect.right() - key * 0.5, row_rect.center().y),
                Vec2::splat(key),
            );
            let down_rect = up_rect.translate(Vec2::new(-(key + 2.0), 0.0));
            let lcd = Rect::from_min_max(
                Pos2::new(down_rect.left() - 3.0 - lcd_w, row_rect.top()),
                Pos2::new(down_rect.left() - 3.0, row_rect.bottom()),
            );
            let (title, [help, decrease_help, increase_help]) =
                TIME_SIGNATURE_HELP[usize::from(!beats)];
            let (label, id) = if beats {
                ("BEATS/BAR", "beats_per_bar")
            } else {
                ("BEAT VALUE", "beat_value")
            };
            let painter = ui.painter_at(row_rect);
            painter.text(
                Pos2::new(row_rect.left(), row_rect.center().y),
                egui::Align2::LEFT_CENTER,
                label,
                eg_mono(8.0),
                EG_ASH,
            );
            let signature = self.opening_time_signature();
            let text = if beats {
                signature.numerator.to_string()
            } else {
                format!("1/{}", signature.denominator)
            };
            let response = ui
                .interact(
                    lcd,
                    egui::Id::new(("time_signature_lcd", id)),
                    if recording {
                        Sense::hover()
                    } else {
                        Sense::click_and_drag()
                    },
                )
                .on_hover_cursor(egui::CursorIcon::ResizeVertical)
                .help(title, help);
            let open =
                egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
            eg_lcd_backdrop(&painter, lcd);
            if response.hovered() || open {
                painter.rect_stroke(
                    lcd.shrink(1.5),
                    3.0,
                    Stroke::new(1.0_f32, EG_EMBER.gamma_multiply(0.35)),
                    egui::StrokeKind::Inside,
                );
            }
            let width = eg_dot_matrix_width(&text, pitch);
            eg_dot_matrix(
                &painter,
                Pos2::new(lcd.right() - 4.0 - width, lcd.center().y - pitch * 3.5),
                &text,
                pitch,
                EG_EMBER_HI,
                true,
            );
            eg_scanlines(&painter, lcd);
            let mut steps = if recording {
                0
            } else {
                eg_step_gesture(ui, &response)
            };
            let mut pick = None;
            egui::Popup::from_toggle_button_response(&response)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_max_width(if beats { 236.0 } else { 200.0 });
                    ui.spacing_mut().item_spacing = Vec2::new(2.0, 2.0);
                    ui.label(egui::RichText::new(title).font(eg_mono(9.5)).color(EG_ASH));
                    ui.horizontal_wrapped(|ui| {
                        if beats {
                            for value in 1..=MAX_BEATS_PER_BAR {
                                if ui
                                    .selectable_label(
                                        signature.numerator == value,
                                        format!("{value:>2}"),
                                    )
                                    .help("BEATS PER BAR", format!("{value} beats in every bar."))
                                    .clicked()
                                {
                                    pick = Some(value);
                                }
                            }
                        } else {
                            for value in BEAT_VALUES {
                                if ui
                                    .selectable_label(
                                        signature.denominator == value,
                                        format!("1/{value}"),
                                    )
                                    .help("BEAT VALUE", format!("each beat is a 1/{value} note."))
                                    .clicked()
                                {
                                    pick = Some(value);
                                }
                            }
                        }
                    });
                    if pick.is_some() {
                        ui.close();
                    }
                });
            for (rect, glyph, step, key_help) in [
                (down_rect, "‹", -1, decrease_help),
                (up_rect, "›", 1, increase_help),
            ] {
                let clicked = ui
                    .scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                        if recording {
                            ui.disable();
                        }
                        eg_key(
                            ui,
                            (id, step),
                            Vec2::splat(key),
                            glyph,
                            false,
                            EgKeyStyle::Toggle,
                        )
                        .help(title, key_help)
                        .clicked()
                    })
                    .inner;
                if clicked {
                    steps += step;
                }
            }
            if recording || (pick.is_none() && steps == 0) {
                continue;
            }
            let signature = self.opening_time_signature();
            let (numerator, denominator) = if beats {
                (
                    pick.unwrap_or_else(|| step_beats_per_bar(signature.numerator, steps)),
                    signature.denominator,
                )
            } else {
                // Up means a shorter beat: 1/4 to 1/8.
                (
                    signature.numerator,
                    pick.unwrap_or_else(|| step_beat_value(signature.denominator, steps)),
                )
            };
            changed |= self.set_time_signature(numerator, denominator);
        }
        changed
    }
}

#[cfg(test)]
#[path = "studio_time_signature_tests.rs"]
mod tests;
