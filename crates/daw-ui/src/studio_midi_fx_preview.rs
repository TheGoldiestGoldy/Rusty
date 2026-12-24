// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

#[derive(Clone, Copy)]
pub(super) struct MidiFxPreviewClock {
    pub(super) bpm: f32,
    pub(super) meter: daw_core::TimeSignature,
    pub(super) scale: Option<daw_core::ScaleDefinition>,
}

impl MidiFxPreviewClock {
    const SAMPLE_RATE: u32 = 48_000;

    pub(super) fn from_project(project: &Project) -> Self {
        Self {
            bpm: project
                .tempo_map
                .tempo_at(MusicalTime::ZERO)
                .map_or(120.0, |tempo| tempo.bpm()) as f32,
            meter: project.time_signature,
            scale: project.global_scale,
        }
    }

    fn division_frames(self, setting: f32) -> f32 {
        let index = setting.round().clamp(0.0, 17.0) as usize;
        let quarters = daw_core::params::MIDI_FX_DIVISION_QUARTERS[index];
        let meter = if matches!(index, 0 | 8 | 14) {
            f32::from(self.meter.numerator) / f32::from(self.meter.denominator.max(1))
        } else {
            1.0
        };
        Self::SAMPLE_RATE as f32 * 60.0 / self.bpm.max(1.0) * quarters * meter
    }

    pub(super) fn chain(self, effect: &MidiEffect) -> daw_engine::MidiFxChain {
        // This deterministic example has no relationship to the live graph or
        // its per-project random sequence.
        daw_engine::MidiFxChain::from_effects_with_clock_and_scale(
            std::slice::from_ref(effect),
            1,
            Self::SAMPLE_RATE,
            self.bpm,
            self.scale,
        )
        .with_time_signature(self.meter)
    }
}

