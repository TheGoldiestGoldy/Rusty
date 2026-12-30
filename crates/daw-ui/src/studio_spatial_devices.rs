// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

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
            let knob = eg_knob_wired(ui, &mut scaled, 38.0, false, color);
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

pub(super) fn spatial_percent(value: f32) -> String {
    format!("{:.0}%", value * 100.0)
}

#[derive(Default)]
pub(super) struct SpatialEdit {
    pub(super) changed: bool,
    pub(super) load_wav: bool,
}

pub(super) fn draw_convolution(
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
        eg_tab(ui, &mut shape, false, "space");
        eg_tab(ui, &mut shape, true, "shape");
    });
    ui.data_mut(|data| {
        data.insert_temp(ui.id().with(("convolution page", track, effect.uid)), shape);
    });
    let default = |param| {
        daw_core::params::effect_param_info(effect.kind, param as u16)
            .map_or(0.0, |info| info.default)
    };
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
    let (stage, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 72.0), Sense::hover());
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
            Stroke::new(2.0_f32, color),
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
                default(daw_core::EffectParam::Wet),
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
                default(daw_core::EffectParam::Tone),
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
            eg_menu_body(ui);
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

pub(super) fn draw_plate_hall(ui: &mut egui::Ui, effect: &mut BuiltinEffect) -> bool {
    let default = |param| {
        daw_core::params::effect_param_info(effect.kind, param as u16)
            .map_or(0.0, |info| info.default)
    };
    let mut changed = false;
    ui.horizontal(|ui| {
        for voice in [FdnVoice::Plate, FdnVoice::Hall] {
            changed |= ui
                .selectable_value(&mut effect.spatial.voice, voice, voice.name())
                .changed();
        }
    });
    let (stage, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 72.0), Sense::hover());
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
        Stroke::new(2.0_f32, EG_AMBER),
    );
    painter.line_segment(
        [
            center - Vec2::new(width, 10.0),
            center - Vec2::new(width, -10.0),
        ],
        Stroke::new(2.0_f32, EG_EMBER),
    );
    painter.line_segment(
        [
            center + Vec2::new(width, -10.0),
            center + Vec2::new(width, 10.0),
        ],
        Stroke::new(2.0_f32, EG_EMBER),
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
            default(daw_core::EffectParam::Wet),
            EG_COBALT,
            spatial_percent,
        );
        changed |= spatial_control(
            ui,
            "decay",
            &mut effect.decay_s,
            0.2..=8.0,
            default(daw_core::EffectParam::Decay),
            EG_AMBER,
            |v| format!("{v:.1} s"),
        );
        changed |= spatial_control(
            ui,
            "damp",
            &mut effect.tone,
            0.0..=1.0,
            default(daw_core::EffectParam::Tone),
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

pub(super) fn draw_spectrum_trace(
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
            let at = |edge: f32| {
                ((from + (to - from) * edge.clamp(0.0, 1.0)).exp() / bin_hz)
                    .round()
                    .min((bins.len() - 1) as f32) as usize
            };
            let half = 0.5 / steps as f32;
            let low = at(fraction - half);
            let high = at(fraction + half);
            let db = bins[low..=high]
                .iter()
                .copied()
                .fold(f32::NEG_INFINITY, f32::max);
            let value = ((db - limits.0) / (limits.1 - limits.0)).clamp(0.0, 1.0);
            Pos2::new(
                plot.left() + fraction * plot.width(),
                plot.bottom() - value * plot.height(),
            )
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.0_f32, color)));
}

