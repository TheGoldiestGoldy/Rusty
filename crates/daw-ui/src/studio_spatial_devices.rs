// SPDX-License-Identifier: GPL-3.0-or-later
use daw_core::spatial_fx::{FactoryIr, FdnVoice, ImpulseResponse, SpectrumSettings};
use daw_engine::analysis::{AnalysisReader, Pitch};

/// Control readouts use the same positions and token colors on both reverb
/// pages. The view state is local to the egui card rather than saved.
fn spatial_control(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    default: f32,
    color: Color32,
    display: impl Fn(f32) -> String,
) -> bool {
    let (min, max) = (*range.start(), *range.end());
    ui.push_id(label, |ui| {
        ui.vertical(|ui| {
            let mut scaled = ((*value - min) / (max - min)).clamp(0.0, 1.0);
            let knob = eg_knob(ui, &mut scaled, 38.0, false);
            let changed = knob.double_clicked() || knob.changed();
            if knob.double_clicked() {
                *value = default;
            } else if knob.changed() {
                *value = min + (max - min) * scaled;
            }
            ui.label(
                egui::RichText::new(display(*value))
                    .font(eg_mono(10.0))
                    .color(color),
            );
            ui.label(egui::RichText::new(label).font(eg_ui(10.0)).color(EG_ASH));
            changed
        })
        .inner
    })
    .inner
}

fn spatial_percent(value: f32) -> String {
    format!("{:.0}%", value * 100.0)
}

#[derive(Default)]
struct SpatialEdit {
    changed: bool,
    load_wav: bool,
}

fn draw_convolution(
    ui: &mut egui::Ui,
    effect: &mut BuiltinEffect,
    track: u64,
    can_load_wav: bool,
) -> SpatialEdit {
    let mut edit = SpatialEdit::default();
    let mut shape = ui.data_mut(|data| {
        *data.get_temp_mut_or_default::<bool>(ui.id().with(("convolution page", track, effect.uid)))
    });
    ui.horizontal(|ui| {
        ui.selectable_value(&mut shape, false, "space");
        ui.selectable_value(&mut shape, true, "shape");
    });
    ui.data_mut(|data| {
        data.insert_temp(ui.id().with(("convolution page", track, effect.uid)), shape);
    });
    let defaults = BuiltinEffect::defaults_for_metadata(effect.kind);
    let response = &mut effect.spatial.response;
    let response_name = response.path().map_or_else(
        || match *response {
            ImpulseResponse::Factory(kind) => kind.name().to_owned(),
            ImpulseResponse::Wav(_) => String::new(),
        },
        |path| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        },
    );
    let (stage, _) = ui.allocate_exact_size(Vec2::new(216.0, 44.0), Sense::hover());
    let painter = ui.painter_at(stage);
    eg_lcd_backdrop(&painter, stage);
    painter.text(
        stage.left_center() + Vec2::new(8.0, -8.0),
        egui::Align2::LEFT_CENTER,
        response_name,
        eg_mono(11.0),
        EG_BONE,
    );
    let distance = stage.width() - 16.0;
    let markers = if shape {
        [
            (effect.spatial.size / 2.0, EG_COBALT),
            (effect.spatial.trim, EG_AMBER),
            (0.0, EG_BONE),
            (0.0, EG_EMBER),
        ]
    } else {
        [
            (effect.wet, EG_COBALT),
            (effect.spatial.predelay_ms / 500.0, EG_AMBER),
            (effect.tone, EG_BONE),
            (effect.spatial.width / 2.0, EG_EMBER),
        ]
    };
    for (index, (value, color)) in markers
        .into_iter()
        .enumerate()
        .take(if shape { 2 } else { 4 })
    {
        let start = stage.left() + 8.0 + index as f32 * distance / 4.0;
        let y = stage.bottom() - 9.0;
        painter.line_segment(
            [
                Pos2::new(start, y),
                Pos2::new(start + distance / 5.0 * value, y),
            ],
            Stroke::new(2.0, color),
        );
    }
    if shape {
        ui.horizontal(|ui| {
            edit.changed |= spatial_control(
                ui,
                "size",
                &mut effect.spatial.size,
                0.5..=2.0,
                1.0,
                EG_COBALT,
                |v| format!("{v:.2}×"),
            );
            edit.changed |= spatial_control(
                ui,
                "trim",
                &mut effect.spatial.trim,
                0.1..=1.0,
                1.0,
                EG_AMBER,
                spatial_percent,
            );
        });
    } else {
        ui.horizontal(|ui| {
            edit.changed |= spatial_control(
                ui,
                "mix",
                &mut effect.wet,
                0.0..=1.0,
                defaults.wet,
                EG_COBALT,
                spatial_percent,
            );
            edit.changed |= spatial_control(
                ui,
                "predelay",
                &mut effect.spatial.predelay_ms,
                0.0..=500.0,
                0.0,
                EG_AMBER,
                |v| format!("{v:.0} ms"),
            );
            edit.changed |= spatial_control(
                ui,
                "damp",
                &mut effect.tone,
                0.0..=1.0,
                defaults.tone,
                EG_BONE,
                spatial_percent,
            );
            edit.changed |= spatial_control(
                ui,
                "width",
                &mut effect.spatial.width,
                0.0..=2.0,
                1.0,
                EG_EMBER,
                spatial_percent,
            );
        });
    }
    ui.horizontal(|ui| {
        ui.menu_button("impulse", |ui| {
            for recipe in FactoryIr::ALL {
                if ui
                    .selectable_label(*response == ImpulseResponse::Factory(recipe), recipe.name())
                    .clicked()
                {
                    *response = ImpulseResponse::Factory(recipe);
                    edit.changed = true;
                    ui.close();
                }
            }
        });
        edit.load_wav = ui
            .add_enabled(can_load_wav, egui::Button::new("load wav"))
            .clicked();
    });
    edit
}

