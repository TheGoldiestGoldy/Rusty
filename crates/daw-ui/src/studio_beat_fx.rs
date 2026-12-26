// SPDX-License-Identifier: GPL-3.0-or-later
// Beat effects pack (marathon 06): CHANNEL panels for DELAY, FILTER,
// SATURATOR, LIMITER and BITCRUSH. Ember/Grid widgets only (eg_knob via the
// device knob helpers, eg_key toggles, the LCD backdrop and the COMP's
// gain-reduction VU). Every knob writes the project; `effect_chain_edited`
// sends it to the live parameter bank without a rebuild.

use super::*;

/// Knob whose position maps to `value` through `to_normal`/`from_normal`
/// (log frequency, discrete steps). Same look and gestures as
/// `eg_device_knob`.
#[allow(clippy::too_many_arguments)]
fn eg_mapped_knob(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    label: &str,
    value: &mut f32,
    to_normal: impl Fn(f32) -> f32,
    from_normal: impl Fn(f32) -> f32,
    default: f32,
    format: impl Fn(f32) -> String,
    hover: &str,
) -> bool {
    let mut changed = false;
    let color = eg_next_control_color(ui);
    ui.push_id(id_salt, |ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(58.0, 84.0),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                ui.set_width(58.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(egui::RichText::new(label).font(eg_ui(11.0)).color(EG_BONE));
                let mut normal = to_normal(*value).clamp(0.0, 1.0);
                let response = eg_knob_wired(ui, &mut normal, 38.0, false, color);
                if response.double_clicked() {
                    if *value != default {
                        *value = default;
                        changed = true;
                    }
                } else if response.changed() {
                    let next = from_normal(normal);
                    if next != *value {
                        *value = next;
                        changed = true;
                    }
                }
                if response.hovered() || response.dragged() {
                    response.help(
                        &label.to_uppercase(),
                        format!("{} · {hover}", format(*value)),
                    );
                } else {
                    response.on_hover_text(hover);
                }
                ui.label(
                    egui::RichText::new(format(*value))
                        .font(eg_mono(10.0))
                        .color(color),
                );
            },
        );
    });
    changed
}

/// Log-scaled frequency knob from `min` to `max` Hz.
#[allow(clippy::too_many_arguments)]
fn eg_hz_knob(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    label: &str,
    value: &mut f32,
    min: f32,
    max: f32,
    default: f32,
    hover: &str,
) -> bool {
    let span = (max / min).ln();
    eg_mapped_knob(
        ui,
        id_salt,
        label,
        value,
        |hz| (hz.max(min) / min).ln() / span,
        |normal| (min * (normal * span).exp()).clamp(min, max),
        default,
        |hz| {
            if hz >= 1000.0 {
                format!("{:.1}k", hz / 1000.0)
            } else if hz < 10.0 {
                format!("{hz:.2} Hz")
            } else {
                format!("{hz:.0} Hz")
            }
        },
        hover,
    )
}

/// Knob that steps through `all`; `selected` is the current choice.
#[allow(clippy::too_many_arguments)]
fn eg_choice_knob<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    label: &str,
    all: &[T],
    selected: &mut T,
    default: T,
    name: impl Fn(T) -> &'static str,
    hover: &str,
) -> bool {
    let last = (all.len() - 1).max(1) as f32;
    let mut index = daw_core::choice_index(all, *selected);
    let changed = eg_mapped_knob(
        ui,
        id_salt,
        label,
        &mut index,
        |i| i / last,
        |normal| (normal * last).round(),
        daw_core::choice_index(all, default),
        |i| name(daw_core::choice_at(all, i)).to_owned(),
        hover,
    );
    if changed {
        *selected = daw_core::choice_at(all, index);
    }
    changed
}

/// A row of Ember/Grid keys, one per choice; the lit key is `selected`.
fn eg_choice_keys<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash + Copy,
    all: &[T],
    selected: &mut T,
    name: impl Fn(T) -> &'static str,
    title: &str,
    hover: &str,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        for &choice in all {
            let label = name(choice);
            let width = 12.0 + 7.0 * label.len() as f32;
            if eg_key(
                ui,
                (id_salt, label),
                Vec2::new(width.max(30.0), 22.0),
                label,
                *selected == choice,
                EgKeyStyle::Toggle,
            )
            .help(title, hover)
            .clicked()
                && *selected != choice
            {
                *selected = choice;
                changed = true;
            }
        }
    });
    changed
}

/// UTILITY controls: gain, balance, width, mono/bass-mono, phase, swap and
/// DC filter. Every control edits the saved device; the engine reads the
/// live bank, so none of these knobs rebuilds the graph.
pub(super) fn draw_utility(
    ui: &mut egui::Ui,
    effect: &mut BuiltinEffect,
    track_id: u64,
    index: usize,
) -> bool {
    use daw_core::UtilityPhase;
    let defaults = BuiltinEffect::new(effect.kind);
    let d = &defaults.utility;
    let stage = fx_stage(ui);
    let mut changed = false;
    let key = |name: &'static str| (name, track_id, index);
    let params = &mut effect.utility;
    let gain_text = |db: f32| {
        if db <= -59.5 {
            "-INF".to_owned()
        } else {
            format!("{db:+.1} dB")
        }
    };
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_width(258.0);
            fx_dials(ui, 4, |ui| {
                changed |= eg_device_knob(
                    ui,
                    key("util-gain"),
                    "gain",
                    &mut params.gain_db,
                    -60.0..=24.0,
                    d.gain_db,
                    gain_text,
                    "channel gain. the bottom is silence. double-click resets.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("util-pan"),
                    "pan",
                    &mut params.pan,
                    -1.0..=1.0,
                    d.pan,
                    |pan| {
                        if pan.abs() < 0.02 {
                            "C".to_owned()
                        } else if pan < 0.0 {
                            format!("L{:.0}", -pan * 100.0)
                        } else {
                            format!("R{:.0}", pan * 100.0)
                        }
                    },
                    "balance between left and right. double-click centres.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("util-width"),
                    "width",
                    &mut params.width,
                    0.0..=2.0,
                    d.width,
                    |width| format!("{:.0}%", width * 100.0),
                    "stereo width: 0 % sums to mono, 100 % is unchanged, 200 % widens.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("util-bass"),
                    "bass mono",
                    &mut params.bass_mono_hz,
                    0.0..=500.0,
                    d.bass_mono_hz,
                    |hz| {
                        if hz <= 1.0 {
                            "OFF".to_owned()
                        } else {
                            format!("{hz:.0} Hz")
                        }
                    },
                    "folds everything below this frequency to mono. the bottom is off.",
                );
                let snapped = daw_core::utility::bass_cutoff_from_hz(params.bass_mono_hz);
                if snapped != params.bass_mono_hz {
                    params.bass_mono_hz = snapped;
                    changed = true;
                }
            });
        });
        ui.vertical(|ui| {
            ui.add_space(5.0);
            changed |= eg_flag_key(
                ui,
                key("util-mono"),
                "MONO",
                &mut params.mono,
                "MONO",
                "fold the whole channel to mono.",
            );
            changed |= eg_flag_key(
                ui,
                key("util-swap"),
                "SWAP L/R",
                &mut params.swap,
                "SWAP",
                "exchange the left and right channels.",
            );
            changed |= eg_flag_key(
                ui,
                key("util-dc"),
                "DC FILTER",
                &mut params.dc_filter,
                "DC FILTER",
                "remove dc offset and sub-audio rumble.",
            );
        });
    });
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("PHASE")
                .font(eg_mono(9.0))
                .color(EG_ASH),
        );
        changed |= eg_choice_keys(
            ui,
            key("util-phase"),
            &UtilityPhase::ALL,
            &mut params.phase,
            UtilityPhase::label,
            "PHASE",
            "invert the left, the right or both channels.",
        );
    });
    paint_fx_stage(ui, stage, effect);
    changed
}