pub(super) fn midi_fx_preview(
    ui: &mut egui::Ui,
    editor: &mut MidiFxEditor,
    effect: &MidiEffect,
    clock: MidiFxPreviewClock,
) {
    eg_panel_frame().fill(EG_CARBON).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            eg_heading(ui, "preview", eg_display(13.0), EG_PHOSPHOR);
            if effect.kind == MidiEffectKind::Arp && effect.enabled {
                let running = editor.preview_started.is_some();
                if ui
                    .button(if running { "stop" } else { "run leds" })
                    .clicked()
                {
                    editor.preview_started = if running { None } else { Some(Instant::now()) };
                    editor.preview_step = 0;
                }
                if !running && ui.button("step").clicked() {
                    editor.preview_step = (editor.preview_step + 1) % 12;
                }
            }
        });
        if !effect.enabled {
            ui.label("bypassed · midi passes through");
            return;
        }

        let (outer, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 123.0), egui::Sense::hover());
        if !ui.is_rect_visible(outer) {
            return;
        }
        let painter = ui.painter_at(outer);
        eg_lcd_backdrop(&painter, outer);
        let plot = outer.shrink(10.0);
        let values = effect.param_values();
        let footer = match effect.kind {
            MidiEffectKind::Arp => {
                editor.preview_visible = true;
                draw_midi_arp_preview(ui, &painter, plot, editor, effect, &values, clock);
                "held notes: C3 · E3 · G3".to_owned()
            }
            MidiEffectKind::Chord => {
                use daw_engine::live_plugin::LiveMidiMessage::NoteOn;
                let mut chain = clock.chain(effect);
                let mut events = daw_engine::MidiFxEventBuffer::default();
                chain.input(0, 0, NoteOn(48, 96), &mut events);
                // Flush an illustrative single chord's complete strum.
                chain.process_frame(u64::from(MidiFxPreviewClock::SAMPLE_RATE) * 2, &mut events);
                let tones: Vec<_> = events
                    .as_slice()
                    .iter()
                    .filter_map(|event| match event.message {
                        Some(NoteOn(note, velocity)) => Some((note, velocity)),
                        _ => None,
                    })
                    .collect();
                for (i, &(note, velocity)) in tones.iter().enumerate() {
                    let x = plot.left() + plot.width() * (i as f32 + 0.5) / tones.len() as f32;
                    let top =
                        plot.bottom() - 19.0 - plot.height() * 0.72 * f32::from(velocity) / 127.0;
                    eg_glow_line(
                        &painter,
                        [Pos2::new(x, top), Pos2::new(x, plot.bottom() - 19.0)],
                        3.0,
                        EG_EMBER,
                    );
                    midi_fx_plot_text(
                        &painter,
                        Pos2::new(x, plot.bottom() - 7.0),
                        &format!("{:+}", i16::from(note) - 48),
                    );
                }
                format!("C3 · {} tones · {:.0} ms strum", tones.len(), values[7])
            }
            MidiEffectKind::Scale => {
                use daw_core::{PitchClass, ScaleDefinition, ScaleMode};
                let local_root = PitchClass::from_midi(values[0].round().clamp(0.0, 11.0) as u8);
                let local = (values[1] >= 1.0).then(|| {
                    let mode = values[1].round().clamp(1.0, 12.0) as usize;
                    ScaleDefinition::new(local_root, ScaleMode::ALL[mode - 1])
                });
                let scale = if values[3] >= 0.5 {
                    clock
                        .scale
                        .or(Some(ScaleDefinition::new(PitchClass::C, ScaleMode::Major)))
                } else {
                    local
                };
                for pitch in 0..12 {
                    let x = plot.left() + plot.width() * (f32::from(pitch) + 0.5) / 12.0;
                    let class = PitchClass::from_midi(pitch);
                    let active = scale.is_none_or(|scale| scale.contains_pitch_class(class));
                    let root = scale.map_or(local_root, |scale| scale.root) == class;
                    let center = Pos2::new(x, plot.center().y);
                    eg_led(
                        &painter,
                        center,
                        active,
                        if root { EG_EMBER_HI } else { EG_EMBER },
                    );
                    if root {
                        midi_fx_plot_text(
                            &painter,
                            center + Vec2::new(0.0, 17.0),
                            &midi_fx_display(effect.kind, 0, f32::from(pitch)),
                        );
                    }
                }
                let mode = if values[3] >= 0.5 {
                    "project scale".to_owned()
                } else {
                    midi_fx_display(effect.kind, 1, values[1])
                };
                format!("{mode} · {}", midi_fx_display(effect.kind, 2, values[2]))
            }
            MidiEffectKind::NoteLength => {
                let sync = values[4] >= 0.5;
                let on_release = values[2] >= 0.5;
                let duration = if sync {
                    clock.division_frames(values[1]) / 48.0
                } else {
                    values[0]
                } * values[3];
                let end = (duration + if on_release { 400.0 } else { 0.0 }).max(400.0);
                let p = |ms| plot.left() + plot.width() * ms / end;
                midi_fx_plot_bar(&painter, p(0.0), p(400.0), plot.top() + 25.0, EG_ASH);
                let start = if on_release { 400.0 } else { 0.0 };
                midi_fx_plot_bar(
                    &painter,
                    p(start),
                    p(start + duration),
                    plot.top() + 65.0,
                    EG_EMBER,
                );
                format!(
                    "{} · {} · {:.0} ms",
                    if sync { "Sync" } else { "Free" },
                    if on_release { "note-off" } else { "note-on" },
                    duration
                )
            }
            MidiEffectKind::Random => {
                let choices = values[1].round().clamp(1.0, 12.0) as i32;
                let alternate = values[3] >= 0.5;
                let chance = values[0];
                if chance > 0.0 {
                    for i in 0..choices {
                        if alternate && i != 0 && i != choices - 1 {
                            continue;
                        }
                        let x = plot.left() + plot.width() * (i as f32 + 0.5) / choices as f32;
                        eg_led(
                            &painter,
                            Pos2::new(x, plot.center().y - 10.0),
                            true,
                            EG_EMBER,
                        );
                        if choices <= 6 || i == 0 || i == choices - 1 {
                            let interval = values[2] as i32 + i - (choices - 1) / 2;
                            midi_fx_plot_text(
                                &painter,
                                Pos2::new(x, plot.center().y + 11.0),
                                &format!("{interval:+}"),
                            );
                        }
                    }
                } else {
                    midi_fx_plot_text(&painter, plot.center(), "all notes suppressed");
                }
                format!(
                    "{:.0}% pass · {}{}",
                    chance * 100.0,
                    if alternate { "alternate" } else { "random" },
                    if values[4] >= 0.5 {
                        " · before scale fold"
                    } else {
                        ""
                    }
                )
            }
            MidiEffectKind::Velocity => {
                use daw_engine::live_plugin::LiveMidiMessage::NoteOn;
                let mut mean = effect.clone();
                mean.params = values.clone();
                mean.params[4] = 0.0;
                let mut chain = clock.chain(&mean);
                let p = |input: u8, output: u8| {
                    Pos2::new(
                        plot.left() + plot.width() * f32::from(input) / 127.0,
                        plot.bottom() - plot.height() * f32::from(output) / 127.0,
                    )
                };
                painter.line_segment([p(0, 0), p(127, 127)], Stroke::new(1.0_f32, EG_SMOKE));
                let points = (1_u8..=127)
                    .step_by(7)
                    .map(|input| {
                        let mut events = daw_engine::MidiFxEventBuffer::default();
                        chain.input(0, 0, NoteOn(48, input), &mut events);
                        let output = events
                            .as_slice()
                            .iter()
                            .find_map(|event| match event.message {
                                Some(NoteOn(_, velocity)) => Some(velocity),
                                _ => None,
                            })
                            .unwrap_or(input);
                        p(input, output)
                    })
                    .collect();
                eg_glow_path(&painter, points, 1.4, EG_EMBER);
                format!(
                    "out {:.0}–{:.0} · random {:.0}%",
                    values[2].max(1.0),
                    values[3].max(values[2]).max(1.0),
                    values[4] * 100.0
                )
            }
            MidiEffectKind::Pitch => {
                let key_x = |note| plot.left() + plot.width() * note / 127.0;
                let low = values[1];
                let high = values[2].max(low);
                midi_fx_plot_bar(
                    &painter,
                    plot.left(),
                    plot.right(),
                    plot.top() + 27.0,
                    EG_SMOKE,
                );
                midi_fx_plot_bar(
                    &painter,
                    key_x(low),
                    key_x(high),
                    plot.top() + 27.0,
                    EG_EMBER,
                );
                let note = 48.0_f32;
                let output = if (low..=high).contains(&note) {
                    (note + values[0]).clamp(0.0, 127.0)
                } else {
                    note
                };
                midi_fx_plot_bar(
                    &painter,
                    key_x(note),
                    key_x(output),
                    plot.top() + 65.0,
                    EG_EMBER_HI,
                );
                format!("{:+.0} st · {:.0}–{:.0} input", values[0], low, high)
            }
        };
        ui.label(
            egui::RichText::new(footer)
                .font(eg_mono(11.0))
                .color(EG_BONE),
        );
        if effect.kind == MidiEffectKind::Velocity && values[4] > 0.0 {
            ui.label("curve shown without random variation.");
        }
    });
}