fn draw_plate_hall(ui: &mut egui::Ui, effect: &mut BuiltinEffect) -> bool {
    let defaults = BuiltinEffect::defaults_for_metadata(effect.kind);
    let mut changed = false;
    ui.horizontal(|ui| {
        for voice in [FdnVoice::Plate, FdnVoice::Hall] {
            changed |= ui
                .selectable_value(&mut effect.spatial.voice, voice, voice.name())
                .changed();
        }
    });
    let (stage, _) = ui.allocate_exact_size(Vec2::new(216.0, 44.0), Sense::hover());
    let painter = ui.painter_at(stage);
    eg_lcd_backdrop(&painter, stage);
    let center = stage.center();
    let width = 8.0 + 34.0 * effect.spatial.width;
    let length = 8.0 + 3.2 * effect.decay_s;
    painter.line_segment(
        [
            center - Vec2::new(length, 0.0),
            center + Vec2::new(length, 0.0),
        ],
        Stroke::new(2.0, EG_AMBER),
    );
    painter.line_segment(
        [
            center - Vec2::new(width, 10.0),
            center - Vec2::new(width, -10.0),
        ],
        Stroke::new(2.0, EG_EMBER),
    );
    painter.line_segment(
        [
            center + Vec2::new(width, -10.0),
            center + Vec2::new(width, 10.0),
        ],
        Stroke::new(2.0, EG_EMBER),
    );
    painter.circle_filled(
        center - Vec2::new(0.0, 7.0),
        1.0 + 2.5 * effect.wet,
        EG_COBALT,
    );
    painter.circle_filled(
        center + Vec2::new(0.0, 7.0),
        1.0 + 2.5 * effect.tone,
        EG_BONE,
    );
    ui.horizontal(|ui| {
        changed |= spatial_control(
            ui,
            "mix",
            &mut effect.wet,
            0.0..=1.0,
            defaults.wet,
            EG_COBALT,
            spatial_percent,
        );
        changed |= spatial_control(
            ui,
            "decay",
            &mut effect.decay_s,
            0.2..=8.0,
            defaults.decay_s,
            EG_AMBER,
            |v| format!("{v:.1} s"),
        );
        changed |= spatial_control(
            ui,
            "damp",
            &mut effect.tone,
            0.0..=1.0,
            defaults.tone,
            EG_BONE,
            spatial_percent,
        );
        changed |= spatial_control(
            ui,
            "width",
            &mut effect.spatial.width,
            0.0..=2.0,
            1.0,
            EG_EMBER,
            spatial_percent,
        );
    });
    changed
}

fn draw_spectrum_trace(
    painter: &egui::Painter,
    plot: Rect,
    bins: &[f32],
    rate: u32,
    limits: (f32, f32),
    color: Color32,
) {
    if bins.len() < 2 {
        return;
    }
    let from = 30.0_f32.ln();
    let to = 16_000.0_f32.min(rate as f32 * 0.5).ln();
    let bin_hz = rate as f32 / daw_engine::analysis::N as f32;
    let steps = 96;
    let points = (0..=steps)
        .map(|step| {
            let fraction = step as f32 / steps as f32;
            let hz = (from + (to - from) * fraction).exp();
            let db = bins[(hz / bin_hz).round().min((bins.len() - 1) as f32) as usize];
            let value = ((db - limits.0) / (limits.1 - limits.0)).clamp(0.0, 1.0);
            Pos2::new(
                plot.left() + fraction * plot.width(),
                plot.bottom() - value * plot.height(),
            )
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.0, color)));
}