/// One on/off key.
fn eg_flag_key(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    label: &str,
    value: &mut bool,
    title: &str,
    hover: &str,
) -> bool {
    let width = (12.0 + 7.0 * label.len() as f32).max(30.0);
    if eg_key(
        ui,
        id_salt,
        Vec2::new(width, 22.0),
        label,
        *value,
        EgKeyStyle::Toggle,
    )
    .help(title, hover)
    .clicked()
    {
        *value = !*value;
        true
    } else {
        false
    }
}

pub(super) fn percent(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}

/// Small LCD with a big and a small line of dot-matrix text.
fn beat_fx_lcd(ui: &mut egui::Ui, big: &str, small: &str) {
    let size = Vec2::new(ui.available_width(), 72.0);
    let (lcd, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(lcd);
    eg_lcd_backdrop(&painter, lcd);
    eg_dot_matrix(
        &painter,
        lcd.left_top() + Vec2::new(10.0, 10.0),
        big,
        3.2,
        EG_EMBER,
        true,
    );
    eg_dot_matrix(
        &painter,
        lcd.left_top() + Vec2::new(10.0, 46.0),
        small,
        2.0,
        EG_EMBER_HI,
        false,
    );
    eg_scanlines(&painter, lcd);
}

/// FILTER response curve on the LCD backdrop.
fn filter_curve_lcd(ui: &mut egui::Ui, beat: &daw_core::BeatFxParams, rate: u32) {
    let size = Vec2::new(ui.available_width(), 78.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    eg_lcd_backdrop(&painter, rect);
    let plot = rect.shrink2(Vec2::new(6.0, 6.0));
    let (lo, hi) = (20.0_f32.ln(), 20_000.0_f32.ln());
    let points = (0..=60)
        .map(|i| {
            let fraction = i as f32 / 60.0;
            let hz = (lo + fraction * (hi - lo)).exp();
            let response = daw_engine::beat_effects::filter_response(
                beat.filter_mode,
                beat.slope_24,
                beat.cutoff_hz,
                beat.resonance,
                hz.min(rate as f32 * 0.45),
                rate,
            );
            let db = (20.0 * response.max(1e-4).log10()).clamp(-36.0, 18.0);
            Pos2::new(
                plot.left() + fraction * plot.width(),
                plot.top() + (18.0 - db) / 54.0 * plot.height(),
            )
        })
        .collect::<Vec<_>>();
    eg_glow_path(&painter, points, 1.2, EG_EMBER);
    eg_scanlines(&painter, rect);
}

/// Panel body of one beat device. Returns whether a knob or key changed.
pub(super) fn draw_beat_fx(
    ui: &mut egui::Ui,
    effect: &mut BuiltinEffect,
    track_id: u64,
    index: usize,
    gain_reduction: f32,
    sample_rate: u32,
) -> bool {
    use daw_core::{DelaySync, FilterMode, LfoShape, LfoSync, SatCurve};
    let defaults = BuiltinEffect::new(effect.kind);
    let d = &defaults.beat;
    let mut changed = false;
    let key = |name: &'static str| (name, track_id, index);
    match effect.kind {
        BuiltinEffectKind::Delay => {
            let beat = &mut effect.beat;
            let time = if beat.delay_sync == DelaySync::Free {
                format!("{:.0}MS", beat.delay_ms)
            } else {
                beat.delay_sync.label().to_owned()
            };
            beat_fx_lcd(ui, &time, &format!("FB {:.0}", beat.feedback * 100.0));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                changed |= eg_choice_knob(
                    ui,
                    key("dly-sync"),
                    "SYNC",
                    &DelaySync::ALL,
                    &mut beat.delay_sync,
                    d.delay_sync,
                    DelaySync::label,
                    "echo time in notes at the song tempo, or free for milliseconds.",
                );
                ui.add_enabled_ui(beat.delay_sync == DelaySync::Free, |ui| {
                    changed |= eg_device_knob(
                        ui,
                        key("dly-ms"),
                        "TIME",
                        &mut beat.delay_ms,
                        1.0..=2000.0,
                        d.delay_ms,
                        |v| format!("{v:.0} ms"),
                        "echo time when sync is free. double-click resets.",
                    );
                });
                changed |= eg_device_knob(
                    ui,
                    key("dly-fb"),
                    "FEEDBACK",
                    &mut beat.feedback,
                    0.0..=0.95,
                    d.feedback,
                    percent,
                    "how much of each echo repeats. double-click resets.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("dly-wet"),
                    "WET",
                    &mut effect.wet,
                    0.0..=1.0,
                    defaults.wet,
                    percent,
                    "dry to echo blend. double-click resets.",
                );
            });
            let beat = &mut effect.beat;
            ui.horizontal(|ui| {
                changed |= eg_flag_key(
                    ui,
                    key("dly-pp"),
                    "PING-PONG",
                    &mut beat.ping_pong,
                    "PING-PONG",
                    "bounce the echoes between left and right.",
                );
                ui.add_space(6.0);
                changed |= eg_hz_knob(
                    ui,
                    key("dly-hp"),
                    "HP",
                    &mut beat.delay_hp_hz,
                    20.0,
                    2000.0,
                    d.delay_hp_hz,
                    "thins each repeat: cuts lows in the feedback. double-click resets.",
                );
                changed |= eg_hz_knob(
                    ui,
                    key("dly-lp"),
                    "LP",
                    &mut beat.delay_lp_hz,
                    500.0,
                    20_000.0,
                    d.delay_lp_hz,
                    "darkens each repeat: cuts highs in the feedback. double-click resets.",
                );
            });
        }
        BuiltinEffectKind::Filter => {
            let beat = &mut effect.beat;
            filter_curve_lcd(ui, beat, sample_rate);
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    changed |= eg_choice_keys(
                        ui,
                        key("flt-mode"),
                        &FilterMode::ALL,
                        &mut beat.filter_mode,
                        FilterMode::label,
                        "MODE",
                        "low-pass, high-pass, band-pass or notch.",
                    );
                });
                ui.horizontal(|ui| {
                    changed |= eg_flag_key(
                        ui,
                        key("flt-24"),
                        "24 DB",
                        &mut beat.slope_24,
                        "SLOPE",
                        "on: steep 24 dB per octave. off: gentle 12 dB.",
                    );
                    changed |= eg_choice_keys(
                        ui,
                        key("flt-shape"),
                        &LfoShape::ALL,
                        &mut beat.lfo_shape,
                        LfoShape::label,
                        "LFO SHAPE",
                        "waveform that moves the cutoff.",
                    );
                });
            });
            ui.horizontal(|ui| {
                changed |= eg_hz_knob(
                    ui,
                    key("flt-cut"),
                    "CUTOFF",
                    &mut beat.cutoff_hz,
                    20.0,
                    20_000.0,
                    d.cutoff_hz,
                    "filter frequency. double-click resets.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("flt-res"),
                    "RESO",
                    &mut beat.resonance,
                    0.0..=1.0,
                    d.resonance,
                    percent,
                    "peak at the cutoff. safe at maximum. double-click resets.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("flt-drive"),
                    "DRIVE",
                    &mut beat.filter_drive_db,
                    0.0..=24.0,
                    d.filter_drive_db,
                    |v| format!("{v:.1} dB"),
                    "saturates the input before the filter. double-click resets.",
                );
                changed |= eg_choice_knob(
                    ui,
                    key("flt-sync"),
                    "LFO RATE",
                    &LfoSync::ALL,
                    &mut beat.lfo_sync,
                    d.lfo_sync,
                    LfoSync::label,
                    "lfo cycle in notes, locked to the song, or free for Hz.",
                );
                ui.add_enabled_ui(beat.lfo_sync == LfoSync::Free, |ui| {
                    changed |= eg_hz_knob(
                        ui,
                        key("flt-hz"),
                        "LFO HZ",
                        &mut beat.lfo_hz,
                        0.05,
                        20.0,
                        d.lfo_hz,
                        "lfo speed when lfo rate is free. double-click resets.",
                    );
                });
                changed |= eg_device_knob(
                    ui,
                    key("flt-depth"),
                    "DEPTH",
                    &mut beat.lfo_depth,
                    0.0..=1.0,
                    d.lfo_depth,
                    |v| format!("±{:.1} oct", v * 4.0),
                    "how far the lfo sweeps the cutoff. double-click resets.",
                );
            });
        }
        BuiltinEffectKind::Saturator => {
            let beat = &mut effect.beat;
            let drive = format!("+{:.0} DB", beat.sat_drive_db);
            beat_fx_lcd(ui, beat.sat_curve.label(), &drive);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                changed |= eg_choice_keys(
                    ui,
                    key("sat-curve"),
                    &SatCurve::ALL,
                    &mut beat.sat_curve,
                    SatCurve::label,
                    "CURVE",
                    "soft is warm, hard clips (oversampled), tape is gentle and uneven.",
                );
            });
            ui.horizontal(|ui| {
                changed |= eg_device_knob(
                    ui,
                    key("sat-drive"),
                    "DRIVE",
                    &mut beat.sat_drive_db,
                    0.0..=36.0,
                    d.sat_drive_db,
                    |v| format!("{v:.1} dB"),
                    "how hard the signal hits the curve. double-click resets.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("sat-tone"),
                    "TONE",
                    &mut beat.sat_tone_db,
                    -6.0..=6.0,
                    d.sat_tone_db,
                    |v| format!("{v:+.1} dB"),
                    "tilts darker or brighter. double-click resets.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("sat-out"),
                    "OUTPUT",
                    &mut beat.sat_output_db,
                    -24.0..=6.0,
                    d.sat_output_db,
                    |v| format!("{v:+.1} dB"),
                    "level after the curve. double-click resets.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("sat-wet"),
                    "WET",
                    &mut effect.wet,
                    0.0..=1.0,
                    defaults.wet,
                    percent,
                    "dry to saturated blend. double-click resets.",
                );
            });
        }
        BuiltinEffectKind::Limiter => {
            let stage = fx_stage(ui);
            let beat = &mut effect.beat;
            fx_dials(ui, 3, |ui| {
                changed |= eg_device_knob(
                    ui,
                    key("lim-gain"),
                    "gain",
                    &mut beat.limiter_gain_db,
                    0.0..=24.0,
                    d.limiter_gain_db,
                    |v| format!("+{v:.1} dB"),
                    "pushes the level into the limiter. double-click resets.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("lim-ceil"),
                    "ceiling",
                    &mut beat.ceiling_db,
                    -12.0..=0.0,
                    d.ceiling_db,
                    |v| format!("{v:.1} dB"),
                    "sample ceiling at this insert, before the fader. double-click resets.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("lim-rel"),
                    "release",
                    &mut effect.release_ms,
                    10.0..=1000.0,
                    defaults.release_ms,
                    |v| format!("{v:.0} ms"),
                    "how fast it lets go after a peak. double-click resets.",
                );
            });
            paint_fx_stage(ui, stage, effect);
            fx_meter(ui, effect.uid, gain_reduction, effect.enabled);
        }
        BuiltinEffectKind::Chorus => {
            let stage = fx_stage(ui);
            let chorus = &mut effect.beat.chorus;
            let defaults_chorus = &d.chorus;
            fx_dials(ui, 9, |ui| {
                changed |= eg_choice_knob(
                    ui,
                    key("chorus-sync"),
                    "sync",
                    &LfoSync::ALL,
                    &mut chorus.sync,
                    defaults_chorus.sync,
                    LfoSync::label,
                    "short ticks show four quarter notes. tall ticks show four bars. free uses hz.",
                );
                ui.add_enabled_ui(chorus.sync == LfoSync::Free, |ui| {
                    changed |= eg_hz_knob(
                        ui,
                        key("chorus-rate"),
                        "rate",
                        &mut chorus.rate_hz,
                        0.05,
                        20.0,
                        defaults_chorus.rate_hz,
                        "free modulation frequency.",
                    );
                });
                changed |= eg_device_knob(
                    ui,
                    key("chorus-depth"),
                    "depth",
                    &mut chorus.depth,
                    0.0..=1.0,
                    defaults_chorus.depth,
                    percent,
                    "how far the delay times move.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("chorus-delay"),
                    "delay",
                    &mut chorus.delay_ms,
                    2.0..=30.0,
                    defaults_chorus.delay_ms,
                    |v| format!("{v:.1} ms"),
                    "center delay time.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("chorus-spread"),
                    "spread",
                    &mut chorus.spread,
                    0.0..=1.0,
                    defaults_chorus.spread,
                    percent,
                    "phase offset between left and right.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("chorus-feedback"),
                    "feedback",
                    &mut chorus.feedback,
                    -0.75..=0.75,
                    defaults_chorus.feedback,
                    |v| format!("{:+.0}%", v * 100.0),
                    "amount fed back into each channel's delay.",
                );
                changed |= eg_choice_knob(
                    ui,
                    key("chorus-voices"),
                    "voices",
                    &[2, 3, 4],
                    &mut chorus.voices,
                    defaults_chorus.voices,
                    |v| match v {
                        2 => "2",
                        3 => "3",
                        _ => "4",
                    },
                    "number of phase-staggered delay voices.",
                );
                changed |= eg_choice_knob(
                    ui,
                    key("chorus-ensemble"),
                    "ensemble",
                    &[false, true],
                    &mut chorus.ensemble,
                    defaults_chorus.ensemble,
                    |v| if v { "ON" } else { "OFF" },
                    "blend a second modulation harmonic into each voice.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("chorus-wet"),
                    "mix",
                    &mut effect.wet,
                    0.0..=1.0,
                    defaults.wet,
                    percent,
                    "blend between original and delayed audio.",
                );
            });
            paint_fx_stage(ui, stage, effect);
        }
        BuiltinEffectKind::Flanger | BuiltinEffectKind::Phaser | BuiltinEffectKind::AutoPan => {
            changed |= modulation_face::draw(ui, effect);
        }
        BuiltinEffectKind::Bitcrusher => {
            let beat = &mut effect.beat;
            let stage = fx_stage(ui);
            fx_dials(ui, 3, |ui| {
                changed |= eg_device_knob(
                    ui,
                    key("crush-bits"),
                    "bits",
                    &mut beat.bits,
                    1.0..=16.0,
                    d.bits,
                    |v| format!("{v:.1}"),
                    "fewer bits is grittier. 16 is clean. double-click resets.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("crush-ds"),
                    "hold",
                    &mut beat.downsample,
                    1.0..=50.0,
                    d.downsample,
                    |v| format!("{v:.1}x"),
                    "holds each sample this many times for aliasing grit. double-click resets.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("crush-wet"),
                    "wet",
                    &mut effect.wet,
                    0.0..=1.0,
                    defaults.wet,
                    percent,
                    "dry to crushed blend. double-click resets.",
                );
            });
            paint_fx_stage(ui, stage, effect);
        }
        _ => {}
    }
    changed
}