pub(super) fn draw_spectrum(
    ui: &mut egui::Ui,
    settings: &mut SpectrumSettings,
    reader: Option<&mut AnalysisReader>,
) -> bool {
    let (stage, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 120.0), Sense::hover());
    let painter = ui.painter_at(stage);
    eg_lcd_backdrop(&painter, stage);
    let plot = stage.shrink2(Vec2::new(8.0, 12.0));
    for level in [0.25, 0.5, 0.75] {
        let y = plot.top() + level * plot.height();
        painter.hline(plot.x_range(), y, Stroke::new(1.0_f32, EG_LINE));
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
    for (position, label) in [(0.05, "30 Hz"), (0.53, "1 kHz"), (0.90, "16 kHz")] {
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

pub(super) fn draw_tuner(ui: &mut egui::Ui, pitch: Option<Pitch>) {
    let (stage, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 120.0), Sense::hover());
    let painter = ui.painter_at(stage);
    eg_lcd_backdrop(&painter, stage);
    let center = stage.center();
    let note = pitch.map_or_else(
        || "—".to_owned(),
        |pitch| {
            format!(
                "{}{}",
                PIANO_NAMES[pitch.note.rem_euclid(12) as usize],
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
            Stroke::new(1.0_f32, if marker == 0 { EG_ASH } else { EG_LINE2 }),
        );
    }
    if let Some(pitch) = pitch {
        let offset = pitch.cents.clamp(-50.0, 50.0) * 1.6;
        painter.circle_filled(center + Vec2::new(offset, 0.0), 4.0, EG_COBALT);
        let mills = pitch.cents * ui.input(|input| input.time as f32) * 0.12;
        // A hum too quiet for the meters still has a pitch.
        let strobe = ui.style().animation_time > 0.0 && repaint::lively(ui.ctx());
        for marker in -8..=8 {
            let phase = marker as f32 * 9.0 + if strobe { mills } else { 0.0 };
            let x = center.x - 75.0 + phase.rem_euclid(150.0);
            painter.line_segment(
                [Pos2::new(x, center.y + 11.0), Pos2::new(x, center.y + 17.0)],
                Stroke::new(1.0_f32, EG_LINE2),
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

pub(super) struct VisibleAnalysis {
    pub(super) reader: AnalysisReader,
    last_drawn: f64,
    last_pass: u64,
}

impl VisibleAnalysis {
    pub(super) fn show(&mut self, ui: &egui::Ui, active: bool) -> Option<&mut AnalysisReader> {
        self.reader.set_active(active);
        if !active {
            self.last_drawn = f64::NEG_INFINITY;
            return None;
        }
        self.last_drawn = ui.input(|input| input.time);
        self.last_pass = ui.ctx().cumulative_pass_nr();
        // The analyser must consume its ring even when the playhead runs
        // at 10 Hz. At 96 kHz that delay can already overwrite held peaks.
        repaint::after(ui.ctx(), repaint::MOTION);
        Some(&mut self.reader)
    }
}

pub(super) struct ImpulseLoadJob {
    pub(super) owner: u64,
    pub(super) uid: u64,
    pub(super) project: PathBuf,
    pub(super) rate: u32,
    response_before: ImpulseResponse,
    size_before: f32,
    trim_before: f32,
    pub(super) receiver: std::sync::mpsc::Receiver<Result<PathBuf, String>>,
}

#[derive(Default)]
pub(super) struct SpatialUi {
    pub(super) readers: HashMap<u64, Vec<(u32, VisibleAnalysis)>>,
    pub(super) load: Option<ImpulseLoadJob>,
    pub(super) resident_bytes: usize,
    pub(super) previous_bytes: usize,
    pub(super) workload_frames: u64,
    pub(super) deferred_graph: bool,
}

impl SpatialUi {
    pub(super) fn held_graph_bytes(&self) -> usize {
        self.resident_bytes.saturating_add(self.previous_bytes)
    }

    fn expire_hidden(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|input| input.time);
        let pass = ctx.cumulative_pass_nr();
        for (_, entry) in self.readers.values_mut().flatten() {
            if !entry.last_drawn.is_finite() {
                continue;
            }
            let remaining = 0.10 - (now - entry.last_drawn);
            if pass > entry.last_pass + 1 && remaining <= 0.0 {
                entry.reader.set_active(false);
                entry.last_drawn = f64::NEG_INFINITY;
            } else {
                // Give a visible card this pass to redraw. Keep its expiry
                // scheduled even if it is hidden and the rest of the UI rests.
                repaint::after(ctx, Duration::from_secs_f64(remaining.max(0.0)));
            }
        }
    }

    pub(super) fn activate(&mut self, graph: SpatialGraphUi, retains_old: bool) {
        self.previous_bytes = if retains_old { self.resident_bytes } else { 0 };
        self.resident_bytes = graph.reservation;
        self.workload_frames = graph.workload;
        self.deferred_graph = false;
        for (_, entry) in self.readers.values_mut().flatten() {
            entry.reader.set_active(false);
        }
        self.readers.clear();
        for (node, uid, reader) in graph.readers {
            self.readers.entry(uid).or_default().push((
                node,
                VisibleAnalysis {
                    reader,
                    last_drawn: f64::NEG_INFINITY,
                    last_pass: 0,
                },
            ));
        }
    }
}

pub(super) fn select_analysis_reader(
    readers: &mut [(u32, VisibleAnalysis)],
    preferred: Option<u32>,
) -> Option<&mut VisibleAnalysis> {
    let selected = readers
        .iter()
        .position(|(node, _)| Some(*node) == preferred)
        .or_else(|| readers.len().checked_sub(1))?;
    for (index, (_, entry)) in readers.iter_mut().enumerate() {
        if index != selected && entry.last_drawn.is_finite() {
            entry.reader.set_active(false);
            entry.last_drawn = f64::NEG_INFINITY;
        }
    }
    Some(&mut readers[selected].1)
}

pub(super) struct SpatialGraphUi {
    pub(super) readers: Vec<(u32, u64, AnalysisReader)>,
    reservation: usize,
    pub(super) workload: u64,
}

impl SpatialGraphUi {
    pub(super) fn take(graph: &mut daw_engine::AudioGraph) -> Self {
        Self {
            readers: graph.take_analysis_readers(),
            reservation: graph.spatial_reservation(),
            workload: graph.spatial_workload_frames(),
        }
    }
}

impl Studio {
    pub(super) fn preferred_analysis_node(&self, owner: u64) -> Option<u32> {
        let track = self.project.tracks.iter().find(|track| track.id == owner)?;
        if track.kind != TrackKind::Audio {
            return None;
        }
        if track.has_interleaved_effects() {
            Self::live_audio_bus_node(owner).ok()
        } else if (track.armed || self.input_monitors.live(track))
            && track.input_tap != Some(AudioInputTap::Master)
        {
            Self::monitor_node(owner).ok()
        } else {
            Self::track_audio_node(owner).ok()
        }
    }

    pub(super) fn start_impulse_load(&mut self, owner: u64, uid: u64) {
        if self.impulse_load_project().is_some() {
            self.choose_audio_file(move |studio, path| studio.load_impulse_from(owner, uid, path));
        }
    }

    /// The saved project that would own a new impulse response, or None with
    /// the reason in the footer.
    fn impulse_load_project(&mut self) -> Option<PathBuf> {
        if self.spatial_ui.load.is_some() {
            return None;
        }
        if self.project_path.is_none() {
            self.status = "save the project before loading an impulse response".into();
        }
        self.project_path.clone()
    }

    fn load_impulse_from(&mut self, owner: u64, uid: u64, path: PathBuf) {
        let Some(project) = self.impulse_load_project() else {
            return;
        };
        let Some(effect) = self
            .effect_chain(owner)
            .and_then(|chain| chain.iter().find(|effect| effect.uid == uid))
        else {
            return;
        };
        let response_before = effect.spatial.response.clone();
        let size_before = effect.spatial.size;
        let trim_before = effect.spatial.trim;
        let (sender, receiver) = std::sync::mpsc::channel();
        let target = project.clone();
        let rate = self.sample_rate;
        std::thread::spawn(move || {
            use daw_engine::spatial::{IrSource, PreparedIr};
            let result = PreparedIr::load(IrSource::Wav(&path), rate, size_before, trim_before)
                .map_err(|error| error.to_string())
                .and_then(|_| crate::project_media::stage_impulse_response(&target, &path));
            let _ = sender.send(result);
        });
        self.spatial_ui.load = Some(ImpulseLoadJob {
            owner,
            uid,
            project,
            rate,
            response_before,
            size_before,
            trim_before,
            receiver,
        });
        self.status = "loading impulse response…".into();
    }

    pub(super) fn poll_impulse_load(&mut self, ctx: &egui::Context) {
        self.spatial_ui.expire_hidden(ctx);
        let Some(job) = &self.spatial_ui.load else {
            return;
        };
        let response = match job.receiver.try_recv() {
            Ok(response) => response,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("impulse response reader stopped".into())
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                repaint::poll(ctx, Duration::from_millis(32));
                return;
            }
        };
        let Some(job) = self.spatial_ui.load.take() else {
            return;
        };
        if self.project_path.as_ref() != Some(&job.project) || self.sample_rate != job.rate {
            return;
        }
        let Some(path) = self.apply_error(response) else {
            return;
        };
        let Some(chain) = self.effect_chain_mut(job.owner) else {
            return;
        };
        let Some(effect) = chain.iter_mut().find(|effect| effect.uid == job.uid) else {
            return;
        };
        if effect.spatial.response != job.response_before
            || effect.spatial.size != job.size_before
            || effect.spatial.trim != job.trim_before
        {
            self.status = "impulse controls changed while loading. load the wav again.".into();
            return;
        }
        effect.spatial.response = ImpulseResponse::Wav(path);
        self.fx_rebuild_pending = true;
        self.dirty = true;
        self.status = "loaded impulse response".into();
    }
}

pub(super) fn live_spatial_fade_budget(rate: u32, frames: u32) -> u64 {
    // At 192 kHz/32 frames, roughly two 48,000-frame stereo processors
    // consumed ~60–63% of a callback at p99 in the isolated fade fixture.
    // Scale down at shorter periods. Larger periods get up to the test's
    // normal 128-frame quantum rather than extrapolating indefinitely.
    96_000_u64 * u64::from(frames.clamp(1, 128)) * 192_000 / (32 * u64::from(rate.max(1)))
}

#[cfg(test)]
mod spatial_device_tests {
    use super::*;

    #[test]
    fn hiding_the_spectrum_schedules_the_last_reader_poll() {
        let (mut tap, reader) = daw_engine::analysis::analysis_tap(48_000);
        let mut spatial = SpatialUi::default();
        spatial.readers.insert(
            1,
            vec![(
                1,
                VisibleAnalysis {
                    reader,
                    last_drawn: f64::NEG_INFINITY,
                    last_pass: 0,
                },
            )],
        );
        let ctx = eg_test_context();
        let mut frame = |time, shown| {
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                spatial.expire_hidden(ctx);
                if shown {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        spatial.readers.get_mut(&1).unwrap()[0].1.show(ui, true);
                    });
                }
            })
            .viewport_output[&egui::ViewportId::ROOT]
                .repaint_delay
        };
        for time in [0.0, 0.02, 0.04, 0.06] {
            frame(time, true);
        }
        let hidden_at = 0.08;
        let due = frame(hidden_at, false);
        assert!(due <= Duration::from_millis(100));
        frame(hidden_at + due.as_secs_f64() + 0.001, false);
        for _ in 0..daw_engine::analysis::N {
            tap.capture(StereoFrame {
                left: 1.0,
                right: 1.0,
            });
        }
        assert!(
            spatial.readers.get_mut(&1).unwrap()[0]
                .1
                .reader
                .spectrum(0.0, 0.0, false)
                .is_none()
        );
    }

    #[test]
    fn a_visible_bypassed_analyzer_lets_the_window_settle() {
        let (_, reader) = daw_engine::analysis::analysis_tap(48_000);
        let mut spatial = SpatialUi::default();
        spatial.readers.insert(
            1,
            vec![(
                1,
                VisibleAnalysis {
                    reader,
                    last_drawn: f64::NEG_INFINITY,
                    last_pass: 0,
                },
            )],
        );
        let ctx = eg_test_context();
        let mut due = Duration::ZERO;
        for time in [0.0, 0.02, 0.04, 0.06] {
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            due = ctx
                .run(input, |ctx| {
                    spatial.expire_hidden(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        spatial.readers.get_mut(&1).unwrap()[0].1.show(ui, false);
                    });
                })
                .viewport_output[&egui::ViewportId::ROOT]
                .repaint_delay;
        }
        assert_eq!(due, Duration::MAX);
    }

    #[test]
    fn unfocused_spectrum_holds_a_peak_at_96_khz() {
        let rate = 96_000;
        let (mut tap, reader) = daw_engine::analysis::analysis_tap(rate);
        let mut visible = VisibleAnalysis {
            reader,
            last_drawn: f64::NEG_INFINITY,
            last_pass: 0,
        };
        let ctx = eg_test_context();
        let mut time = 0.0;
        let mut held = f32::NEG_INFINITY;
        let mut draw = |time| {
            let input = egui::RawInput {
                focused: false,
                time: Some(time),
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                repaint::begin_frame(ctx, true, true, false);
                egui::CentralPanel::default().show(ctx, |ui| {
                    let analysis = visible.show(ui, true).unwrap();
                    if let Some((_, peaks)) = analysis.spectrum(0.0, 0.0, true) {
                        held = peaks.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                    }
                });
            });
            (
                output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                held,
            )
        };
        for _ in 0..3 {
            draw(time);
            time += 0.01;
        }
        for index in 0..daw_engine::analysis::N {
            let value = (std::f32::consts::TAU * 1000.0 * index as f32 / rate as f32).sin();
            tap.capture(StereoFrame {
                left: value,
                right: value,
            });
        }
        let (mut due, high) = draw(time);
        assert!(high > -12.0, "test tone never reached the display: {high}");
        for _ in 0..3 {
            for _ in 0..(due.as_secs_f64() * f64::from(rate)).round() as usize {
                tap.capture(StereoFrame::ZERO);
            }
            time += due.as_secs_f64();
            let (next, peak) = draw(time);
            assert_eq!(peak, high, "unfocused updates lost the held peak");
            due = next;
        }
    }

    #[test]
    fn tuner_reads_armed_input_and_then_the_clip_lane() {
        let wav = std::env::temp_dir().join(format!("rusty-tuner-clip-{}.wav", std::process::id()));
        let tone = |hz: f32, frame: u64| {
            0.3 * (std::f32::consts::TAU * hz * frame as f32 / 48_000.0).sin()
        };
        let mut writer = hound::WavWriter::create(
            &wav,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for frame in 0..12_000 {
            writer.write_sample(tone(220.0, frame)).unwrap();
        }
        writer.finalize().unwrap();

        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.project = Project::new("tuner", Tempo::default());
        let mut track = Track::new(1, "guitar", TrackKind::Audio);
        track
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Tuner));
        track.clips.push(printed_clip(4, wav.clone(), 0, PPQ));
        studio.project.tracks.push(track);
        for (armed, note) in [(true, 69), (false, 57)] {
            studio.project.tracks[0].armed = armed;
            let mut graph = studio.compiled_graph().unwrap();
            let spatial = SpatialGraphUi::take(&mut graph);
            studio.spatial_ui.activate(spatial, false);
            let node = studio.preferred_analysis_node(1);
            let uid = studio.project.tracks[0].effects[0].uid;
            let readers = studio.spatial_ui.readers.get_mut(&uid).unwrap();
            assert_eq!(readers.len(), 2);
            let reader = &mut select_analysis_reader(readers, node).unwrap().reader;
            reader.set_active(true);
            let monitor = &studio.track_monitors[&1];
            for frame in 0..6_000 {
                let sample = tone(440.0, frame);
                monitor.write(StereoFrame {
                    left: sample,
                    right: sample,
                });
                graph.render_frame(frame);
            }
            assert_eq!(
                reader.pitch().map(|pitch| pitch.note),
                Some(note),
                "armed={armed}"
            );
        }
        std::fs::remove_file(wav).unwrap();
    }

    #[test]
    fn custom_impulse_stays_inside_save_as_and_reopens_from_the_copy() {
        let temp = std::env::temp_dir().join(format!(
            "rusty-spatial-save-as-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let original_file = temp.join("original/original.rusty");
        let copy = temp.join("copy/copy.rusty");
        std::fs::create_dir_all(original_file.parent().unwrap()).unwrap();
        let import = temp.join("source.wav");
        let mut writer = hound::WavWriter::create(
            &import,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        writer.write_sample(30_000_i16).unwrap();
        for _ in 0..400 {
            writer.write_sample(0_i16).unwrap();
        }
        writer.finalize().unwrap();

        let staged = crate::project_media::stage_impulse_response(&original_file, &import).unwrap();
        assert!(staged.starts_with(original_file.parent().unwrap()));
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("source", Tempo::default());
        studio.project_path = Some(original_file.clone());
        let mut device = BuiltinEffect::new(BuiltinEffectKind::Convolution);
        device.spatial.response = ImpulseResponse::Wav(staged.clone());
        studio.project.master.effects = vec![device];
        studio.history = ProjectHistory::new(&studio.project);
        let selection = studio.editor_selection();
        let original_volume = studio.project.master.volume;
        studio.project.master.volume = 0.5;
        studio
            .history
            .observe(&mut studio.project, selection.clone(), false);
        studio.project.master.volume = 0.75;
        studio
            .history
            .observe(&mut studio.project, selection, false);
        studio.history_step(false);
        assert_eq!(studio.project.master.volume, 0.5);
        let before_save = (studio.history.revision(), studio.history.rows());

        studio.start_save(copy.clone());
        studio.wait_for_save();
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let saved = load_project_bytes(&std::fs::read(&copy).unwrap()).unwrap();
        let relative = saved.project.master.effects[0]
            .spatial
            .response
            .path()
            .unwrap();
        assert!(
            relative.starts_with("media") && relative.is_relative(),
            "{relative:?}"
        );
        let contained = copy.parent().unwrap().join(relative);
        assert_eq!(
            std::fs::read(&contained).unwrap(),
            std::fs::read(&import).unwrap()
        );
        assert_eq!(
            studio.project.master.effects[0].spatial.response.path(),
            Some(contained.as_path())
        );
        let manifest = crate::project_media::read_manifest(&copy).unwrap();
        assert!(manifest.assets.iter().any(|asset| asset.path == relative));
        std::fs::remove_file(&staged).unwrap();
        assert_eq!(
            (studio.history.revision(), studio.history.rows()),
            before_save
        );
        for (redo, expected_volume) in [(false, original_volume), (true, 0.5), (true, 0.75)] {
            studio.history_step(redo);
            assert_eq!(studio.project.master.volume, expected_volume);
            let ir = studio.project.master.effects[0]
                .spatial
                .response
                .path()
                .unwrap();
            assert_eq!(ir, contained);
            assert!(ir.is_file());
        }
        let (reopened, _, _) = Studio::read_project_file(&copy).unwrap();
        assert_eq!(
            reopened.master.effects[0].spatial.response.path(),
            Some(contained.as_path())
        );

        let mut escaped = reopened;
        escaped.master.effects[0].spatial.response = ImpulseResponse::Wav("../source.wav".into());
        let outside = temp.join("copy/escaped.rusty");
        std::fs::write(
            &outside,
            daw_core::project_to_json(&escaped, false).unwrap(),
        )
        .unwrap();
        assert!(Studio::read_project_file(&outside).is_err());

        let third = temp.join("third/third.rusty");
        let revision = studio.history.revision();
        studio.start_save(third);
        studio.project.master.volume = 0.35;
        studio.dirty = true;
        studio.wait_for_save();
        assert!(
            studio.dirty,
            "the save did not include the edit made after it started"
        );
        assert_eq!(studio.history.revision(), revision + 1);
        std::fs::remove_file(contained).unwrap();
        studio.history_step(false);
        assert_eq!(studio.project.master.volume, 0.75);
        assert!(
            studio.project.master.effects[0]
                .spatial
                .response
                .path()
                .unwrap()
                .is_file()
        );
        std::fs::remove_dir_all(&temp).unwrap();
    }
}