fn draw_spectrum(
    ui: &mut egui::Ui,
    settings: &mut SpectrumSettings,
    reader: Option<&mut AnalysisReader>,
) -> bool {
    let (stage, _) = ui.allocate_exact_size(Vec2::new(216.0, 104.0), Sense::hover());
    let painter = ui.painter_at(stage);
    eg_lcd_backdrop(&painter, stage);
    let plot = stage.shrink2(Vec2::new(8.0, 12.0));
    for level in [0.25, 0.5, 0.75] {
        let y = plot.top() + level * plot.height();
        painter.hline(plot.x_range(), y, Stroke::new(1.0, EG_LINE));
    }
    if let Some(reader) = reader {
        let rate = reader.sample_rate();
        if let Some((bins, peaks)) =
            reader.spectrum(settings.slope, settings.average, settings.peak_hold)
        {
            if settings.peak_hold {
                draw_spectrum_trace(&painter, plot, peaks, rate, (-90.0, 0.0), EG_BONE);
            }
            draw_spectrum_trace(&painter, plot, bins, rate, (-90.0, 0.0), EG_COBALT);
        }
    }
    for (position, label) in [(0.01, "30 Hz"), (0.53, "1 kHz"), (0.90, "16 kHz")] {
        painter.text(
            Pos2::new(plot.left() + position * plot.width(), stage.bottom() - 8.0),
            egui::Align2::CENTER_CENTER,
            label,
            eg_mono(8.0),
            EG_ASH,
        );
    }
    let mut changed = false;
    ui.horizontal(|ui| {
        changed |= spatial_control(
            ui,
            "slope",
            &mut settings.slope,
            -6.0..=6.0,
            0.0,
            EG_COBALT,
            |v| format!("{v:+.1} dB/oct"),
        );
        changed |= spatial_control(
            ui,
            "average",
            &mut settings.average,
            0.0..=0.97,
            0.55,
            EG_AMBER,
            spatial_percent,
        );
        changed |= ui
            .toggle_value(&mut settings.peak_hold, "peak hold")
            .changed();
    });
    changed
}

fn draw_tuner(ui: &mut egui::Ui, pitch: Option<Pitch>) {
    let (stage, _) = ui.allocate_exact_size(Vec2::new(200.0, 94.0), Sense::hover());
    let painter = ui.painter_at(stage);
    eg_lcd_backdrop(&painter, stage);
    let center = stage.center();
    let note = pitch.map_or_else(
        || "—".to_owned(),
        |pitch| {
            const NAMES: [&str; 12] = [
                "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
            ];
            format!(
                "{}{}",
                NAMES[pitch.note.rem_euclid(12) as usize],
                pitch.note.div_euclid(12) - 1
            )
        },
    );
    painter.text(
        center - Vec2::new(0.0, 23.0),
        egui::Align2::CENTER_CENTER,
        note,
        eg_mono(25.0),
        EG_BONE,
    );
    for marker in -10..=10 {
        let x = center.x + marker as f32 * 8.0;
        let height = if marker == 0 { 14.0 } else { 6.0 };
        painter.line_segment(
            [
                Pos2::new(x, center.y - height / 2.0),
                Pos2::new(x, center.y + height / 2.0),
            ],
            Stroke::new(1.0, if marker == 0 { EG_ASH } else { EG_LINE2 }),
        );
    }
    if let Some(pitch) = pitch {
        let offset = pitch.cents.clamp(-50.0, 50.0) * 1.6;
        painter.circle_filled(center + Vec2::new(offset, 0.0), 4.0, EG_COBALT);
        let mills = pitch.cents * ui.input(|input| input.time as f32) * 0.12;
        let strobe = ui.style().animation_time > 0.0;
        for marker in -8..=8 {
            let phase = marker as f32 * 9.0 + if strobe { mills } else { 0.0 };
            let x = center.x - 75.0 + phase.rem_euclid(150.0);
            painter.line_segment(
                [Pos2::new(x, center.y + 11.0), Pos2::new(x, center.y + 17.0)],
                Stroke::new(1.0, EG_LINE2),
            );
        }
        painter.text(
            center + Vec2::new(0.0, 30.0),
            egui::Align2::CENTER_CENTER,
            format!("{:+.1} cents  ·  {:.1} Hz", pitch.cents, pitch.hz),
            eg_mono(10.0),
            EG_BONE,
        );
    } else {
        painter.text(
            center + Vec2::new(0.0, 25.0),
            egui::Align2::CENTER_CENTER,
            "play one note",
            eg_ui(10.0),
            EG_ASH,
        );
    }
}