mod modulation_face {
    use super::*;
    use daw_core::{AutoPanMode, EffectParam as P, LfoSync, ModShape};
    use egui::Align2;
    use std::time::Duration;

    pub(in crate::studio) struct Page {
        pub name: &'static str,
        pub params: &'static [u16],
    }

    static FLANGER_PAGES: [Page; 2] = [
        Page {
            name: "sweep",
            params: &[
                P::LfoDepth as u16,
                P::FlangerDelay as u16,
                P::FlangerFeedback as u16,
                P::Wet as u16,
            ],
        },
        Page {
            name: "motion",
            params: &[
                P::LfoSync as u16,
                P::LfoHz as u16,
                P::FlangerThroughZero as u16,
            ],
        },
    ];
    static PHASER_PAGES: [Page; 2] = [
        Page {
            name: "notch",
            params: &[
                P::LfoDepth as u16,
                P::PhaserCentre as u16,
                P::PhaserStages as u16,
                P::PhaserFeedback as u16,
            ],
        },
        Page {
            name: "motion",
            params: &[
                P::LfoSync as u16,
                P::LfoHz as u16,
                P::PhaserStereo as u16,
                P::Wet as u16,
            ],
        },
    ];
    static AUTOPAN_PAGES: [Page; 2] = [
        Page {
            name: "swing",
            params: &[
                P::ModShape as u16,
                P::LfoDepth as u16,
                daw_core::EffectParam::ModPhase as u16,
                P::AutoPanMode as u16,
            ],
        },
        Page {
            name: "clock",
            params: &[P::LfoSync as u16, P::LfoHz as u16],
        },
    ];