fn midi_fx_plot_bar(painter: &egui::Painter, from: f32, to: f32, y: f32, color: Color32) {
    if (to - from).abs() < 1.0 {
        eg_led(painter, Pos2::new(from, y), true, color);
    } else {
        eg_glow_line(painter, [Pos2::new(from, y), Pos2::new(to, y)], 3.0, color);
    }
}

fn midi_fx_plot_text(painter: &egui::Painter, center: Pos2, label: &str) {
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        label,
        eg_mono(10.0),
        EG_BONE,
    );
}

pub(super) struct MidiFxArpStep {
    pub(super) start: u64,
    pub(super) duration: u64,
    pub(super) notes: Vec<u8>,
}

pub(super) fn midi_fx_arp_steps(
    effect: &MidiEffect,
    values: &[f32],
    clock: MidiFxPreviewClock,
) -> [MidiFxArpStep; 12] {
    use daw_engine::live_plugin::LiveMidiMessage::NoteOn;

    let period = if values[10] >= 0.5 {
        values[11] * 48.0
    } else {
        clock.division_frames(values[0])
    };
    let swing = 2.0 * (values[6].clamp(0.5, 0.75) - 0.5);
    let beat = (f64::from(MidiFxPreviewClock::SAMPLE_RATE) * 60.0 / f64::from(clock.bpm.max(1.0))
        * 4.0
        / f64::from(clock.meter.denominator.max(1)))
    .round()
    .max(1.0) as u64;
    let beat_retrigger = values[12] == 2.0;
    let mut chain = clock.chain(effect);
    let mut events = daw_engine::MidiFxEventBuffer::default();
    for note in [48, 52, 55] {
        chain.input(0, 0, NoteOn(note, 96), &mut events);
    }
    let mut frame = 0_u64;
    let mut engine_step = 0_u32;
    std::array::from_fn(|_| {
        if beat_retrigger && frame.is_multiple_of(beat) {
            engine_step = 0;
        }
        events.clear();
        chain.process_frame(frame, &mut events);
        let notes = events
            .as_slice()
            .iter()
            .filter_map(|event| match event.message {
                Some(NoteOn(note, _)) => Some(note),
                _ => None,
            })
            .collect();

        let nominal = (period
            * if engine_step.is_multiple_of(2) {
                1.0 + swing
            } else {
                1.0 - swing
            })
        .round()
        .max(1.0) as u64;
        let duration = if beat_retrigger {
            nominal.min(beat - frame % beat)
        } else {
            nominal
        };
        let step = MidiFxArpStep {
            start: frame,
            duration,
            notes,
        };
        frame += duration;
        engine_step += 1;
        step
    })
}

