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
    ui.push_id(id_salt, |ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(58.0, 84.0),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                ui.set_width(58.0);
                let mut normal = to_normal(*value).clamp(0.0, 1.0);
                let response = eg_knob(ui, &mut normal, 38.0, false);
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
            "Channel gain. The bottom is silence. Double-click resets.");
        changed |= eg_device_knob(ui, key("util-pan"), "PAN", &mut params.pan,
            -1.0..=1.0, d.pan,
            |pan| if pan.abs() < 0.02 { "C".to_owned() }
                else if pan < 0.0 { format!("L{:.0}", -pan * 100.0) }
                else { format!("R{:.0}", pan * 100.0) },
            "Balance between left and right. Double-click centres.");
        changed |= eg_device_knob(ui, key("util-width"), "WIDTH", &mut params.width,
            0.0..=2.0, d.width,
            |width| format!("{:.0}%", width * 100.0),
            "Stereo width: 0 % sums to mono, 100 % is unchanged, 200 % widens.");
        changed |= eg_device_knob(ui, key("util-bass"), "BASS MONO", &mut params.bass_mono_hz,
            0.0..=500.0, d.bass_mono_hz,
            |hz| if hz <= 1.0 { "OFF".to_owned() } else { format!("{hz:.0} Hz") },
            "Folds everything below this frequency to mono. The bottom is off.");
        let snapped = daw_core::utility::bass_cutoff_from_hz(params.bass_mono_hz);
        if snapped != params.bass_mono_hz {
            params.bass_mono_hz = snapped;
            changed = true;
        }
    });
    ui.horizontal(|ui| {
        changed |= eg_flag_key(ui, key("util-mono"), "MONO", &mut params.mono,
            "MONO", "Fold the whole channel to mono.");
        changed |= eg_flag_key(ui, key("util-swap"), "SWAP L/R", &mut params.swap,
            "SWAP", "Exchange the left and right channels.");
        changed |= eg_flag_key(ui, key("util-dc"), "DC FILTER", &mut params.dc_filter,
            "DC FILTER", "Remove DC offset and sub-audio rumble.");
    });
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("PHASE").font(eg_mono(9.0)).color(EG_ASH));
        changed |= eg_choice_keys(ui, key("util-phase"), &UtilityPhase::ALL,
            &mut params.phase, UtilityPhase::label, "PHASE",
            "Invert the left, the right or both channels.");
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
                    "Echo time in notes at the song tempo, or FREE for milliseconds.");
                ui.add_enabled_ui(beat.delay_sync == DelaySync::Free, |ui| {
                    changed |= eg_device_knob(ui, key("dly-ms"), "TIME", &mut beat.delay_ms,
                        1.0..=2000.0, d.delay_ms, |v| format!("{v:.0} ms"),
                        "Echo time when SYNC is FREE. Double-click resets.");
                });
                changed |= eg_device_knob(ui, key("dly-fb"), "FEEDBACK", &mut beat.feedback,
                    0.0..=0.95, d.feedback, percent,
                    "How much of each echo repeats. Double-click resets.");
                changed |= eg_device_knob(ui, key("dly-wet"), "WET", &mut effect.wet,
                    0.0..=1.0, defaults.wet, percent, "Dry to echo blend. Double-click resets.");
            });
            let beat = &mut effect.beat;
            ui.horizontal(|ui| {
                changed |= eg_flag_key(ui, key("dly-pp"), "PING-PONG", &mut beat.ping_pong,
                    "PING-PONG", "Bounce the echoes between left and right.");
                ui.add_space(6.0);
                changed |= eg_hz_knob(ui, key("dly-hp"), "HP", &mut beat.delay_hp_hz,
                    20.0, 2000.0, d.delay_hp_hz,
                    "Thins each repeat: cuts lows in the feedback. Double-click resets.");
                changed |= eg_hz_knob(ui, key("dly-lp"), "LP", &mut beat.delay_lp_hz,
                    500.0, 20_000.0, d.delay_lp_hz,
                    "Darkens each repeat: cuts highs in the feedback. Double-click resets.");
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
                        "Low-pass, high-pass, band-pass or notch.");
                    ui.horizontal(|ui| {
                        changed |= eg_flag_key(ui, key("flt-24"), "24 DB", &mut beat.slope_24,
                            "SLOPE", "On: steep 24 dB per octave. Off: gentle 12 dB.");
                        changed |= eg_choice_keys(ui, key("flt-shape"), &LfoShape::ALL,
                            &mut beat.lfo_shape, LfoShape::label, "LFO SHAPE",
                            "Waveform that moves the cutoff.");
                    });
                });
            });
            ui.horizontal(|ui| {
                changed |= eg_hz_knob(ui, key("flt-cut"), "CUTOFF", &mut beat.cutoff_hz,
                    20.0, 20_000.0, d.cutoff_hz, "Filter frequency. Double-click resets.");
                changed |= eg_device_knob(ui, key("flt-res"), "RESO", &mut beat.resonance,
                    0.0..=1.0, d.resonance, percent,
                    "Peak at the cutoff. Safe at maximum. Double-click resets.");
                changed |= eg_device_knob(ui, key("flt-drive"), "DRIVE",
                    &mut beat.filter_drive_db, 0.0..=24.0, d.filter_drive_db,
                    |v| format!("{v:.1} dB"), "Saturates the input before the filter. Double-click resets.");
                changed |= eg_choice_knob(ui, key("flt-sync"), "LFO RATE", &LfoSync::ALL,
                    &mut beat.lfo_sync, d.lfo_sync, LfoSync::label,
                    "LFO cycle in notes, locked to the song, or FREE for Hz.");
                ui.add_enabled_ui(beat.lfo_sync == LfoSync::Free, |ui| {
                    changed |= eg_hz_knob(ui, key("flt-hz"), "LFO HZ", &mut beat.lfo_hz,
                        0.05, 20.0, d.lfo_hz, "LFO speed when LFO RATE is FREE. Double-click resets.");
                });
                changed |= eg_device_knob(ui, key("flt-depth"), "DEPTH", &mut beat.lfo_depth,
                    0.0..=1.0, d.lfo_depth, |v| format!("±{:.1} oct", v * 4.0),
                    "How far the LFO sweeps the cutoff. Double-click resets.");
            });
        }
        BuiltinEffectKind::Saturator => {
            let beat = &mut effect.beat;
            ui.horizontal(|ui| {
                beat_fx_lcd(ui, beat.sat_curve.label(), &format!("+{:.0} DB", beat.sat_drive_db));
                ui.add_space(4.0);
                changed |= eg_choice_keys(ui, key("sat-curve"), &SatCurve::ALL,
                    &mut beat.sat_curve, SatCurve::label, "CURVE",
                    "Soft is warm, hard clips (oversampled), tape is gentle and uneven.");
            });
            ui.horizontal(|ui| {
                changed |= eg_device_knob(ui, key("sat-drive"), "DRIVE", &mut beat.sat_drive_db,
                    0.0..=36.0, d.sat_drive_db, |v| format!("{v:.1} dB"),
                    "How hard the signal hits the curve. Double-click resets.");
                changed |= eg_device_knob(ui, key("sat-tone"), "TONE", &mut beat.sat_tone_db,
                    -6.0..=6.0, d.sat_tone_db, |v| format!("{v:+.1} dB"),
                    "Tilts darker or brighter. Double-click resets.");
                changed |= eg_device_knob(ui, key("sat-out"), "OUTPUT", &mut beat.sat_output_db,
                    -24.0..=6.0, d.sat_output_db, |v| format!("{v:+.1} dB"),
                    "Level after the curve. Double-click resets.");
                changed |= eg_device_knob(ui, key("sat-wet"), "WET", &mut effect.wet,
                    0.0..=1.0, defaults.wet, percent, "Dry to saturated blend. Double-click resets.");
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
                    "Pushes the level into the limiter. Double-click resets.");
                changed |= eg_device_knob(ui, key("lim-ceil"), "CEILING", &mut beat.ceiling_db,
                    -12.0..=0.0, d.ceiling_db, |v| format!("{v:.1} dB"),
                    "The output never goes above this. Double-click resets.");
                changed |= eg_device_knob(ui, key("lim-rel"), "RELEASE", &mut effect.release_ms,
                    10.0..=1000.0, defaults.release_ms, |v| format!("{v:.0} ms"),
                    "How fast it lets go after a peak. Double-click resets.");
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
                    "Tempo-locked modulation period.",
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
                        "Free modulation frequency.",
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
                    "How far the delay times move.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("chorus-delay"),
                    "DELAY",
                    &mut chorus.delay_ms,
                    2.0..=30.0,
                    defaults_chorus.delay_ms,
                    |v| format!("{v:.1} ms"),
                    "Center delay time.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("chorus-spread"),
                    "SPREAD",
                    &mut chorus.spread,
                    0.0..=1.0,
                    defaults_chorus.spread,
                    percent,
                    "Phase offset between left and right.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("chorus-feedback"),
                    "FEEDBACK",
                    &mut chorus.feedback,
                    -0.75..=0.75,
                    defaults_chorus.feedback,
                    |v| format!("{:+.0}%", v * 100.0),
                    "Amount fed back into each channel's delay.",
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
                    "Number of phase-staggered delay voices.",
                );
                changed |= eg_choice_knob(
                    ui,
                    key("chorus-ensemble"),
                    "ENSEMBLE",
                    &[false, true],
                    &mut chorus.ensemble,
                    defaults_chorus.ensemble,
                    |v| if v { "ON" } else { "OFF" },
                    "Blend a second modulation harmonic into each voice.",
                );
                changed |= eg_device_knob(
                    ui,
                    key("chorus-wet"),
                    "MIX",
                    &mut effect.wet,
                    0.0..=1.0,
                    defaults.wet,
                    percent,
                    "Blend between original and delayed audio.",
                );
            });
        }
        BuiltinEffectKind::Bitcrusher => {
            let beat = &mut effect.beat;
            ui.horizontal(|ui| {
                changed |= eg_device_knob(ui, key("crush-bits"), "BITS", &mut beat.bits,
                    1.0..=16.0, d.bits, |v| format!("{v:.1}"),
                    "Fewer bits is grittier. 16 is clean. Double-click resets.");
                changed |= eg_device_knob(ui, key("crush-ds"), "DOWNSAMPLE", &mut beat.downsample,
                    1.0..=50.0, d.downsample, |v| format!("{v:.1}x"),
                    "Holds each sample this many times for aliasing grit. Double-click resets.");
                changed |= eg_device_knob(ui, key("crush-wet"), "WET", &mut effect.wet,
                    0.0..=1.0, defaults.wet, percent, "Dry to crushed blend. Double-click resets.");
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
