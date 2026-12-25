// SPDX-License-Identifier: GPL-3.0-or-later
// Card pages are view state. The saved values and the automation controls
// use the same stable bank indices and ranges as the audio engine.

use super::*;

fn dynamics_pages(kind: BuiltinEffectKind) -> &'static [(&'static str, &'static [u16])] {
    use BuiltinEffectKind::*;
    match kind {
        Gate => &[
            ("level", &[11, 57, 59, 8]),
            ("time", &[13, 58, 14, 60]),
            ("key", &[]),
        ],
        Transient => &[("split", &[61, 62])],
        Glue => &[("level", &[11, 12, 63, 8]), ("time", &[13, 14, 15, 64])],
        Multiband => &[
            ("split", &[65, 66, 85]),
            ("time", &[13, 14]),
            ("low", &[67, 68, 69, 70]),
            ("low out", &[71, 72]),
            ("mid", &[73, 74, 75, 76]),
            ("mid out", &[77, 78]),
            ("high", &[79, 80, 81, 82]),
            ("high out", &[83, 84]),
        ],
        DeEss => &[("band", &[86, 11, 87, 18])],
        _ => unreachable!(),
    }
}

pub(super) fn draw_dynamics(
    ui: &mut egui::Ui,
    effect: &mut BuiltinEffect,
    master: bool,
) -> (bool, bool) {
    use daw_core::params::{ParamUnit, effect_param_info};
    let mut pages = dynamics_pages(effect.kind);
    if master && effect.kind == BuiltinEffectKind::Gate {
        pages = &pages[..2];
    }
    let id = ui.id().with(("dynamics", effect.uid));
    let mut page = ui
        .data_mut(|d| *d.get_temp_mut_or_default::<usize>(id))
        .min(pages.len() - 1);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.;
        for (i, (name, _)) in pages.iter().enumerate() {
            if ui.selectable_label(page == i, *name).clicked() {
                page = i;
            }
        }
    });
    ui.data_mut(|d| d.insert_temp(id, page));
    let controls = pages[page].1;
    let mut changed = false;
    if controls.is_empty() {
        return (false, true);
    }
    let size = Vec2::new(ui.available_width(), 104.0);
    let (stage, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(stage);
    painter.rect_filled(stage, 3., EG_VOID);
    let step = (stage.width() - 16.) / controls.len() as f32;
    fx_dials(ui, controls.len(), |ui| {
        for (slot, &index) in controls.iter().enumerate() {
            let info = effect_param_info(effect.kind, index).expect("dynamics page parameter");
            let color = if effect.enabled {
                eg_control_color(slot)
            } else {
                EG_SMOKE
            };
            let mut value = effect.param_values()[index as usize];
            let ratio = effect.kind == BuiltinEffectKind::Glue && index == 12;
            let mut position = if ratio {
                if value <= 3. {
                    0.
                } else if value <= 7. {
                    0.5
                } else {
                    1.
                }
            } else {
                info.normalize(value)
            };
            let label = match index {
                11 => "thresh",
                59 => "gap",
                60 => "ahead",
                65 => "low",
                66 => "high",
                67 | 73 | 79 => "above",
                68 | 74 | 80 => "ratio ↑",
                69 | 75 | 81 => "below",
                70 | 76 | 82 => "ratio ↓",
                71 | 77 | 83 => "gain",
                72 | 78 | 84 => "solo",
                86 => "freq",
                _ => info.name,
            };
            ui.push_id((effect.uid, index), |ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(60., 80.),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        ui.set_width(60.);
                        let response = eg_knob_wired(ui, &mut position, 38., false, color);
                        if response.double_clicked() || response.changed() {
                            let next = if response.double_clicked() {
                                info.default
                            } else if ratio {
                                [2., 4., 10.][(position * 2.).round() as usize]
                            } else {
                                info.denormalize(position)
                            };
                            changed |= effect.set_param_value(index, next);
                            value = effect.param_values()[index as usize];
                        }
                        response.on_hover_text(format!(
                            "{} · drag to adjust, double-click to reset",
                            info.name.to_lowercase()
                        ));
                        let readout = match info.unit {
                            ParamUnit::Hertz => format!("{value:.0} Hz"),
                            ParamUnit::Milliseconds if value < 1. => format!("{value:.2} ms"),
                            ParamUnit::Milliseconds => format!("{value:.1} ms"),
                            ParamUnit::Percent => spatial_percent(value),
                            ParamUnit::Boolean => if value >= 0.5 { "on" } else { "off" }.into(),
                            ParamUnit::Ratio => format!("{value:.2}:1"),
                            _ => format!("{value:.1} dB"),
                        };
                        ui.label(egui::RichText::new(readout).font(eg_mono(10.)).color(color));
                        ui.label(
                            egui::RichText::new(label.to_lowercase())
                                .font(eg_mono(10.))
                                .color(EG_ASH),
                        );
                    },
                );
            });
            let x = (stage.left() + 8. + step * (slot as f32 + 0.5)).round();
            let y = (stage.bottom() - 10. - info.normalize(value) * 76.).round();
            let cap = Pos2::new(x, y);
            painter.line_segment(
                [Pos2::new(x, stage.top() + 8.), cap],
                Stroke::new(3.0_f32, color),
            );
            painter.rect_filled(
                egui::Rect::from_center_size(cap, Vec2::new(14., 6.)),
                1.,
                color,
            );
            painter.line_segment(
                [
                    Pos2::new(x - 7., stage.bottom() - 4.),
                    Pos2::new(x + 7., stage.bottom() - 4.),
                ],
                Stroke::new(2.0_f32, EG_SMOKE),
            );
        }
    });
    (changed, false)
}