fn draw_midi_arp_preview(
    ui: &egui::Ui,
    painter: &egui::Painter,
    plot: Rect,
    editor: &MidiFxEditor,
    effect: &MidiEffect,
    values: &[f32],
    clock: MidiFxPreviewClock,
) {
    let steps = midi_fx_arp_steps(effect, values, clock);
    let end = steps[11].start + steps[11].duration;
    let lit_step = editor.preview_started.map_or(editor.preview_step, |start| {
        let frame = (start.elapsed().as_secs_f64() * f64::from(MidiFxPreviewClock::SAMPLE_RATE))
            as u64
            % end;
        let step = steps.partition_point(|step| step.start <= frame) - 1;
        let remaining = steps[step].start + steps[step].duration - frame;
        let seconds =
            (remaining as f64 / f64::from(MidiFxPreviewClock::SAMPLE_RATE)).max(1.0 / 30.0);
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(seconds));
        step
    });

    let mut pitches: Vec<_> = steps
        .iter()
        .flat_map(|step| step.notes.iter().copied())
        .collect();
    pitches.sort_unstable();
    pitches.dedup();
    let lane_height = plot.height() / pitches.len().max(1) as f32;
    let plot = if lane_height >= 12.0 && plot.width() >= 160.0 {
        for (lane, pitch) in pitches.iter().enumerate() {
            let y = plot.bottom() - (lane as f32 + 0.5) * lane_height;
            midi_fx_plot_text(
                painter,
                Pos2::new(plot.left() + 10.0, y),
                &piano_note_name(*pitch),
            );
        }
        Rect::from_min_max(plot.min + Vec2::new(27.0, 0.0), plot.max)
    } else {
        plot
    };
    let step_width = plot.width() / 12.0;
    let lit_x = plot.left() + step_width * lit_step as f32;
    painter.rect_filled(
        Rect::from_min_size(
            Pos2::new(lit_x, plot.top()),
            Vec2::new(step_width, plot.height()),
        ),
        1.0,
        EG_EMBER.gamma_multiply(0.16),
    );
    eg_playhead_cap(painter, lit_x, plot.top() + 2.0);
    for (index, step) in steps.iter().enumerate() {
        let x = plot.left() + index as f32 * step_width;
        for (lane, note) in pitches.iter().enumerate() {
            let y = plot.bottom() - (lane as f32 + 0.5) * lane_height;
            let on = step.notes.contains(note);
            let width = if on {
                (values[2] * step_width).clamp(2.0, (step_width - 2.0).max(2.0))
            } else {
                2.0
            };
            painter.rect_filled(
                Rect::from_min_size(Pos2::new(x + 1.0, y - 2.0), Vec2::new(width, 4.0)),
                1.0,
                if on && index == lit_step {
                    EG_EMBER_HI
                } else if on {
                    EG_EMBER
                } else {
                    EG_SMOKE
                },
            );
        }
    }
}
