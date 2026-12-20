// SPDX-License-Identifier: GPL-3.0-or-later
// Beat effects pack (marathon 06): CHANNEL panels for DELAY, FILTER,
// SATURATOR, LIMITER and BITCRUSH. Ember/Grid widgets only (eg_knob via the
// device knob helpers, eg_key toggles, the LCD backdrop and the COMP's
// gain-reduction VU). Every knob writes the project; `effect_chain_edited`
// sends it to the live parameter bank without a rebuild.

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
                    response.help(&label.to_uppercase(), format!("{} · {hover}", format(*value)));
                } else {
                    response.on_hover_text(hover);
                }
                ui.label(
                    egui::RichText::new(format(*value))
                        .font(eg_mono(9.5))
                        .color(EG_BONE),
                );
                ui.label(egui::RichText::new(label).font(eg_mono(8.5)).color(EG_ASH));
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
fn draw_utility(ui: &mut egui::Ui, effect: &mut BuiltinEffect, track_id: u64, index: usize) -> bool {
    use daw_core::UtilityPhase;
    let defaults = BuiltinEffect::new(effect.kind);
    let d = &defaults.utility;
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
        changed |= eg_device_knob(ui, key("util-gain"), "GAIN", &mut params.gain_db,
            -60.0..=24.0, d.gain_db, gain_text,
            "channel gain. the bottom is silence. double-click resets.");
        changed |= eg_device_knob(ui, key("util-pan"), "PAN", &mut params.pan,
            -1.0..=1.0, d.pan,
            |pan| if pan.abs() < 0.02 { "C".to_owned() }
                else if pan < 0.0 { format!("L{:.0}", -pan * 100.0) }
                else { format!("R{:.0}", pan * 100.0) },
            "balance between left and right. double-click centres.");
        changed |= eg_device_knob(ui, key("util-width"), "WIDTH", &mut params.width,
            0.0..=2.0, d.width,
            |width| format!("{:.0}%", width * 100.0),
            "stereo width: 0 % sums to mono, 100 % is unchanged, 200 % widens.");
        changed |= eg_device_knob(ui, key("util-bass"), "BASS MONO", &mut params.bass_mono_hz,
            0.0..=500.0, d.bass_mono_hz,
            |hz| if hz <= 1.0 { "OFF".to_owned() } else { format!("{hz:.0} Hz") },
            "folds everything below this frequency to mono. the bottom is off.");
        let snapped = daw_core::utility::bass_cutoff_from_hz(params.bass_mono_hz);
        if snapped != params.bass_mono_hz {
            params.bass_mono_hz = snapped;
            changed = true;
        }
    });
    ui.horizontal(|ui| {
        changed |= eg_flag_key(ui, key("util-mono"), "MONO", &mut params.mono,
            "MONO", "fold the whole channel to mono.");
        changed |= eg_flag_key(ui, key("util-swap"), "SWAP L/R", &mut params.swap,
            "SWAP", "exchange the left and right channels.");
        changed |= eg_flag_key(ui, key("util-dc"), "DC FILTER", &mut params.dc_filter,
            "DC FILTER", "remove dc offset and sub-audio rumble.");
    });
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("PHASE").font(eg_mono(9.0)).color(EG_ASH));
        changed |= eg_choice_keys(ui, key("util-phase"), &UtilityPhase::ALL,
            &mut params.phase, UtilityPhase::label, "PHASE",
            "invert the left, the right or both channels.");
    });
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
    if eg_key(ui, id_salt, Vec2::new(width, 22.0), label, *value, EgKeyStyle::Toggle)
        .help(title, hover)
        .clicked()
    {
        *value = !*value;
        true
    } else {
        false
    }
}

fn percent(v: f32) -> String {
    format!("{:.0}%", v * 100.0)
}