    pub(in crate::studio) fn pages(kind: BuiltinEffectKind) -> &'static [Page] {
        match kind {
            BuiltinEffectKind::Flanger => &FLANGER_PAGES,
            BuiltinEffectKind::Phaser => &PHASER_PAGES,
            BuiltinEffectKind::AutoPan => &AUTOPAN_PAGES,
            _ => &FLANGER_PAGES[..0],
        }
    }

    #[derive(Clone, Copy)]
    struct FaceState {
        page: usize,
        last_input: f64,
    }

    pub(in crate::studio) fn draw(ui: &mut egui::Ui, effect: &mut BuiltinEffect) -> bool {
        let now = ui.input(|input| input.time);
        let state_id = egui::Id::new(("mod-face-state", effect.uid));
        let mut state = ui.data_mut(|data| {
            *data.get_temp_mut_or_insert_with(state_id, || FaceState {
                page: 0,
                last_input: now,
            })
        });
        let pages = pages(effect.kind);
        state.page = state.page.min(pages.len().saturating_sub(1));
        let mut page = state.page;
        let mut changed = false;
        let mut interacted = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (index, spec) in pages.iter().enumerate() {
                let label = format!("{} {}", index + 1, spec.name);
                let response =
                    ui.selectable_label(page == index, label)
                        .on_hover_text(if index == 0 {
                            "show the main controls."
                        } else {
                            "show the motion controls."
                        });
                if response.clicked() && page != index {
                    page = index;
                    interacted = true;
                }
                interacted |= response.hovered();
            }
        });
        state.page = page;
        let spec = &pages[page];
        let width = ui.available_width().clamp(120.0, 328.0);
        let (stage, _) = ui.allocate_exact_size(Vec2::new(width, 108.0), Sense::hover());
        let stage_response = ui
            .interact(
                stage,
                ui.id().with(("mod-stage", effect.uid)),
                Sense::hover(),
            )
            .on_hover_text(stage_help(effect.kind, page));
        interacted |= stage_response.hovered();
        let gap = 4.0;
        let count = spec.params.len().max(1);
        let col_w = ((ui.available_width().min(336.0) - gap * (count - 1) as f32) / count as f32)
            .clamp(54.0, 78.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (slot, &param) in spec.params.iter().enumerate() {
                ui.allocate_ui_with_layout(
                    Vec2::new(col_w, 84.0),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        ui.set_width(col_w);
                        let (edit, touch) = param_control(ui, effect, param, slot, col_w);
                        changed |= edit;
                        interacted |= touch;
                    },
                );
            }
        });
        let values = effect.param_values();
        let reduced_motion = ui.ctx().style().animation_time <= 0.0;
        if interacted {
            state.last_input = now;
        }
        let age = (now - state.last_input).max(0.0);
        let idle_active = effect.enabled && !reduced_motion && !interacted && age < 60.0;
        let idle_phase = if idle_active {
            (now * std::f64::consts::TAU / 3.0).sin() as f32
        } else {
            0.0
        };
        paint_stage(
            &ui.painter_at(stage),
            stage,
            effect.kind,
            &values,
            page,
            effect.enabled,
            idle_active,
            idle_phase,
        );
        if idle_active {
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
        ui.data_mut(|data| data.insert_temp(state_id, state));
        changed
    }

    fn pid(param: P) -> u16 {
        param as u16
    }

    fn value(values: &[f32], param: P) -> f32 {
        values[usize::from(pid(param))]
    }

    fn normal(kind: BuiltinEffectKind, values: &[f32], param: P) -> f32 {
        let info = daw_core::params::effect_param_info(kind, pid(param))
            .expect("modulation parameter metadata");
        info.normalize(value(values, param))
    }

    fn param_label(param: u16) -> &'static str {
        if param == pid(P::LfoDepth) {
            "depth"
        } else if param == pid(P::LfoSync) {
            "sync"
        } else if param == pid(P::LfoHz) {
            "rate"
        } else if param == pid(P::Wet) {
            "mix"
        } else if param == pid(P::FlangerDelay) {
            "delay"
        } else if param == pid(P::FlangerFeedback) || param == pid(P::PhaserFeedback) {
            "feedback"
        } else if param == pid(P::FlangerThroughZero) {
            "through zero"
        } else if param == pid(P::PhaserCentre) {
            "centre"
        } else if param == pid(P::PhaserStages) {
            "stages"
        } else if param == pid(P::PhaserStereo) {
            "stereo"
        } else if param == pid(P::ModShape) {
            "shape"
        } else if param == pid(P::ModPhase) {
            "phase"
        } else if param == pid(P::AutoPanMode) {
            "mode"
        } else {
            "control"
        }
    }

    fn param_help(kind: BuiltinEffectKind, param: u16) -> &'static str {
        if param == pid(P::LfoSync) {
            "grid the sweep follows"
        } else if param == pid(P::LfoHz) {
            "sweep speed when free"
        } else if param == pid(P::LfoDepth) {
            match kind {
                BuiltinEffectKind::AutoPan => "how far the beam tilts",
                BuiltinEffectKind::Phaser => "span of the notch sweep",
                _ => "span of the comb sweep",
            }
        } else if param == pid(P::Wet) {
            "dry and wet blend"
        } else if param == pid(P::FlangerDelay) {
            "spacing of the comb teeth"
        } else if param == pid(P::FlangerFeedback) {
            "echoes behind the comb"
        } else if param == pid(P::FlangerThroughZero) {
            "sweep crosses the dry line; adds 5.05 ms latency"
        } else if param == pid(P::PhaserCentre) {
            "middle of the notch band"
        } else if param == pid(P::PhaserStages) {
            "all-pass posts on the track"
        } else if param == pid(P::PhaserFeedback) {
            "sharpness of each notch"
        } else if param == pid(P::PhaserStereo) {
            "left and right offset"
        } else if param == pid(P::ModShape) {
            "waveform of the swing"
        } else if param == pid(P::ModPhase) {
            "where the swing starts"
        } else if param == pid(P::AutoPanMode) {
            "pan balances sides, tremolo pulses level"
        } else {
            ""
        }
    }

    fn color_name(slot: usize) -> &'static str {
        ["cobalt", "amber", "bone", "ember"][slot % 4]
    }

    fn sync_label(sync: LfoSync) -> &'static str {
        match sync {
            LfoSync::Free => "free",
            LfoSync::L16 => "1/16",
            LfoSync::L8 => "1/8",
            LfoSync::L4 => "1/4",
            LfoSync::L2 => "1/2",
            LfoSync::Bar => "1 bar",
            LfoSync::Bars2 => "2 bars",
            LfoSync::Bars4 => "4 bars",
        }
    }

    fn shape_label(shape: ModShape) -> &'static str {
        match shape {
            ModShape::Sine => "sine",
            ModShape::Triangle => "tri",
            ModShape::Square => "square",
            ModShape::Saw => "saw",
        }
    }

    fn mode_label(mode: AutoPanMode) -> &'static str {
        match mode {
            AutoPanMode::Tremolo => "tremolo",
            AutoPanMode::Pan => "pan",
        }
    }

    fn format_param(param: u16, info: daw_core::params::EffectParamInfo, raw: f32) -> String {
        if param == pid(P::LfoSync) {
            sync_label(daw_core::choice_at(&LfoSync::ALL, raw)).to_owned()
        } else if param == pid(P::FlangerThroughZero) {
            if raw >= 0.5 { "on" } else { "off" }.to_owned()
        } else if param == pid(P::Wet) || param == pid(P::LfoDepth) {
            format!("{:.0}%", raw * 100.0)
        } else if param == pid(P::FlangerFeedback) || param == pid(P::PhaserFeedback) {
            format!("{:+.0}%", raw * 100.0)
        } else if param == pid(P::FlangerDelay) {
            format!("{raw:.2} ms")
        } else if param == pid(P::LfoHz) {
            if raw >= 10.0 {
                format!("{raw:.1} Hz")
            } else {
                format!("{raw:.2} Hz")
            }
        } else if param == pid(P::PhaserCentre) {
            if raw >= 1000.0 {
                format!("{:.2} kHz", raw / 1000.0)
            } else {
                format!("{raw:.0} Hz")
            }
        } else if param == pid(P::PhaserStages) {
            format!("{:.0}", raw.round())
        } else if param == pid(P::PhaserStereo) || param == pid(P::ModPhase) {
            format!("{raw:.0}°")
        } else if param == pid(P::ModShape) {
            shape_label(daw_core::choice_at(&ModShape::ALL, raw)).to_owned()
        } else if param == pid(P::AutoPanMode) {
            mode_label(daw_core::choice_at(&AutoPanMode::ALL, raw)).to_owned()
        } else {
            format!("{:.0}", info.denormalize(info.normalize(raw)) * 100.0)
        }
    }

    #[derive(Clone, Copy)]
    struct SteppedState {
        accum: f32,
        last_raw: f32,
        was_dragging: bool,
    }

    fn stepped_knob(
        ui: &mut egui::Ui,
        effect: &mut BuiltinEffect,
        param: u16,
        info: daw_core::params::EffectParamInfo,
        color: Color32,
    ) -> (egui::Response, bool, bool) {
        let values = effect.param_values();
        let raw = values[usize::from(param)];
        let quantized = info.normalize(raw);
        let state_id = egui::Id::new(("mod-stepped-state", effect.uid, param));
        let mut state = ui.data_mut(|data| {
            *data.get_temp_mut_or_insert_with(state_id, || SteppedState {
                accum: quantized,
                last_raw: raw,
                was_dragging: false,
            })
        });
        if (state.last_raw - raw).abs() > f32::EPSILON && !state.was_dragging {
            state.accum = quantized;
            state.last_raw = raw;
        }
        // Feed the continuous accumulator into the knob so its own clamping
        // cannot turn reversed wheel/drag movement into lost signed deltas at a
        // quantized endpoint. The knob still paints the continuous position.
        let before = state.accum.clamp(0.0, 1.0);
        let mut shown = before;
        let response = ui
            .push_id(("mod-knob", effect.uid, param), |ui| {
                eg_knob_wired(ui, &mut shown, 34.0, false, color)
            })
            .inner;
        let delta = shown - before;
        let touch = response.hovered()
            || response.dragged()
            || response.changed()
            || response.double_clicked()
            || response.clicked();
        let mut changed = false;
        let was_dragging = state.was_dragging;
        let dragging = response.dragged();
        if response.double_clicked() {
            changed = effect.set_param_value(param, info.default);
            state.accum = info.normalize(info.default);
            state.last_raw = info.default;
            if changed {
                state.last_raw = effect.param_values()[usize::from(param)];
            }
        } else {
            if delta != 0.0 && delta.is_finite() {
                let mut next_accum = (before + delta).clamp(0.0, 1.0);
                let next_raw = info.denormalize(next_accum);
                if (next_raw - raw).abs() > f32::EPSILON {
                    changed = effect.set_param_value(param, next_raw);
                    if changed {
                        let committed = effect.param_values()[usize::from(param)];
                        state.last_raw = committed;
                        if committed <= info.min + f32::EPSILON
                            || committed >= info.max - f32::EPSILON
                        {
                            next_accum = info.normalize(committed);
                        }
                    }
                }
                state.accum = next_accum;
            }
            let current = effect.param_values()[usize::from(param)];
            if (was_dragging && !dragging) || (!response.hovered() && !dragging) {
                state.accum = info.normalize(current);
            }
            if changed {
                state.last_raw = effect.param_values()[usize::from(param)];
            }
        }
        state.was_dragging = dragging;
        ui.data_mut(|data| data.insert_temp(state_id, state));
        (response, changed, touch)
    }

    fn param_control(
        ui: &mut egui::Ui,
        effect: &mut BuiltinEffect,
        param: u16,
        slot: usize,
        width: f32,
    ) -> (bool, bool) {
        let kind = effect.kind;
        let info =
            daw_core::params::effect_param_info(kind, param).expect("modulation control metadata");
        let values = effect.param_values();
        let raw = values[usize::from(param)];
        let color = if effect.enabled {
            eg_control_color(slot)
        } else {
            EG_SMOKE
        };
        let label = param_label(param);
        let help = param_help(kind, param);
        let mut changed = false;
        let mut interacted = false;
        if info.unit == daw_core::params::ParamUnit::Boolean && info.min == 0.0 && info.max == 1.0 {
            let on = raw >= 0.5;
            let (response, touch) = colored_toggle(
                ui,
                ("mod-toggle", effect.uid, param),
                label,
                on,
                color,
                width,
            );
            interacted |= touch;
            if response.clicked() {
                changed = effect.set_param_value(param, if on { 0.0 } else { 1.0 });
            }
            let current = effect.param_values()[usize::from(param)];
            let readout = format_param(param, info, current);
            response.on_hover_text(format!("{label} · {readout} · {help}"));
            ui.label(
                egui::RichText::new(readout)
                    .font(eg_mono(10.0))
                    .color(if effect.enabled { color } else { EG_SMOKE }),
            );
            ui.label(egui::RichText::new(label).font(eg_mono(8.5)).color(EG_ASH));
            return (changed, interacted);
        }
        let response = if info.taper == daw_core::params::ParamTaper::Stepped {
            let (response, edit, touch) = stepped_knob(ui, effect, param, info, color);
            changed |= edit;
            interacted |= touch;
            response
        } else {
            let mut normalized = info.normalize(raw);
            let response = ui
                .push_id(("mod-knob", effect.uid, param), |ui| {
                    if info.min < 0.0 && info.max > 0.0 {
                        eg_knob_bipolar(ui, &mut normalized, 34.0, color)
                    } else {
                        eg_knob_wired(ui, &mut normalized, 34.0, false, color)
                    }
                })
                .inner;
            let touch = response.hovered()
                || response.dragged()
                || response.changed()
                || response.double_clicked()
                || response.clicked();
            interacted |= touch;
            if response.double_clicked() {
                changed = effect.set_param_value(param, info.default);
            } else if response.changed() {
                let next = info.denormalize(normalized);
                changed = effect.set_param_value(param, next);
            }
            response
        };
        let current = effect.param_values()[usize::from(param)];
        let readout = format_param(param, info, current);
        response.on_hover_text(format!("{label} · {readout} · {help}"));
        ui.label(
            egui::RichText::new(readout)
                .font(eg_mono(10.0))
                .color(if effect.enabled { color } else { EG_SMOKE }),
        );
        ui.label(egui::RichText::new(label).font(eg_mono(8.5)).color(EG_ASH));
        (changed, interacted)
    }

    fn colored_toggle(
        ui: &mut egui::Ui,
        id_salt: impl std::hash::Hash,
        label: &str,
        on: bool,
        color: Color32,
        width: f32,
    ) -> (egui::Response, bool) {
        ui.push_id(id_salt, |ui| {
            let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 40.0), Sense::click());
            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
            let hovered = response.hovered();
            let key = Rect::from_center_size(rect.center(), Vec2::new(width.min(68.0), 24.0));
            let painter = ui.painter_at(rect);
            let stroke = if on || hovered { color } else { EG_LINE2 };
            painter.rect_filled(
                key,
                0.0,
                if on {
                    color.gamma_multiply(0.22)
                } else {
                    EG_CARBON
                },
            );
            painter.rect_stroke(
                key,
                0.0,
                Stroke::new(1.0_f32, stroke),
                egui::StrokeKind::Inside,
            );
            painter.circle_filled(
                Pos2::new(key.left() + 8.0, key.center().y),
                2.5,
                if on { color } else { EG_SMOKE },
            );
            painter.text(
                Pos2::new(key.center().x + 4.0, key.center().y),
                Align2::CENTER_CENTER,
                label,
                eg_mono(8.5),
                if on || hovered { EG_BONE } else { EG_ASH },
            );
            let touch =
                response.hovered() || response.clicked() || response.is_pointer_button_down_on();
            (response, touch)
        })
        .inner
    }

    fn stage_help(kind: BuiltinEffectKind, page: usize) -> String {
        let spec = &pages(kind)[page];
        let mut text = String::new();
        for slot in 0..4 {
            if let Some(&param) = spec.params.get(slot) {
                text.push_str(&format!(
                    "{}: {} - {}\n",
                    color_name(slot),
                    param_label(param),
                    param_help(kind, param)
                ));
            } else {
                text.push_str(&format!("{}: unused on this page\n", color_name(slot)));
            }
        }
        text.push_str("idle: one glint, 3 s clock; stops after 60 s without input, when bypassed or with reduced motion.");
        text
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::studio) fn paint_stage(
        painter: &egui::Painter,
        rect: Rect,
        kind: BuiltinEffectKind,
        values: &[f32],
        page: usize,
        enabled: bool,
        idle_active: bool,
        idle_phase: f32,
    ) {
        painter.rect_filled(rect, 0.0, EG_VOID);
        painter.rect_stroke(
            rect,
            0.0,
            Stroke::new(1.0_f32, EG_LINE),
            egui::StrokeKind::Inside,
        );
        let spec = &pages(kind)[page];
        let inner = rect.shrink2(Vec2::new(6.0, 6.0));
        let count = spec.params.len().max(1);
        let zone_w = inner.width() / count as f32;
        for (slot, &param) in spec.params.iter().enumerate() {
            let zone = Rect::from_min_size(
                Pos2::new(inner.left() + slot as f32 * zone_w, inner.top()),
                Vec2::new(zone_w, inner.height()),
            );
            if slot > 0 {
                painter.line_segment(
                    [
                        Pos2::new(zone.left().round(), inner.top() + 4.0),
                        Pos2::new(zone.left().round(), inner.bottom() - 4.0),
                    ],
                    Stroke::new(1.0_f32, EG_LINE),
                );
            }
            let color = if enabled {
                eg_control_color(slot)
            } else {
                EG_SMOKE
            };
            match kind {
                BuiltinEffectKind::Flanger => {
                    paint_flanger_actor(painter, zone, kind, param, values, color)
                }
                BuiltinEffectKind::Phaser => {
                    paint_phaser_actor(painter, zone, kind, param, values, color)
                }
                BuiltinEffectKind::AutoPan => {
                    paint_autopan_actor(painter, zone, kind, param, values, color)
                }
                _ => {}
            }
        }
        let glint = Pos2::new(rect.right() - 9.0, rect.top() + 9.0 + idle_phase * 2.0);
        painter.circle_filled(glint, 1.5, if enabled { EG_ASH } else { EG_SMOKE });
        if !idle_active {
            painter.text(
                rect.right_bottom() + Vec2::new(-6.0, -5.0),
                Align2::RIGHT_BOTTOM,
                if enabled { "■ still" } else { "bypassed" },
                eg_mono(8.0),
                EG_SMOKE,
            );
        }
    }

    fn paint_flanger_actor(
        painter: &egui::Painter,
        zone: Rect,
        kind: BuiltinEffectKind,
        param: u16,
        values: &[f32],
        color: Color32,
    ) {
        if param == pid(P::LfoDepth) {
            let cy = zone.center().y;
            let x0 = zone.left() + 5.0;
            let x1 = zone.right() - 5.0;
            painter.line_segment(
                [Pos2::new(x0, cy), Pos2::new(x1, cy)],
                Stroke::new(1.0_f32, EG_LINE),
            );
            let amp = normal(kind, values, P::LfoDepth) * zone.height() * 0.22;
            let points: Vec<Pos2> = (0..=28)
                .map(|i| {
                    let f = i as f32 / 28.0;
                    Pos2::new(
                        x0 + f * (x1 - x0),
                        cy - (f * std::f32::consts::TAU * 1.5).sin() * amp,
                    )
                })
                .collect();
            painter.add(egui::Shape::line(points, Stroke::new(2.0_f32, color)));
        } else if param == pid(P::FlangerDelay) {
            let cy = zone.center().y;
            let x0 = zone.left() + 5.0;
            let x1 = zone.right() - 5.0;
            let spacing = 6.0 + normal(kind, values, P::FlangerDelay) * 12.0;
            let count = (((x1 - x0) / spacing).floor() as usize + 1).clamp(2, 10);
            let span = spacing * (count - 1) as f32;
            let start = zone.center().x - span * 0.5;
            painter.line_segment(
                [Pos2::new(x0, cy), Pos2::new(x1, cy)],
                Stroke::new(1.5_f32, color),
            );
            for i in 0..count {
                let x = (start + i as f32 * spacing).round();
                painter.line_segment(
                    [Pos2::new(x, cy - 18.0), Pos2::new(x, cy + 18.0)],
                    Stroke::new(2.0_f32, color),
                );
            }
        } else if param == pid(P::FlangerFeedback) {
            let cy = zone.center().y;
            let feedback = value(values, P::FlangerFeedback);
            let magnitude = (feedback / 0.95).abs().clamp(0.0, 1.0);
            let count = 1 + (magnitude * 4.0).round() as usize;
            let direction = if feedback >= 0.0 { -1.0 } else { 1.0 };
            let cx = zone.left() + 8.0;
            let max_r = (zone.width() - 16.0).min(36.0);
            painter.circle_filled(Pos2::new(cx, cy), 2.0, color);
            for i in 0..count {
                let radius = 6.0
                    + if count > 1 {
                        i as f32 * (max_r - 6.0) / (count - 1) as f32
                    } else {
                        0.0
                    };
                let points: Vec<Pos2> = (0..=12)
                    .map(|k| {
                        let angle = (-1.22 + 2.44 * k as f32 / 12.0).to_radians();
                        Pos2::new(
                            cx + angle.cos() * radius,
                            cy + direction * angle.sin() * radius * 0.8,
                        )
                    })
                    .collect();
                painter.add(egui::Shape::line(points, Stroke::new(1.5_f32, color)));
            }
        } else if param == pid(P::Wet) {
            paint_wet_actor(painter, zone, kind, values, color);
        } else if param == pid(P::LfoSync) {
            paint_sync_actor(painter, zone, values, color);
        } else if param == pid(P::LfoHz) {
            paint_rate_actor(painter, zone, kind, values, color);
        } else if param == pid(P::FlangerThroughZero) {
            let cy = zone.center().y;
            let x0 = zone.left() + 6.0;
            let x1 = zone.right() - 6.0;
            let on = value(values, P::FlangerThroughZero) >= 0.5;
            if on {
                let points: Vec<Pos2> = (0..=24)
                    .map(|i| {
                        let f = i as f32 / 24.0;
                        Pos2::new(
                            x0 + f * (x1 - x0),
                            cy - (f * std::f32::consts::TAU).sin() * 15.0,
                        )
                    })
                    .collect();
                painter.add(egui::Shape::line(points, Stroke::new(2.0_f32, color)));
                painter.line_segment(
                    [Pos2::new(x0, cy), Pos2::new(x1, cy)],
                    Stroke::new(1.5_f32, color),
                );
                painter.circle_filled(zone.center(), 2.5, color);
            } else {
                let dry = zone.top() + 18.0;
                painter.line_segment(
                    [Pos2::new(x0, dry), Pos2::new(x1, dry)],
                    Stroke::new(1.0_f32, color),
                );
                let points: Vec<Pos2> = (0..=16)
                    .map(|i| {
                        let f = i as f32 / 16.0;
                        Pos2::new(
                            x0 + f * (x1 - x0),
                            zone.bottom() - 18.0 - (f * std::f32::consts::TAU).sin() * 6.0,
                        )
                    })
                    .collect();
                painter.add(egui::Shape::line(points, Stroke::new(2.0_f32, color)));
            }
        }
    }

    fn paint_phaser_actor(
        painter: &egui::Painter,
        zone: Rect,
        kind: BuiltinEffectKind,
        param: u16,
        values: &[f32],
        color: Color32,
    ) {
        if param == pid(P::LfoDepth) {
            let cy = zone.center().y;
            let x0 = zone.left() + 5.0;
            let x1 = zone.right() - 5.0;
            painter.line_segment(
                [Pos2::new(x0, cy), Pos2::new(x1, cy)],
                Stroke::new(1.0_f32, EG_LINE),
            );
            let amp = normal(kind, values, P::LfoDepth) * zone.height() * 0.22;
            let points: Vec<Pos2> = (0..=28)
                .map(|i| {
                    let f = i as f32 / 28.0;
                    Pos2::new(
                        x0 + f * (x1 - x0),
                        cy - (f * std::f32::consts::TAU * 2.0).sin() * amp,
                    )
                })
                .collect();
            painter.add(egui::Shape::line(points, Stroke::new(2.0_f32, color)));
        } else if param == pid(P::PhaserCentre) {
            let cy = zone.center().y;
            let x0 = zone.left() + 7.0;
            let x1 = zone.right() - 7.0;
            painter.line_segment(
                [Pos2::new(x0, cy), Pos2::new(x1, cy)],
                Stroke::new(1.0_f32, EG_LINE),
            );
            for i in 0..=4 {
                let x = x0 + (x1 - x0) * i as f32 / 4.0;
                painter.line_segment(
                    [Pos2::new(x, cy - 3.0), Pos2::new(x, cy + 3.0)],
                    Stroke::new(1.0_f32, EG_LINE2),
                );
            }
            let cx = x0 + (x1 - x0) * normal(kind, values, P::PhaserCentre);
            let notch = vec![
                Pos2::new(cx - 8.0, cy - 18.0),
                Pos2::new(cx, cy + 8.0),
                Pos2::new(cx + 8.0, cy - 18.0),
            ];
            painter.add(egui::Shape::line(notch, Stroke::new(2.0_f32, color)));
        } else if param == pid(P::PhaserStages) {
            let stages = (value(values, P::PhaserStages).round() as usize).clamp(2, 12);
            let cy = zone.center().y;
            let x0 = zone.left() + 6.0;
            let x1 = zone.right() - 6.0;
            painter.line_segment(
                [Pos2::new(x0, cy + 12.0), Pos2::new(x1, cy + 12.0)],
                Stroke::new(1.0_f32, EG_LINE),
            );
            for i in 0..stages {
                let x = x0 + (x1 - x0) * i as f32 / (stages - 1) as f32;
                let height = if i % 2 == 0 { 18.0 } else { 10.0 };
                let y = cy + 12.0 - height;
                painter.line_segment(
                    [Pos2::new(x, cy + 12.0), Pos2::new(x, y)],
                    Stroke::new(2.0_f32, color),
                );
                painter.circle_filled(Pos2::new(x, y), 1.8, color);
            }
        } else if param == pid(P::PhaserFeedback) {
            let cy = zone.center().y;
            let feedback = value(values, P::PhaserFeedback);
            let magnitude = (feedback / 0.95).abs().clamp(0.0, 1.0);
            let direction = if feedback >= 0.0 { -1.0 } else { 1.0 };
            let x0 = zone.left() + 8.0;
            let x1 = zone.right() - 8.0;
            painter.line_segment(
                [Pos2::new(x0, cy), Pos2::new(x1, cy)],
                Stroke::new(1.0_f32, EG_LINE),
            );
            for (fraction, scale) in [(0.25_f32, 1.0_f32), (0.75_f32, 0.72_f32)] {
                let cx = x0 + (x1 - x0) * fraction;
                let height = 6.0 + magnitude * 20.0 * scale;
                let notch = vec![
                    Pos2::new(cx - 8.0, cy),
                    Pos2::new(cx, cy + direction * height),
                    Pos2::new(cx + 8.0, cy),
                ];
                painter.add(egui::Shape::line(notch, Stroke::new(2.0_f32, color)));
            }
        } else if param == pid(P::PhaserStereo) {
            let cy = zone.center().y;
            let x0 = zone.left() + 7.0;
            let x1 = zone.right() - 7.0;
            let offset = normal(kind, values, P::PhaserStereo) * 0.5;
            for channel in 0..2 {
                let phase = if channel == 0 { 0.0 } else { offset };
                let points: Vec<Pos2> = (0..=24)
                    .map(|i| {
                        let f = i as f32 / 24.0;
                        Pos2::new(
                            x0 + f * (x1 - x0),
                            cy - (f * std::f32::consts::TAU + phase * std::f32::consts::TAU).sin()
                                * zone.height()
                                * 0.18,
                        )
                    })
                    .collect();
                painter.add(egui::Shape::line(
                    points,
                    Stroke::new(if channel == 0 { 2.0_f32 } else { 1.5_f32 }, color),
                ));
            }
        } else if param == pid(P::Wet) {
            paint_wet_actor(painter, zone, kind, values, color);
        } else if param == pid(P::LfoSync) {
            paint_sync_actor(painter, zone, values, color);
        } else if param == pid(P::LfoHz) {
            paint_rate_actor(painter, zone, kind, values, color);
        }
    }

    fn paint_autopan_actor(
        painter: &egui::Painter,
        zone: Rect,
        kind: BuiltinEffectKind,
        param: u16,
        values: &[f32],
        color: Color32,
    ) {
        if param == pid(P::ModShape) {
            let cy = zone.center().y;
            let x0 = zone.left() + 7.0;
            let x1 = zone.right() - 7.0;
            painter.line_segment(
                [Pos2::new(x0, cy), Pos2::new(x1, cy)],
                Stroke::new(1.0_f32, EG_LINE),
            );
            let shape = daw_core::choice_at(&ModShape::ALL, value(values, P::ModShape));
            let points: Vec<Pos2> = (0..=40)
                .map(|i| {
                    let f = i as f32 / 40.0;
                    let wave = match shape {
                        ModShape::Sine => (f * std::f32::consts::TAU).sin(),
                        ModShape::Triangle => {
                            if f < 0.25 {
                                4.0 * f
                            } else if f < 0.75 {
                                2.0 - 4.0 * f
                            } else {
                                4.0 * f - 4.0
                            }
                        }
                        ModShape::Square => {
                            if f < 0.5 {
                                1.0
                            } else {
                                -1.0
                            }
                        }
                        ModShape::Saw => 2.0 * (f + 0.5).fract() - 1.0,
                    };
                    Pos2::new(x0 + f * (x1 - x0), cy - wave * zone.height() * 0.2)
                })
                .collect();
            painter.add(egui::Shape::line(points, Stroke::new(2.0_f32, color)));
        } else if param == pid(P::LfoDepth) {
            let depth = normal(kind, values, P::LfoDepth);
            let tilt = depth * 0.7;
            let half = ((zone.width() - 20.0) * 0.42).min(28.0);
            let center = Pos2::new(zone.center().x, zone.center().y - 2.0);
            let direction = Vec2::new(tilt.cos(), tilt.sin());
            let left = center - direction * half;
            let right = center + direction * half;
            painter.line_segment([left, right], Stroke::new(2.0_f32, color));
            painter.circle_filled(center, 3.0, color);
            painter.circle_filled(left, 2.0, color);
            painter.circle_filled(right, 2.0, color);
            painter.line_segment(
                [
                    Pos2::new(center.x - 8.0, center.y + 16.0),
                    Pos2::new(center.x + 8.0, center.y + 16.0),
                ],
                Stroke::new(1.0_f32, EG_LINE),
            );
        } else if param == pid(P::ModPhase) {
            let phase = normal(kind, values, P::ModPhase);
            let center = Pos2::new(zone.center().x, zone.center().y);
            let radius = (zone.width() * 0.24).clamp(10.0, 18.0);
            painter.circle_stroke(center, radius, Stroke::new(1.0_f32, EG_LINE2));
            let angle = phase * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
            let direction = Vec2::new(angle.cos(), angle.sin());
            painter.line_segment(
                [center, center + direction * (radius - 2.0)],
                Stroke::new(2.0_f32, color),
            );
            painter.circle_filled(center + direction * (radius - 2.0), 2.4, color);
            painter.circle_filled(center, 2.0, color);
        } else if param == pid(P::AutoPanMode) {
            let mode = daw_core::choice_at(&AutoPanMode::ALL, value(values, P::AutoPanMode));
            let cy = zone.center().y;
            let cx = zone.center().x;
            if mode == AutoPanMode::Pan {
                let x0 = zone.left() + 13.0;
                let x1 = zone.right() - 13.0;
                painter.line_segment(
                    [Pos2::new(x0, cy), Pos2::new(x1, cy)],
                    Stroke::new(1.0_f32, color),
                );
                painter.line_segment(
                    [Pos2::new(x0, cy - 12.0), Pos2::new(x0, cy + 12.0)],
                    Stroke::new(2.0_f32, color),
                );
                painter.line_segment(
                    [Pos2::new(x1, cy - 12.0), Pos2::new(x1, cy + 12.0)],
                    Stroke::new(2.0_f32, color),
                );
                painter.circle_filled(Pos2::new(cx, cy), 3.5, color);
                for (x, dir) in [(zone.left() + 6.0, -1.0_f32), (zone.right() - 6.0, 1.0_f32)] {
                    painter.line_segment(
                        [Pos2::new(x, cy), Pos2::new(x + dir * 5.0, cy - 4.0)],
                        Stroke::new(1.5_f32, color),
                    );
                    painter.line_segment(
                        [Pos2::new(x, cy), Pos2::new(x + dir * 5.0, cy + 4.0)],
                        Stroke::new(1.5_f32, color),
                    );
                }
            } else {
                let heights = [8.0_f32, 16.0, 24.0, 16.0, 8.0];
                let x0 = zone.left() + 9.0;
                let x1 = zone.right() - 9.0;
                for (i, height) in heights.into_iter().enumerate() {
                    let x = x0 + (x1 - x0) * i as f32 / (heights.len() - 1) as f32;
                    let y = cy + 12.0 - height;
                    painter.line_segment(
                        [Pos2::new(x, cy + 12.0), Pos2::new(x, y)],
                        Stroke::new(2.0_f32, color),
                    );
                    painter.circle_filled(Pos2::new(x, y), 1.8, color);
                }
                painter.line_segment(
                    [Pos2::new(x0, cy + 12.0), Pos2::new(x1, cy + 12.0)],
                    Stroke::new(1.0_f32, EG_LINE2),
                );
            }
        } else if param == pid(P::LfoSync) {
            paint_sync_actor(painter, zone, values, color);
        } else if param == pid(P::LfoHz) {
            paint_rate_actor(painter, zone, kind, values, color);
        }
    }

    fn paint_sync_actor(painter: &egui::Painter, zone: Rect, values: &[f32], color: Color32) {
        let sync = daw_core::choice_at(&LfoSync::ALL, value(values, P::LfoSync));
        let cy = zone.center().y;
        let x0 = zone.left() + 8.1;
        let x1 = zone.right() - 8.1;
        if sync == LfoSync::Free {
            for row in [cy - 6.0, cy + 6.0] {
                let points: Vec<Pos2> = (0..=16)
                    .map(|i| {
                        let f = i as f32 / 16.0;
                        Pos2::new(
                            x0 + f * (x1 - x0),
                            row + (f * std::f32::consts::TAU * 1.5).sin() * 3.0,
                        )
                    })
                    .collect();
                painter.add(egui::Shape::line(points, Stroke::new(2.0_f32, color)));
            }
            return;
        }
        let bars = match sync {
            LfoSync::Bar => 1,
            LfoSync::Bars2 => 2,
            LfoSync::Bars4 => 4,
            _ => 0,
        };
        if bars > 0 {
            let width = (x1 - x0) / bars as f32;
            for bar in 0..bars {
                let bx = x0 + bar as f32 * width;
                let rect = Rect::from_min_max(
                    Pos2::new(bx + 1.0, cy - 18.0),
                    Pos2::new(bx + width - 1.0, cy + 18.0),
                );
                painter.rect_stroke(
                    rect,
                    0.0,
                    Stroke::new(1.5_f32, color),
                    egui::StrokeKind::Inside,
                );
                for split in 1..4 {
                    let x = bx + width * split as f32 / 4.0;
                    painter.line_segment(
                        [Pos2::new(x, cy - 10.0), Pos2::new(x, cy + 10.0)],
                        Stroke::new(1.0_f32, color),
                    );
                }
            }
        } else {
            let ticks = match sync {
                LfoSync::L16 => 16,
                LfoSync::L8 => 8,
                LfoSync::L4 => 4,
                LfoSync::L2 => 2,
                _ => 1,
            };
            painter.line_segment(
                [Pos2::new(x0, cy), Pos2::new(x1, cy)],
                Stroke::new(1.0_f32, color),
            );
            for i in 0..ticks {
                let x = if ticks == 1 {
                    zone.center().x
                } else {
                    x0 + (x1 - x0) * i as f32 / (ticks - 1) as f32
                };
                let half = if i % 2 == 0 { 18.0 } else { 11.0 };
                painter.line_segment(
                    [Pos2::new(x, cy - half), Pos2::new(x, cy + half)],
                    Stroke::new(2.0_f32, color),
                );
            }
        }
    }

    fn paint_rate_actor(
        painter: &egui::Painter,
        zone: Rect,
        kind: BuiltinEffectKind,
        values: &[f32],
        color: Color32,
    ) {
        let center = Pos2::new(zone.center().x, zone.center().y);
        let radius = (zone.width() * 0.26).clamp(12.0, 20.0);
        painter.circle_stroke(center, radius, Stroke::new(1.0_f32, EG_LINE2));
        let normalized = normal(kind, values, P::LfoHz);
        let angle = (-225.0_f32 + 270.0 * normalized).to_radians();
        let direction = Vec2::new(angle.cos(), angle.sin());
        painter.line_segment(
            [center, center + direction * (radius - 3.0)],
            Stroke::new(2.0_f32, color),
        );
        painter.circle_filled(center, 3.0, color);
        for fraction in [0.0_f32, 0.5, 1.0] {
            let a = (-225.0_f32 + 270.0 * fraction).to_radians();
            let p = center + Vec2::new(a.cos(), a.sin()) * radius;
            painter.circle_filled(p, 1.2, color);
        }
    }

    fn paint_wet_actor(
        painter: &egui::Painter,
        zone: Rect,
        kind: BuiltinEffectKind,
        values: &[f32],
        color: Color32,
    ) {
        let wet = normal(kind, values, P::Wet);
        let x0 = zone.left() + 8.0;
        let x1 = zone.right() - 8.0;
        let rows = 5;
        for row in 0..rows {
            let y = zone.top() + 18.0 + (zone.height() - 36.0) * row as f32 / (rows - 1) as f32;
            painter.line_segment(
                [Pos2::new(x0, y), Pos2::new(x1, y)],
                Stroke::new(1.0_f32, EG_LINE),
            );
            if wet > 0.02 {
                painter.line_segment(
                    [Pos2::new(x0, y), Pos2::new(x0 + (x1 - x0) * wet, y)],
                    Stroke::new(2.0_f32, color),
                );
            }
        }
        let split = x0 + (x1 - x0) * wet;
        painter.line_segment(
            [
                Pos2::new(split, zone.top() + 12.0),
                Pos2::new(split, zone.bottom() - 12.0),
            ],
            Stroke::new(1.5_f32, color),
        );
    }
}

#[cfg(test)]
#[path = "studio_beat_fx_panel_tests.rs"]
mod beat_fx_panel_tests;