/// Small LCD with a big and a small line of dot-matrix text.
fn beat_fx_lcd(ui: &mut egui::Ui, big: &str, small: &str) {
    let (lcd, _) = ui.allocate_exact_size(Vec2::new(110.0, 58.0), Sense::hover());
    let painter = ui.painter_at(lcd);
    eg_lcd_backdrop(&painter, lcd);
    eg_dot_matrix(&painter, lcd.left_top() + Vec2::new(10.0, 10.0), big, 2.4, EG_EMBER, true);
    eg_dot_matrix(&painter, lcd.left_top() + Vec2::new(10.0, 38.0), small, 1.6, EG_EMBER_HI, false);
    eg_scanlines(&painter, lcd);
}

/// FILTER response curve on the LCD backdrop.
fn filter_curve_lcd(ui: &mut egui::Ui, beat: &daw_core::BeatFxParams, rate: u32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(150.0, 58.0), Sense::hover());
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
fn draw_beat_fx(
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
            ui.horizontal(|ui| {
                beat_fx_lcd(ui, &time, &format!("FB {:.0}", beat.feedback * 100.0));
                ui.add_space(4.0);
                changed |= eg_choice_knob(ui, key("dly-sync"), "SYNC", &DelaySync::ALL,
                    &mut beat.delay_sync, d.delay_sync, DelaySync::label,
                    "echo time in notes at the song tempo, or free for milliseconds.");
                ui.add_enabled_ui(beat.delay_sync == DelaySync::Free, |ui| {
                    changed |= eg_device_knob(ui, key("dly-ms"), "TIME", &mut beat.delay_ms,
                        1.0..=2000.0, d.delay_ms, |v| format!("{v:.0} ms"),
                        "echo time when sync is free. double-click resets.");
                });
                changed |= eg_device_knob(ui, key("dly-fb"), "FEEDBACK", &mut beat.feedback,
                    0.0..=0.95, d.feedback, percent,
                    "how much of each echo repeats. double-click resets.");
                changed |= eg_device_knob(ui, key("dly-wet"), "WET", &mut effect.wet,
                    0.0..=1.0, defaults.wet, percent, "dry to echo blend. double-click resets.");
            });
            let beat = &mut effect.beat;
            ui.horizontal(|ui| {
                changed |= eg_flag_key(ui, key("dly-pp"), "PING-PONG", &mut beat.ping_pong,
                    "PING-PONG", "bounce the echoes between left and right.");
                ui.add_space(6.0);
                changed |= eg_hz_knob(ui, key("dly-hp"), "HP", &mut beat.delay_hp_hz,
                    20.0, 2000.0, d.delay_hp_hz,
                    "thins each repeat: cuts lows in the feedback. double-click resets.");
                changed |= eg_hz_knob(ui, key("dly-lp"), "LP", &mut beat.delay_lp_hz,
                    500.0, 20_000.0, d.delay_lp_hz,
                    "darkens each repeat: cuts highs in the feedback. double-click resets.");
            });
        }
        BuiltinEffectKind::Filter => {
            let beat = &mut effect.beat;
            ui.horizontal(|ui| {
                filter_curve_lcd(ui, beat, sample_rate);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    changed |= eg_choice_keys(ui, key("flt-mode"), &FilterMode::ALL,
                        &mut beat.filter_mode, FilterMode::label, "MODE",
                        "low-pass, high-pass, band-pass or notch.");
                    ui.horizontal(|ui| {
                        changed |= eg_flag_key(ui, key("flt-24"), "24 DB", &mut beat.slope_24,
                            "SLOPE", "on: steep 24 dB per octave. off: gentle 12 dB.");
                        changed |= eg_choice_keys(ui, key("flt-shape"), &LfoShape::ALL,
                            &mut beat.lfo_shape, LfoShape::label, "LFO SHAPE",
                            "waveform that moves the cutoff.");
                    });
                });
            });
            ui.horizontal(|ui| {
                changed |= eg_hz_knob(ui, key("flt-cut"), "CUTOFF", &mut beat.cutoff_hz,
                    20.0, 20_000.0, d.cutoff_hz, "filter frequency. double-click resets.");
                changed |= eg_device_knob(ui, key("flt-res"), "RESO", &mut beat.resonance,
                    0.0..=1.0, d.resonance, percent,
                    "peak at the cutoff. safe at maximum. double-click resets.");
                changed |= eg_device_knob(ui, key("flt-drive"), "DRIVE",
                    &mut beat.filter_drive_db, 0.0..=24.0, d.filter_drive_db,
                    |v| format!("{v:.1} dB"), "saturates the input before the filter. double-click resets.");
                changed |= eg_choice_knob(ui, key("flt-sync"), "LFO RATE", &LfoSync::ALL,
                    &mut beat.lfo_sync, d.lfo_sync, LfoSync::label,
                    "lfo cycle in notes, locked to the song, or free for Hz.");
                ui.add_enabled_ui(beat.lfo_sync == LfoSync::Free, |ui| {
                    changed |= eg_hz_knob(ui, key("flt-hz"), "LFO HZ", &mut beat.lfo_hz,
                        0.05, 20.0, d.lfo_hz, "lfo speed when lfo rate is free. double-click resets.");
                });
                changed |= eg_device_knob(ui, key("flt-depth"), "DEPTH", &mut beat.lfo_depth,
                    0.0..=1.0, d.lfo_depth, |v| format!("±{:.1} oct", v * 4.0),
                    "how far the lfo sweeps the cutoff. double-click resets.");
            });
        }
        BuiltinEffectKind::Saturator => {
            let beat = &mut effect.beat;
            ui.horizontal(|ui| {
                beat_fx_lcd(ui, beat.sat_curve.label(), &format!("+{:.0} DB", beat.sat_drive_db));
                ui.add_space(4.0);
                changed |= eg_choice_keys(ui, key("sat-curve"), &SatCurve::ALL,
                    &mut beat.sat_curve, SatCurve::label, "CURVE",
                    "soft is warm, hard clips (oversampled), tape is gentle and uneven.");
            });
            ui.horizontal(|ui| {
                changed |= eg_device_knob(ui, key("sat-drive"), "DRIVE", &mut beat.sat_drive_db,
                    0.0..=36.0, d.sat_drive_db, |v| format!("{v:.1} dB"),
                    "how hard the signal hits the curve. double-click resets.");
                changed |= eg_device_knob(ui, key("sat-tone"), "TONE", &mut beat.sat_tone_db,
                    -6.0..=6.0, d.sat_tone_db, |v| format!("{v:+.1} dB"),
                    "tilts darker or brighter. double-click resets.");
                changed |= eg_device_knob(ui, key("sat-out"), "OUTPUT", &mut beat.sat_output_db,
                    -24.0..=6.0, d.sat_output_db, |v| format!("{v:+.1} dB"),
                    "level after the curve. double-click resets.");
                changed |= eg_device_knob(ui, key("sat-wet"), "WET", &mut effect.wet,
                    0.0..=1.0, defaults.wet, percent, "dry to saturated blend. double-click resets.");
            });
        }
        BuiltinEffectKind::Limiter => {
            let beat = &mut effect.beat;
            ui.horizontal(|ui| {
                let (vu, _) = ui.allocate_exact_size(Vec2::new(216.0, 104.0), Sense::hover());
                let shown = if effect.enabled { gain_reduction } else { 0.0 };
                let needle = eg_spring_needle(
                    ui.ctx(),
                    egui::Id::new(("limiter-needle", track_id, index)),
                    shown,
                );
                eg_gain_reduction_vu(&ui.painter_at(vu), vu, needle, effect.enabled);
                ui.add_space(6.0);
                changed |= eg_device_knob(ui, key("lim-gain"), "GAIN", &mut beat.limiter_gain_db,
                    0.0..=24.0, d.limiter_gain_db, |v| format!("+{v:.1} dB"),
                    "pushes the level into the limiter. double-click resets.");
                changed |= eg_device_knob(ui, key("lim-ceil"), "CEILING", &mut beat.ceiling_db,
                    -12.0..=0.0, d.ceiling_db, |v| format!("{v:.1} dB"),
                    "the output never goes above this. double-click resets.");
                changed |= eg_device_knob(ui, key("lim-rel"), "RELEASE", &mut effect.release_ms,
                    10.0..=1000.0, defaults.release_ms, |v| format!("{v:.0} ms"),
                    "how fast it lets go after a peak. double-click resets.");
            });
        }
        BuiltinEffectKind::Chorus => {
            let chorus = &mut effect.beat.chorus;
            let defaults_chorus = &d.chorus;
            ui.horizontal_wrapped(|ui| {
                changed |= eg_choice_knob(
                    ui,
                    key("chorus-sync"),
                    "SYNC",
                    &LfoSync::ALL,
                    &mut chorus.sync,
                    defaults_chorus.sync,
                    LfoSync::label,
                    "tempo-locked modulation period.",
                );
                ui.add_enabled_ui(chorus.sync == LfoSync::Free, |ui| {
                    changed |= eg_hz_knob(
                        ui,
                        key("chorus-rate"),
                        "RATE",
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
                    "DEPTH",
                    &mut chorus.depth,
                    0.0..=1.0,
                    defaults_chorus.depth,
                    percent,
                    "how far the delay times move.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("chorus-delay"),
                    "DELAY",
                    &mut chorus.delay_ms,
                    2.0..=30.0,
                    defaults_chorus.delay_ms,
                    |v| format!("{v:.1} ms"),
                    "center delay time.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("chorus-spread"),
                    "SPREAD",
                    &mut chorus.spread,
                    0.0..=1.0,
                    defaults_chorus.spread,
                    percent,
                    "phase offset between left and right.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("chorus-feedback"),
                    "FEEDBACK",
                    &mut chorus.feedback,
                    -0.75..=0.75,
                    defaults_chorus.feedback,
                    |v| format!("{:+.0}%", v * 100.0),
                    "amount fed back into each channel's delay.",
                );
                changed |= eg_choice_knob(
                    ui,
                    key("chorus-voices"),
                    "VOICES",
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
                    "ENSEMBLE",
                    &[false, true],
                    &mut chorus.ensemble,
                    defaults_chorus.ensemble,
                    |v| if v { "ON" } else { "OFF" },
                    "blend a second modulation harmonic into each voice.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("chorus-wet"),
                    "MIX",
                    &mut effect.wet,
                    0.0..=1.0,
                    defaults.wet,
                    percent,
                    "blend between original and delayed audio.",
                );
            });
        }
        BuiltinEffectKind::Flanger => {
            let flanger = &mut effect.beat.flanger;
            let df = &d.flanger;
            ui.horizontal(|ui| {
                let mode = if flanger.through_zero { "TZ" } else { "FLANGE" };
                beat_fx_lcd(ui, &format!("{:.1}MS", flanger.delay_ms),
                    &format!("{mode} FB {:+.0}", flanger.feedback * 100.0));
                ui.add_space(4.0);
                changed |= eg_flag_key(ui, key("flg-tz"), "THRU ZERO", &mut flanger.through_zero,
                    "THROUGH ZERO",
                    "delays the dry sound by 5 ms so the sweep passes through it. adds reported latency.");
            });
            let flanger = &mut effect.beat.flanger;
            ui.horizontal_wrapped(|ui| {
                changed |= eg_choice_knob(ui, key("flg-sync"), "SYNC", &LfoSync::ALL,
                    &mut flanger.sync, df.sync, LfoSync::label,
                    "sweep cycle in notes, locked to the song, or free for Hz.");
                ui.add_enabled_ui(flanger.sync == LfoSync::Free, |ui| {
                    changed |= eg_hz_knob(ui, key("flg-rate"), "RATE", &mut flanger.rate_hz,
                        0.05, 20.0, df.rate_hz, "sweep speed when sync is free. double-click resets.");
                });
                changed |= eg_device_knob(ui, key("flg-depth"), "DEPTH", &mut flanger.depth,
                    0.0..=1.0, df.depth, percent, "how far the delay sweeps. double-click resets.");
                changed |= eg_device_knob(ui, key("flg-delay"), "DELAY", &mut flanger.delay_ms,
                    0.1..=10.0, df.delay_ms, |v| format!("{v:.2} ms"),
                    "longest delay of the sweep. double-click resets.");
                changed |= eg_device_knob(ui, key("flg-fb"), "FEEDBACK", &mut flanger.feedback,
                    -0.95..=0.95, df.feedback, |v| format!("{:+.0}%", v * 100.0),
                    "resonance. negative is hollow, positive is ringing. double-click resets.");
                changed |= eg_device_knob(ui, key("flg-wet"), "MIX", &mut effect.wet,
                    0.0..=1.0, defaults.wet, percent,
                    "blend of original and swept sound. 50% is deepest. double-click resets.");
            });
        }
        BuiltinEffectKind::Phaser => {
            let phaser = &mut effect.beat.phaser;
            let dp = &d.phaser;
            ui.horizontal_wrapped(|ui| {
                changed |= eg_choice_knob(ui, key("phs-sync"), "SYNC", &LfoSync::ALL,
                    &mut phaser.sync, dp.sync, LfoSync::label,
                    "sweep cycle in notes, locked to the song, or free for Hz.");
                ui.add_enabled_ui(phaser.sync == LfoSync::Free, |ui| {
                    changed |= eg_hz_knob(ui, key("phs-rate"), "RATE", &mut phaser.rate_hz,
                        0.05, 20.0, dp.rate_hz, "sweep speed when sync is free. double-click resets.");
                });
                changed |= eg_device_knob(ui, key("phs-depth"), "DEPTH", &mut phaser.depth,
                    0.0..=1.0, dp.depth, |v| format!("±{:.1} oct", v * 3.0),
                    "how far the notches sweep. double-click resets.");
                changed |= eg_hz_knob(ui, key("phs-centre"), "CENTRE", &mut phaser.centre_hz,
                    100.0, 8000.0, dp.centre_hz, "middle of the sweep. double-click resets.");
                changed |= eg_device_knob(ui, key("phs-fb"), "FEEDBACK", &mut phaser.feedback,
                    -0.95..=0.95, dp.feedback, |v| format!("{:+.0}%", v * 100.0),
                    "sharpens the notches. double-click resets.");
                changed |= eg_choice_knob(ui, key("phs-stages"), "STAGES",
                    &[2_u8, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12], &mut phaser.stages, dp.stages,
                    |v| ["2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12"]
                        [usize::from(v.clamp(2, 12) - 2)],
                    "all-pass stages. every two make one notch.");
                changed |= eg_device_knob(ui, key("phs-stereo"), "STEREO", &mut phaser.stereo_deg,
                    0.0..=180.0, dp.stereo_deg, |v| format!("{v:.0}°"),
                    "offsets the right channel's sweep. 0 is mono. double-click resets.");
                changed |= eg_device_knob(ui, key("phs-wet"), "MIX", &mut effect.wet,
                    0.0..=1.0, defaults.wet, percent,
                    "blend of original and phased sound. 50% is deepest. double-click resets.");
            });
        }
        BuiltinEffectKind::AutoPan => {
            use daw_core::{AutoPanMode, ModShape};
            let pan = &mut effect.beat.auto_pan;
            let da = &d.auto_pan;
            ui.horizontal(|ui| {
                changed |= eg_choice_keys(ui, key("pan-mode"), &AutoPanMode::ALL, &mut pan.mode,
                    AutoPanMode::label, "MODE",
                    "tremolo moves the level. pan moves the sound between left and right.");
                ui.add_space(6.0);
                changed |= eg_choice_keys(ui, key("pan-shape"), &ModShape::ALL, &mut pan.shape,
                    ModShape::label, "SHAPE", "waveform of the movement.");
            });
            let pan = &mut effect.beat.auto_pan;
            ui.horizontal_wrapped(|ui| {
                changed |= eg_choice_knob(ui, key("pan-sync"), "SYNC", &LfoSync::ALL,
                    &mut pan.sync, da.sync, LfoSync::label,
                    "cycle in notes, locked to the song, or free for Hz.");
                ui.add_enabled_ui(pan.sync == LfoSync::Free, |ui| {
                    changed |= eg_hz_knob(ui, key("pan-rate"), "RATE", &mut pan.rate_hz,
                        0.05, 20.0, da.rate_hz, "speed when sync is free. double-click resets.");
                });
                changed |= eg_device_knob(ui, key("pan-depth"), "DEPTH", &mut pan.depth,
                    0.0..=1.0, da.depth, percent, "how much it moves. 0 is off. double-click resets.");
                changed |= eg_device_knob(ui, key("pan-phase"), "PHASE", &mut pan.phase_deg,
                    0.0..=360.0, da.phase_deg, |v| format!("{v:.0}°"),
                    "shifts the cycle against the beat. double-click resets.");
            });
        }
        BuiltinEffectKind::Bitcrusher => {
            let beat = &mut effect.beat;
            ui.horizontal(|ui| {
                changed |= eg_device_knob(ui, key("crush-bits"), "BITS", &mut beat.bits,
                    1.0..=16.0, d.bits, |v| format!("{v:.1}"),
                    "fewer bits is grittier. 16 is clean. double-click resets.");
                changed |= eg_device_knob(ui, key("crush-ds"), "DOWNSAMPLE", &mut beat.downsample,
                    1.0..=50.0, d.downsample, |v| format!("{v:.1}x"),
                    "holds each sample this many times for aliasing grit. double-click resets.");
                changed |= eg_device_knob(ui, key("crush-wet"), "WET", &mut effect.wet,
                    0.0..=1.0, defaults.wet, percent, "dry to crushed blend. double-click resets.");
            });
        }
        _ => {}
    }
    changed
}

#[cfg(test)]
mod beat_fx_panel_tests {
    use super::*;

    #[test]
    fn every_beat_device_is_in_the_library_and_draws_its_panel() {
        for kind in [
            BuiltinEffectKind::Delay,
            BuiltinEffectKind::Filter,
            BuiltinEffectKind::Saturator,
            BuiltinEffectKind::Limiter,
            BuiltinEffectKind::Bitcrusher,
            BuiltinEffectKind::Chorus,
            BuiltinEffectKind::Flanger,
            BuiltinEffectKind::Phaser,
            BuiltinEffectKind::AutoPan,
        ] {
            assert!(BUILTIN_EFFECTS.contains(&kind), "{kind:?} missing from the Library");
            assert!(!effect_description(kind).is_empty());
            let mut studio = Studio::with_sample_rate(48_000);
            let id = studio.project.tracks[0].id;
            studio.selected_track = Some(id);
            studio.add_builtin_effect(kind);
            let track = studio.project.tracks.iter().find(|t| t.id == id).unwrap();
            assert_eq!(track.effects.last().unwrap().kind, kind);
            let mut effect = BuiltinEffect::new(kind);
            let before = effect.clone();
            let ctx = eg_test_context();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(!draw_beat_fx(ui, &mut effect, 1, 0, 3.0, 48_000));
                });
            });
            assert_eq!(effect, before, "drawing alone changes nothing");
        }
    }

    fn panel_frame(
        ctx: &egui::Context,
        effect: &mut BuiltinEffect,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, bool) {
        let mut changed = false;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    changed = draw_beat_fx(ui, effect, 1, 0, 0.0, 48_000);
                });
            },
        );
        (output, changed)
    }

    fn text_center(output: &egui::FullOutput, label: &str) -> Pos2 {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing panel text {label:?}"))
    }

    fn has_text(output: &egui::FullOutput, label: &str) -> bool {
        output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::epaint::Shape::Text(text) if text.galley.text() == label)
        })
    }

    fn click_text(
        ctx: &egui::Context,
        effect: &mut BuiltinEffect,
        events_source: impl Fn(&egui::FullOutput) -> Pos2,
    ) -> (egui::FullOutput, bool) {
        let (output, _) = panel_frame(ctx, effect, Vec::new());
        let pos = events_source(&output);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = panel_frame(
            ctx,
            effect,
            vec![egui::Event::PointerMoved(pos), button(true)],
        );
        panel_frame(
            ctx,
            effect,
            vec![egui::Event::PointerMoved(pos), button(false)],
        )
    }

    #[test]
    fn modulation_panels_expose_controls_and_their_keys_edit_the_saved_device() {
        let ctx = eg_test_context();

        let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        let (output, changed) = panel_frame(&ctx, &mut flanger, Vec::new());
        assert!(!changed);
        for label in ["THRU ZERO", "SYNC", "RATE", "DEPTH", "DELAY", "FEEDBACK", "MIX"] {
            assert!(has_text(&output, label), "flanger panel lacks {label}");
        }
        assert!(!flanger.beat.flanger.through_zero);
        let (_, changed) = click_text(&ctx, &mut flanger, |output| text_center(output, "THRU ZERO"));
        assert!(changed, "clicking THRU ZERO reports an edit");
        assert!(flanger.beat.flanger.through_zero);

        let mut phaser = BuiltinEffect::new(BuiltinEffectKind::Phaser);
        let (output, changed) = panel_frame(&ctx, &mut phaser, Vec::new());
        assert!(!changed);
        for label in [
            "SYNC", "RATE", "DEPTH", "CENTRE", "FEEDBACK", "STAGES", "STEREO", "MIX",
        ] {
            assert!(has_text(&output, label), "phaser panel lacks {label}");
        }

        let mut pan = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
        let (output, changed) = panel_frame(&ctx, &mut pan, Vec::new());
        assert!(!changed);
        for label in [
            "TREMOLO", "PAN", "SINE", "TRI", "SQR", "SAW", "SYNC", "RATE", "DEPTH", "PHASE",
        ] {
            assert!(has_text(&output, label), "auto pan panel lacks {label}");
        }
        assert_eq!(pan.beat.auto_pan.mode, daw_core::AutoPanMode::Pan);
        let (_, changed) = click_text(&ctx, &mut pan, |output| text_center(output, "TREMOLO"));
        assert!(changed, "clicking TREMOLO reports an edit");
        assert_eq!(pan.beat.auto_pan.mode, daw_core::AutoPanMode::Tremolo);
        let (_, changed) = click_text(&ctx, &mut pan, |output| text_center(output, "SAW"));
        assert!(changed, "clicking SAW reports an edit");
        assert_eq!(pan.beat.auto_pan.shape, daw_core::ModShape::Saw);
    }

    fn chain_frame(
        ctx: &egui::Context,
        studio: &mut Studio,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1_600.0, 900.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.draw_effect_chain(ui));
            },
        )
    }

    #[test]
    fn modulation_device_cards_click_through_and_mode_stays_live() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        let id = studio.project.tracks[0].id;
        studio.selected_track = Some(id);
        studio.project.track_mut(id).unwrap().effects = vec![
            BuiltinEffect::new(BuiltinEffectKind::Flanger),
            BuiltinEffect::new(BuiltinEffectKind::AutoPan),
        ];
        let output = chain_frame(&ctx, &mut studio, Vec::new());
        let pos = text_center(&output, "THRU ZERO");
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = chain_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(pos), button(true)],
        );
        let _ = chain_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(pos), button(false)],
        );
        assert!(
            studio.project.tracks[0].effects[0].beat.flanger.through_zero,
            "the card click edits the saved device"
        );
        assert!(
            studio.fx_rebuild_pending,
            "through-zero from the card requests a latency rebuild"
        );
        studio.fx_rebuild_pending = false;
        let output = chain_frame(&ctx, &mut studio, Vec::new());
        let pos = text_center(&output, "TREMOLO");
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = chain_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(pos), button(true)],
        );
        let _ = chain_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(pos), button(false)],
        );
        assert_eq!(
            studio.project.tracks[0].effects[1].beat.auto_pan.mode,
            daw_core::AutoPanMode::Tremolo
        );
        assert!(
            !studio.fx_rebuild_pending,
            "mode keys are live and never request a graph rebuild"
        );
    }

    #[test]
    fn choice_values_round_trip_through_the_bank_index() {
        let all = daw_core::DelaySync::ALL;
        for (i, choice) in all.iter().enumerate() {
            assert_eq!(daw_core::choice_index(&all, *choice), i as f32);
            assert_eq!(daw_core::choice_at(&all, i as f32), *choice);
        }
        assert_eq!(daw_core::choice_at(&all, 99.0), daw_core::DelaySync::Bar);
        assert_eq!(daw_core::choice_at(&all, f32::NAN), daw_core::DelaySync::Free);
    }
}
