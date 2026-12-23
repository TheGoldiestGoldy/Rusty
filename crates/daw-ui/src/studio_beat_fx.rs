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
        BuiltinEffectKind::Flanger
        | BuiltinEffectKind::Phaser
        | BuiltinEffectKind::AutoPan => {
            changed |= modulation_face::draw(ui, effect);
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

mod modulation_face {
    use super::*;
    use daw_core::{AutoPanMode, EffectParam as P, LfoSync, ModShape};
    use egui::Align2;
    use std::time::Duration;

    pub(super) struct Page {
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

    pub(super) fn pages(kind: BuiltinEffectKind) -> &'static [Page] {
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

    pub(super) fn draw(ui: &mut egui::Ui, effect: &mut BuiltinEffect) -> bool {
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
                let response = ui.selectable_label(page == index, label).on_hover_text(
                    if index == 0 {
                        "show the main controls."
                    } else {
                        "show the motion controls."
                    },
                );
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
            .interact(stage, ui.id().with(("mod-stage", effect.uid)), Sense::hover())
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
        let info = daw_core::params::effect_param_info(kind, param)
            .expect("modulation control metadata");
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
        if info.unit == daw_core::params::ParamUnit::Boolean
            && info.min == 0.0
            && info.max == 1.0
        {
            let on = raw >= 0.5;
            let (response, touch) =
                colored_toggle(ui, ("mod-toggle", effect.uid, param), label, on, color, width);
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
                if on { color.gamma_multiply(0.22) } else { EG_CARBON },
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
            let touch = response.hovered()
                || response.clicked()
                || response.is_pointer_button_down_on();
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
    pub(super) fn paint_stage(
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
                let radius = 6.0 + if count > 1 {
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
                            zone.bottom() - 18.0
                                - (f * std::f32::consts::TAU).sin() * 6.0,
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
                            cy - (f * std::f32::consts::TAU + phase * std::f32::consts::TAU)
                                .sin()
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
            painter.line_segment([center, center + direction * (radius - 2.0)], Stroke::new(2.0_f32, color));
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

    fn paint_sync_actor(
        painter: &egui::Painter,
        zone: Rect,
        values: &[f32],
        color: Color32,
    ) {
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
            let y = zone.top() + 18.0
                + (zone.height() - 36.0) * row as f32 / (rows - 1) as f32;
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
            [Pos2::new(split, zone.top() + 12.0), Pos2::new(split, zone.bottom() - 12.0)],
            Stroke::new(1.5_f32, color),
        );
    }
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

    fn frame_at(
        ctx: &egui::Context,
        effect: &mut BuiltinEffect,
        time: f64,
        events: Vec<egui::Event>,
        animation_time: f32,
    ) -> (egui::FullOutput, bool) {
        ctx.style_mut(|style| style.animation_time = animation_time);
        let mut changed = false;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
                time: Some(time),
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

    fn click_text_at(
        ctx: &egui::Context,
        effect: &mut BuiltinEffect,
        time: f64,
        events_source: impl Fn(&egui::FullOutput) -> Pos2,
    ) -> (egui::FullOutput, bool) {
        let (output, _) = frame_at(ctx, effect, time, Vec::new(), 0.0);
        let pos = events_source(&output);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = frame_at(
            ctx,
            effect,
            time + 0.01,
            vec![egui::Event::PointerMoved(pos), button(true)],
            0.0,
        );
        frame_at(
            ctx,
            effect,
            time + 0.02,
            vec![egui::Event::PointerMoved(pos), button(false)],
            0.0,
        )
    }

    #[test]
    fn modulation_panels_use_pages_with_at_most_four_colour_wired_controls() {
        let ctx = eg_test_context();

        let mut flanger = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        let (output, changed) = panel_frame(&ctx, &mut flanger, Vec::new());
        assert!(!changed);
        for label in ["1 sweep", "2 motion", "depth", "delay", "feedback", "mix"] {
            assert!(has_text(&output, label), "flanger panel lacks {label}");
        }
        let (_, _) = click_text_at(&ctx, &mut flanger, 1.0, |output| text_center(output, "2 motion"));
        let (output, _) = frame_at(&ctx, &mut flanger, 2.0, Vec::new(), 0.0);
        for label in ["sync", "rate", "through zero"] {
            assert!(has_text(&output, label), "flanger motion page lacks {label}");
        }
        assert!(!flanger.beat.flanger.through_zero);
        let (_, changed) = click_text_at(&ctx, &mut flanger, 3.0, |output| text_center(output, "through zero"));
        assert!(changed, "clicking through zero reports an edit");
        assert!(flanger.beat.flanger.through_zero);

        let mut phaser = BuiltinEffect::new(BuiltinEffectKind::Phaser);
        let (output, changed) = panel_frame(&ctx, &mut phaser, Vec::new());
        assert!(!changed);
        for label in ["1 notch", "2 motion", "depth", "centre", "stages", "feedback"] {
            assert!(has_text(&output, label), "phaser notch page lacks {label}");
        }
        let _ = phaser;

        let mut pan = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
        let ctx = eg_test_context();
        let (output, changed) = panel_frame(&ctx, &mut pan, Vec::new());
        assert!(!changed);
        for label in ["1 swing", "2 clock", "shape", "depth", "phase", "mode"] {
            assert!(has_text(&output, label), "auto pan swing page lacks {label}");
        }
        let (_, _) = click_text_at(&ctx, &mut pan, 1.0, |output| text_center(output, "2 clock"));
        let (output, _) = frame_at(&ctx, &mut pan, 2.0, Vec::new(), 0.0);
        for label in ["sync", "rate"] {
            assert!(has_text(&output, label), "auto pan clock page lacks {label}");
        }
    }

    fn stage_signature(
        ctx: &egui::Context,
        kind: BuiltinEffectKind,
        values: &[f32],
        page: usize,
        enabled: bool,
    ) -> (String, Vec<Color32>) {
        let mut output_shapes = Vec::new();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 140.0))),
                time: Some(1.0),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let rect = Rect::from_min_size(Pos2::new(8.0, 8.0), Vec2::new(328.0, 108.0));
                        modulation_face::paint_stage(
                            ui.painter(),
                            rect,
                            kind,
                            values,
                            page,
                            enabled,
                            true,
                            0.0,
                        );
                    });
            },
        );
        output_shapes.extend(output.shapes);
        fn collect(shape: &egui::epaint::Shape, out: &mut Vec<Color32>) {
            match shape {
                egui::epaint::Shape::LineSegment { stroke, .. } => out.push(stroke.color),
                egui::epaint::Shape::Path(path) => {
                    if let egui::epaint::ColorMode::Solid(color) = path.stroke.color {
                        out.push(color);
                    }
                }
                egui::epaint::Shape::Circle(circle) => {
                    out.push(circle.fill);
                    out.push(circle.stroke.color);
                }
                egui::epaint::Shape::Rect(rect) => {
                    out.push(rect.fill);
                    out.push(rect.stroke.color);
                }
                egui::epaint::Shape::Text(text) => out.push(text.fallback_color),
                egui::epaint::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut colors = Vec::new();
        for shape in &output_shapes {
            collect(&shape.shape, &mut colors);
        }
        (format!("{output_shapes:?}"), colors)
    }

    #[test]
    fn modulation_stage_visuals_are_parameter_driven_and_colour_wired() {
        let ctx = eg_test_context();
        let palette = [EG_COBALT, EG_AMBER, EG_BONE, EG_EMBER];
        for kind in [
            BuiltinEffectKind::Flanger,
            BuiltinEffectKind::Phaser,
            BuiltinEffectKind::AutoPan,
        ] {
            let pages = modulation_face::pages(kind);
            assert_eq!(pages.len(), 2);
            let mut seen = std::collections::BTreeSet::new();
            for (page_index, page) in pages.iter().enumerate() {
                assert!(
                    !page.params.is_empty() && page.params.len() <= 4,
                    "{kind:?} {} has {} controls",
                    page.name,
                    page.params.len()
                );
                for &param in page.params {
                    assert!(seen.insert(param), "{kind:?} duplicates control {param}");
                }
                let effect = BuiltinEffect::new(kind);
                let defaults = effect.param_values();
                let (_, colors) = stage_signature(&ctx, kind, &defaults, page_index, true);
                for (slot, &param) in page.params.iter().enumerate() {
                    assert!(
                        colors.contains(&palette[slot]),
                        "{kind:?} page {} control {param} lacks its colour",
                        page.name
                    );
                    let info = daw_core::params::effect_param_info(kind, param).unwrap();
                    let mut before = effect.clone();
                    let mut after = effect.clone();
                    let alternative = if param == daw_core::EffectParam::ModPhase as u16 {
                        180.0
                    } else if info.taper == daw_core::params::ParamTaper::Stepped
                        || (info.min == 0.0 && info.max == 1.0)
                    {
                        if defaults[usize::from(param)] >= (info.min + info.max) * 0.5 {
                            info.min
                        } else {
                            info.max
                        }
                    } else if defaults[usize::from(param)] <= (info.min + info.max) * 0.5 {
                        info.max
                    } else {
                        info.min
                    };
                    before.set_param_value(param, defaults[usize::from(param)]);
                    after.set_param_value(param, alternative);
                    let before_values = before.param_values();
                    let after_values = after.param_values();
                    assert_ne!(before_values[usize::from(param)], after_values[usize::from(param)]);
                    let (before_sig, _) =
                        stage_signature(&ctx, kind, &before_values, page_index, true);
                    let (after_sig, _) = stage_signature(&ctx, kind, &after_values, page_index, true);
                    assert_ne!(
                        before_sig, after_sig,
                        "{kind:?} page {} parameter {param} does not drive its actor",
                        page.name
                    );
                }
            }
            let expected = match kind {
                BuiltinEffectKind::Flanger => 7,
                BuiltinEffectKind::Phaser => 8,
                BuiltinEffectKind::AutoPan => 6,
                _ => 0,
            };
            assert_eq!(seen.len(), expected, "{kind:?} pages must expose every control");
        }
    }

    fn knob_center(output: &egui::FullOutput, label: &str) -> Pos2 {
        let label_pos = text_center(output, label);
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Circle(circle)
                    if (circle.radius - 8.0).abs() < 0.2
                        && (circle.center.x - label_pos.x).abs() < 30.0
                        && circle.center.y < label_pos.y
                        && label_pos.y - circle.center.y < 90.0 =>
                {
                    Some(circle.center)
                }
                _ => None,
            })
            .min_by(|a, b| {
                (label_pos.y - a.y)
                    .abs()
                    .total_cmp(&(label_pos.y - b.y).abs())
            })
            .unwrap_or_else(|| panic!("missing knob for label {label:?} near {label_pos:?}"))
    }

    fn wheel_event(notches: f32) -> egui::Event {
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: Vec2::new(0.0, notches),
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn single_effect_studio(kind: BuiltinEffectKind) -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        let id = studio.project.tracks[0].id;
        studio.selected_track = Some(id);
        studio.project.track_mut(id).unwrap().effects = vec![BuiltinEffect::new(kind)];
        studio
    }

    fn click_chain_text(ctx: &egui::Context, studio: &mut Studio, label: &str) {
        let output = chain_frame(ctx, studio, Vec::new());
        let pos = text_center(&output, label);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = chain_frame(
            ctx,
            studio,
            vec![egui::Event::PointerMoved(pos), button(true)],
        );
        let _ = chain_frame(
            ctx,
            studio,
            vec![egui::Event::PointerMoved(pos), button(false)],
        );
    }

    #[test]
    fn stepped_modulation_controls_accept_wheels_and_slow_multi_frame_drags() {
        // Auto Pan Mode and Shape: one line-unit wheel notch per frame.
        let ctx = eg_test_context();
        let mut studio = single_effect_studio(BuiltinEffectKind::AutoPan);
        let output = chain_frame(&ctx, &mut studio, Vec::new());
        let mode = knob_center(&output, "mode");
        assert_eq!(
            studio.project.tracks[0].effects[0].beat.auto_pan.mode,
            daw_core::AutoPanMode::Pan
        );
        for _ in 0..30 {
            let _ = chain_frame(
                &ctx,
                &mut studio,
                vec![egui::Event::PointerMoved(mode), wheel_event(-1.0)],
            );
        }
        assert_eq!(
            studio.project.tracks[0].effects[0].beat.auto_pan.mode,
            daw_core::AutoPanMode::Tremolo,
            "repeated wheel notches must reach the next mode"
        );
        let output = chain_frame(&ctx, &mut studio, Vec::new());
        assert!(has_text(&output, "tremolo"), "mode readout follows the saved choice");
        let shape = knob_center(&output, "shape");
        assert_eq!(
            studio.project.tracks[0].effects[0].beat.auto_pan.shape,
            daw_core::ModShape::Sine
        );
        for _ in 0..20 {
            let _ = chain_frame(
                &ctx,
                &mut studio,
                vec![egui::Event::PointerMoved(shape), wheel_event(1.0)],
            );
        }
        assert_eq!(
            studio.project.tracks[0].effects[0].beat.auto_pan.shape,
            daw_core::ModShape::Triangle,
            "shape wheel steps accumulate"
        );

        // Slow multi-frame drag across 120 pt: Pan -> Tremolo.
        let ctx = eg_test_context();
        let mut studio = single_effect_studio(BuiltinEffectKind::AutoPan);
        let output = chain_frame(&ctx, &mut studio, Vec::new());
        let start = knob_center(&output, "mode");
        let down = egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = chain_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(start), down],
        );
        let mut end = start;
        for step in 1..=40 {
            end = start + Vec2::new(0.0, 3.0 * step as f32);
            let _ = chain_frame(
                &ctx,
                &mut studio,
                vec![egui::Event::PointerMoved(end)],
            );
        }
        let up = egui::Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = chain_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(end), up],
        );
        assert_eq!(
            studio.project.tracks[0].effects[0].beat.auto_pan.mode,
            daw_core::AutoPanMode::Tremolo,
            "a slow 120 pt drag must accumulate across frames"
        );

        // Phaser Stages: wheel steps through the integer stages.
        let ctx = eg_test_context();
        let mut studio = single_effect_studio(BuiltinEffectKind::Phaser);
        let output = chain_frame(&ctx, &mut studio, Vec::new());
        let stages = knob_center(&output, "stages");
        let before = studio.project.tracks[0].effects[0].beat.phaser.stages;
        for _ in 0..20 {
            let _ = chain_frame(
                &ctx,
                &mut studio,
                vec![egui::Event::PointerMoved(stages), wheel_event(1.0)],
            );
        }
        let after = studio.project.tracks[0].effects[0].beat.phaser.stages;
        assert!(after > before, "stage wheel steps changed {before} to {after}");

        // Flanger Sync on the motion page: wheel steps through divisions.
        let ctx = eg_test_context();
        let mut studio = single_effect_studio(BuiltinEffectKind::Flanger);
        click_chain_text(&ctx, &mut studio, "2 motion");
        let output = chain_frame(&ctx, &mut studio, Vec::new());
        let sync = knob_center(&output, "sync");
        let before = studio.project.tracks[0].effects[0].beat.flanger.sync;
        for _ in 0..30 {
            let _ = chain_frame(
                &ctx,
                &mut studio,
                vec![egui::Event::PointerMoved(sync), wheel_event(1.0)],
            );
        }
        let after = studio.project.tracks[0].effects[0].beat.flanger.sync;
        assert_ne!(before, after, "sync wheel steps move the saved division");
    }

    #[test]
    fn modulation_face_reduced_motion_and_timeout_stop_idle_repaints() {
        for kind in [
            BuiltinEffectKind::Flanger,
            BuiltinEffectKind::Phaser,
            BuiltinEffectKind::AutoPan,
        ] {
            let ctx = eg_test_context();
            let mut effect = BuiltinEffect::new(kind);
            for warm in 0..3 {
                let _ = frame_at(&ctx, &mut effect, warm as f64 * 0.1, Vec::new(), 0.1);
            }
            let (animated, _) = frame_at(&ctx, &mut effect, 1.0, Vec::new(), 0.1);
            let animated_delay =
                animated.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            assert!(
                !animated_delay.is_zero()
                    && animated_delay <= std::time::Duration::from_millis(33),
                "{kind:?} idle glint schedules a bounded 30 fps wake, got {animated_delay:?}"
            );
            let (timed_out, _) = frame_at(&ctx, &mut effect, 62.0, Vec::new(), 0.1);
            assert_eq!(
                timed_out.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                std::time::Duration::MAX,
                "{kind:?} idle glint stops after 60 s without input"
            );
            assert!(
                has_text(&timed_out, "■ still"),
                "{kind:?} stopped face shows a still label"
            );
            let (reduced, _) = frame_at(&ctx, &mut effect, 63.0, Vec::new(), 0.0);
            assert_eq!(
                reduced.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                std::time::Duration::MAX,
                "{kind:?} reduced motion removes idle repaint"
            );
            assert!(has_text(&reduced, "■ still"));

            // Bypass also parks the drawing.
            let _ = frame_at(&ctx, &mut effect, 64.0, Vec::new(), 0.1);
            effect.enabled = false;
            let (bypassed, _) = frame_at(&ctx, &mut effect, 65.0, Vec::new(), 0.1);
            assert_eq!(
                bypassed.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                std::time::Duration::MAX,
                "{kind:?} bypassed face does not schedule idle wakes"
            );
            assert!(has_text(&bypassed, "bypassed"));
        }
    }

    #[test]
    fn modulation_face_stage_paint_budget_is_measured() {
        use std::time::Instant;
        let ctx = eg_test_context();
        let mut worst = 0.0_f64;
        for kind in [
            BuiltinEffectKind::Flanger,
            BuiltinEffectKind::Phaser,
            BuiltinEffectKind::AutoPan,
        ] {
            let effect = BuiltinEffect::new(kind);
            let values = effect.param_values();
            for page in 0..2 {
                let mut total = std::time::Duration::ZERO;
                let frames = 60_u32;
                for frame in 0..frames {
                    let start = std::cell::Cell::new(std::time::Duration::ZERO);
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                Vec2::new(360.0, 140.0),
                            )),
                            time: Some(f64::from(frame) * 0.033),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default()
                                .frame(egui::Frame::NONE)
                                .show(ctx, |ui| {
                                    let rect = Rect::from_min_size(
                                        Pos2::new(8.0, 8.0),
                                        Vec2::new(328.0, 108.0),
                                    );
                                    let begin = Instant::now();
                                    modulation_face::paint_stage(
                                        ui.painter(),
                                        rect,
                                        kind,
                                        &values,
                                        page,
                                        true,
                                        true,
                                        0.0,
                                    );
                                    start.set(begin.elapsed());
                                });
                        },
                    );
                    total += start.get();
                }
                let average_us = total.as_secs_f64() * 1e6 / f64::from(frames);
                eprintln!(
                    "MODULATION_FACE_PAINT kind={kind:?} page={page} avg_us={average_us:.1}"
                );
                worst = worst.max(average_us);
                assert!(
                    average_us < 1000.0,
                    "{kind:?} page {page} stage paint {average_us:.1} us exceeds 1 ms"
                );
            }
        }
        eprintln!("MODULATION_FACE_PAINT worst_avg_us={worst:.1}");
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
    fn modulation_device_cards_click_through_and_pages_stay_live() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        let id = studio.project.tracks[0].id;
        studio.selected_track = Some(id);
        studio.project.track_mut(id).unwrap().effects = vec![
            BuiltinEffect::new(BuiltinEffectKind::Flanger),
            BuiltinEffect::new(BuiltinEffectKind::AutoPan),
        ];
        let output = chain_frame(&ctx, &mut studio, Vec::new());
        let pos = text_center(&output, "2 motion");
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
        let output = chain_frame(&ctx, &mut studio, Vec::new());
        let pos = text_center(&output, "through zero");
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
        let pos = text_center(&output, "2 clock");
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
            !studio.fx_rebuild_pending,
            "changing pages never requests a graph rebuild"
        );
    }

    fn live_mod_graph(rate: u32, effect: &BuiltinEffect) -> daw_engine::AudioGraph {
        use daw_engine::{GraphBuilder, NodeSpec, Source};
        let mut builder = GraphBuilder::new(rate);
        let mut node = NodeSpec::audio(
            1,
            Source::Tone {
                frequency_hz: 220.0,
                phase: 0.0,
            },
        );
        node.effects = daw_engine::effects::EffectRack::prepare_with_tempo(
            std::slice::from_ref(effect),
            rate,
            daw_engine::beat_effects::RackTempo::default(),
        );
        builder
            .add_node(node)
            .add_node(NodeSpec::master(9))
            .route(1, 9, 1.0);
        builder.build().unwrap()
    }

    fn assert_live_mod_transition(
        rate: u32,
        old_effect: &BuiltinEffect,
        new_effect: &BuiltinEffect,
        expected_latency: u64,
    ) {
        use daw_engine::{
            EngineCommand, create_engine, engine::LIVE_SWAP_FADE_FRAMES,
        };
        const BLOCK: usize = 128;
        const PRE_BLOCKS: usize = 24;
        const POST_BLOCKS: usize = 96;
        let old_graph = live_mod_graph(rate, old_effect);
        let new_graph = live_mod_graph(rate, new_effect);
        assert_eq!(
            new_graph.node_output_latency(9),
            Some(expected_latency),
            "declared latency at {rate}"
        );
        let mut pending_swap = Some(new_graph);
        let (mut controller, mut engine) = create_engine(old_graph);
        controller.immediate(EngineCommand::Play).unwrap();
        let mut actual = Vec::new();
        let mut buffer = [0.0_f32; BLOCK * 2];
        let mut swap = None;
        for block in 0..(PRE_BLOCKS + POST_BLOCKS) {
            if block == PRE_BLOCKS {
                swap = Some(actual.len());
                let next = pending_swap.take().expect("one live swap");
                assert!(controller.replace_graph_live(next, 1).is_ok());
            }
            engine.process_interleaved(&mut buffer, 2);
            actual.extend(buffer.chunks_exact(2).map(|frame| frame[0]));
        }
        controller.collect_retired();
        let swap = swap.unwrap();
        let settled = swap + LIVE_SWAP_FADE_FRAMES as usize;
        let mut reference = Vec::new();
        let (mut ref_controller, mut ref_engine) = create_engine(live_mod_graph(rate, new_effect));
        ref_controller.immediate(EngineCommand::Play).unwrap();
        for _ in 0..(PRE_BLOCKS + POST_BLOCKS) {
            ref_engine.process_interleaved(&mut buffer, 2);
            reference.extend(buffer.chunks_exact(2).map(|frame| frame[0]));
        }
        let steady = (actual[swap - 2048..swap]
            .iter()
            .map(|sample| sample * sample)
            .sum::<f32>()
            / 2048.0)
            .sqrt();
        assert!(steady > 0.02, "{rate}: audible tone before swap");
        let mut min_rms = f32::INFINITY;
        for start in (swap..settled).step_by(32) {
            let end = (start + 64).min(actual.len());
            let rms = (actual[start..end]
                .iter()
                .map(|sample| sample * sample)
                .sum::<f32>()
                / (end - start) as f32)
                .sqrt();
            min_rms = min_rms.min(rms);
        }
        assert!(
            min_rms > steady * 0.35,
            "live preset/A-B swap at {rate} dropped audio: min {min_rms}, steady {steady}"
        );
        let max_step = actual[swap - 256..settled + 256]
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0_f32, f32::max);
        assert!(max_step < 0.05, "live swap at {rate} clicked: {max_step}");
        let diff = actual[settled..]
            .iter()
            .zip(&reference[settled..])
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            diff < 1e-5,
            "live preset/A-B swap at {rate} lost history: diff {diff}"
        );
    }

    fn modulation_studio(rate: u32) -> (Studio, u64, u64) {
        let mut studio = Studio::with_sample_rate(rate);
        studio.project.tracks.clear();
        let mut track = Track::new(1, "Mod", TrackKind::Audio);
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::Flanger);
        effect.beat.flanger.sync = daw_core::LfoSync::Free;
        effect.beat.flanger.rate_hz = 0.8;
        effect.beat.flanger.depth = 0.6;
        effect.beat.flanger.delay_ms = 8.0;
        effect.beat.flanger.feedback = 0.0;
        effect.wet = 0.55;
        let uid = effect.uid;
        track.effects.push(effect);
        studio.project.tracks.push(track);
        studio.selected_track = Some(1);
        studio.history = ProjectHistory::new(&studio.project);
        (studio, 1, uid)
    }

    #[test]
    fn through_zero_preset_and_ab_live_graph_transitions_preserve_history_at_48_and_96_khz() {
        for rate in [48_000, 96_000] {
            let reference = daw_engine::beat_effects::flanger_reference_frames(rate) as u64;

            // Preset path through apply_device_preset: same structural
            // latency change as the factory Through Zero preset.
            let (mut studio, track, uid) = modulation_studio(rate);
            let target = PresetTarget::Effect { track, uid };
            let old_effect = studio.effect_chain(track).unwrap()[0].clone();
            let mut new_effect = old_effect.clone();
            new_effect.beat.flanger.through_zero = true;
            let preset = daw_core::effect_preset(&new_effect, "Through Zero");
            studio
                .apply_device_preset(target, &preset)
                .expect("preset applies");
            assert!(studio.fx_rebuild_pending, "preset requests latency rebuild");
            let applied = studio.effect_chain(track).unwrap()[0].clone();
            assert_eq!(applied.uid, uid, "preset keeps device identity");
            assert!(applied.beat.flanger.through_zero);
            assert_live_mod_transition(rate, &old_effect, &applied, reference);
            studio.fx_rebuild_pending = false;
            let back = daw_core::effect_preset(&old_effect, "Normal");
            studio.apply_device_preset(target, &back).unwrap();
            assert!(studio.fx_rebuild_pending);
            let restored = studio.effect_chain(track).unwrap()[0].clone();
            assert_live_mod_transition(rate, &applied, &restored, 0);

            // A/B path: switching sides changes structural mode and must
            // keep the flanger's history through the live swap.
            let (mut studio, track, uid) = modulation_studio(rate);
            let target = PresetTarget::Effect { track, uid };
            studio.switch_ab(target, daw_core::AbSide::B);
            assert!(studio.error.is_none(), "{:?}", studio.error);
            studio.effect_chain_mut(track).unwrap()[0]
                .beat
                .flanger
                .through_zero = true;
            studio.fx_rebuild_pending = false;
            studio.switch_ab(target, daw_core::AbSide::A);
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert!(studio.fx_rebuild_pending);
            let side_a = studio.effect_chain(track).unwrap()[0].clone();
            assert!(!side_a.beat.flanger.through_zero);
            studio.fx_rebuild_pending = false;
            studio.switch_ab(target, daw_core::AbSide::B);
            assert!(studio.error.is_none(), "{:?}", studio.error);
            assert!(studio.fx_rebuild_pending);
            let side_b = studio.effect_chain(track).unwrap()[0].clone();
            assert!(side_b.beat.flanger.through_zero);
            assert_eq!(side_b.uid, uid);
            assert_live_mod_transition(rate, &side_a, &side_b, reference);
            assert_live_mod_transition(rate, &side_b, &side_a, 0);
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

    fn wheel_panel_frames(
        ctx: &egui::Context,
        effect: &mut BuiltinEffect,
        pos: Pos2,
        notches: f32,
        frames: usize,
    ) {
        for _ in 0..frames {
            let _ = panel_frame(
                ctx,
                effect,
                vec![egui::Event::PointerMoved(pos), wheel_event(notches)],
            );
        }
    }

    #[test]
    fn stepped_knob_preserves_signed_reversal_across_wheel_endpoints() {
        for start_mode in [
            daw_core::AutoPanMode::Pan,
            daw_core::AutoPanMode::Tremolo,
        ] {
            let ctx = eg_test_context();
            let mut effect = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
            effect.beat.auto_pan.mode = start_mode;
            let (output, _) = panel_frame(&ctx, &mut effect, Vec::new());
            let knob = knob_center(&output, "mode");
            let toward_other = if start_mode == daw_core::AutoPanMode::Pan {
                -1.0_f32
            } else {
                1.0_f32
            };
            let toward_start = -toward_other;

            // 20 detents toward the opposite endpoint, then exactly back:
            // the return travel must cancel the accumulated input.
            wheel_panel_frames(&ctx, &mut effect, knob, toward_other, 20);
            assert_eq!(effect.beat.auto_pan.mode, start_mode);
            wheel_panel_frames(&ctx, &mut effect, knob, toward_start, 20);
            assert_eq!(effect.beat.auto_pan.mode, start_mode);
            wheel_panel_frames(&ctx, &mut effect, knob, toward_other, 6);
            assert_eq!(
                effect.beat.auto_pan.mode, start_mode,
                "{start_mode:?}: six detents after reversing from {start_mode:?} endpoint must stay at {start_mode:?}"
            );

            // Sustained input in the same direction still crosses the next step.
            wheel_panel_frames(&ctx, &mut effect, knob, toward_other, 20);
            assert_ne!(
                effect.beat.auto_pan.mode, start_mode,
                "{start_mode:?}: sustained wheel input reaches the other mode"
            );
        }
    }

    #[test]
    fn stepped_knob_preserves_signed_reversal_across_drag_endpoints() {
        for start_mode in [
            daw_core::AutoPanMode::Pan,
            daw_core::AutoPanMode::Tremolo,
        ] {
            let ctx = eg_test_context();
            let mut effect = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
            effect.beat.auto_pan.mode = start_mode;
            let (output, _) = panel_frame(&ctx, &mut effect, Vec::new());
            let start = knob_center(&output, "mode");
            let toward_other = if start_mode == daw_core::AutoPanMode::Pan {
                4.0_f32
            } else {
                -4.0_f32
            };
            let toward_start = -toward_other;
            let down = egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            };
            let _ = panel_frame(
                &ctx,
                &mut effect,
                vec![egui::Event::PointerMoved(start), down],
            );
            let mut pos = start;
            let mut drag = |effect: &mut BuiltinEffect, delta_y: f32, frames: usize| {
                for _ in 0..frames {
                    pos.y += delta_y;
                    let _ = panel_frame(
                        &ctx,
                        effect,
                        vec![egui::Event::PointerMoved(pos)],
                    );
                }
            };
            drag(&mut effect, toward_other, 16);
            assert_eq!(effect.beat.auto_pan.mode, start_mode);
            drag(&mut effect, toward_start, 16);
            assert_eq!(effect.beat.auto_pan.mode, start_mode);
            drag(&mut effect, toward_other, 6);
            assert_eq!(
                effect.beat.auto_pan.mode, start_mode,
                "{start_mode:?}: six drag frames after reversing from {start_mode:?} endpoint must stay at {start_mode:?}"
            );
            drag(&mut effect, toward_other, 20);
            assert_ne!(
                effect.beat.auto_pan.mode, start_mode,
                "{start_mode:?}: sustained drag input reaches the other mode"
            );
            let up = egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            };
            let _ = panel_frame(
                &ctx,
                &mut effect,
                vec![egui::Event::PointerMoved(pos), up],
            );
        }
    }

    fn tempo_synced_studio(
        map: daw_core::TempoMap,
        meters: &[(u32, daw_core::TimeSignature)],
        sync: daw_core::LfoSync,
    ) -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        studio.project.tempo_map = map;
        studio.project.meter_changes = meters.to_vec();
        let mut track = Track::new(1, "Sync Mod", TrackKind::Midi);
        let duration = daw_core::MusicalTime::from_ticks(32 * PPQ);
        let note = MidiNote {
            expression: None,
            step: Default::default(),
            pitch: 69,
            start: daw_core::MusicalTime::ZERO,
            duration,
            velocity: 100,
            muted: false,
        };
        track.clips.push(Clip {
            id: 2,
            start: daw_core::MusicalTime::ZERO,
            duration,
            kind: ClipKind::Midi(MidiClip::new(vec![note])),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        let mut effect = BuiltinEffect::new(BuiltinEffectKind::AutoPan);
        effect.beat.auto_pan.mode = daw_core::AutoPanMode::Tremolo;
        effect.beat.auto_pan.shape = daw_core::ModShape::Square;
        effect.beat.auto_pan.sync = sync;
        effect.beat.auto_pan.rate_hz = 1.0;
        effect.beat.auto_pan.depth = 1.0;
        effect.beat.auto_pan.phase_deg = 0.0;
        track.effects.push(effect);
        studio.project.tracks.push(track);
        studio.selected_track = Some(1);
        studio
    }

    fn render_live_graph(graph: daw_engine::AudioGraph, frames: usize) -> Vec<f32> {
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller
            .immediate(daw_engine::EngineCommand::Play)
            .unwrap();
        let mut samples = Vec::with_capacity(frames);
        let mut buffer = [0.0_f32; 512];
        while samples.len() < frames {
            let take = (frames - samples.len()).min(buffer.len() / 2);
            engine.process_interleaved(&mut buffer[..take * 2], 2);
            samples.extend(buffer[..take * 2].chunks_exact(2).map(|frame| frame[0]));
        }
        samples
    }

    fn render_export_graph(graph: daw_engine::AudioGraph, frames: usize) -> Vec<f32> {
        render_export_stereo(graph, frames)
            .into_iter()
            .map(|[left, _]| left)
            .collect()
    }

    fn render_export_stereo(graph: daw_engine::AudioGraph, frames: usize) -> Vec<[f32; 2]> {
        let mut samples = Vec::with_capacity(frames);
        daw_engine::render_offline(graph, frames as u64, &[], |chunk| {
            samples.extend(chunk.chunks_exact(2).map(|frame| [frame[0], frame[1]]));
            Ok::<(), String>(())
        })
        .unwrap();
        samples
    }

    fn studio_timeline_rms(samples: &[f32], center: usize, half: usize) -> f32 {
        let start = center.saturating_sub(half);
        let end = (center + half).min(samples.len());
        (samples[start..end]
            .iter()
            .map(|sample| sample * sample)
            .sum::<f32>()
            / (end - start).max(1) as f32)
            .sqrt()
    }

    fn check_studio_timeline(
        samples: &[f32],
        label: &str,
        phase_at: impl Fn(usize) -> f64,
    ) -> String {
        let mut checked = 0;
        let mut audible_peak = 0.0_f32;
        for frame in (4_000..samples.len() - 500).step_by(3_000) {
            let phase = phase_at(frame).rem_euclid(1.0);
            let level = studio_timeline_rms(samples, frame, 96);
            if (0.10..=0.40).contains(&phase) {
                if level <= 0.02 {
                    return format!(
                        "{label} frame {frame} phase {phase:.3}: expected audible, got rms {level:.4}"
                    );
                }
                audible_peak = audible_peak.max(level);
                checked += 1;
            } else if (0.60..=0.90).contains(&phase) {
                if level >= 0.01 {
                    return format!(
                        "{label} frame {frame} phase {phase:.3}: expected muted, got rms {level:.4}"
                    );
                }
                checked += 1;
            }
        }
        if checked < 4 || audible_peak <= 0.02 {
            format!("{label}: too few checked windows ({checked}), peak {audible_peak:.4}")
        } else {
            String::new()
        }
    }

    #[test]
    fn studio_live_and_export_follow_tempo_steps_ramps_and_meter_changes() {
        use daw_core::time::{Tempo, TempoTimeline};
        use daw_core::{LfoSync, MusicalTime, TempoMap, TimeSignature};

        let check = |label: &str,
                     map: &TempoMap,
                     meters: &[(u32, TimeSignature)],
                     sync: LfoSync,
                     frames: usize,
                     phase_at: &dyn Fn(usize) -> f64| {
            let mut live_studio = tempo_synced_studio(map.clone(), meters, sync);
            let live_schedule = live_studio.compiled_arrangement_schedule();
            let mut live_graph = live_studio.compiled_graph_with_live(false).unwrap();
            live_graph.set_sequencer(daw_engine::ArrangementSequencer::new(&live_schedule));
            let live = render_live_graph(live_graph, frames);
            let mut export_studio = tempo_synced_studio(map.clone(), meters, sync);
            let export_schedule = export_studio.compiled_arrangement_schedule();
            let mut compiled_export = export_studio.compiled_plugin_export_graph().unwrap();
            compiled_export
                .graph
                .set_sequencer(daw_engine::ArrangementSequencer::new(&export_schedule));
            let exported = render_export_graph(compiled_export.graph, frames);
            let live_issue = check_studio_timeline(&live, &format!("live {label}"), phase_at);
            let export_issue =
                check_studio_timeline(&exported, &format!("export {label}"), phase_at);
            assert!(
                live_issue.is_empty() && export_issue.is_empty(),
                "{live_issue}\n{export_issue}"
            );
            assert_eq!(live, exported, "{label}: export must match live playback");
        };

        // Step: 120 -> 60 bpm at half a quarter note.
        let mut step_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        step_map
            .insert(
                MusicalTime::from_ticks(480),
                Tempo::from_bpm(60.0).unwrap(),
            )
            .unwrap();
        let step_timeline = TempoTimeline::new(&step_map, 48_000).unwrap();
        check("tempo step", &step_map, &[], LfoSync::L2, 150_000, &|frame| {
            let (tick, _) = step_timeline.position_at_frame(frame as f64);
            (tick / PPQ as f64) / 2.0
        });

        // Ramp: 120 -> 60 bpm linearly over four quarters.
        let mut ramp_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        ramp_map
            .insert(
                MusicalTime::from_ticks(3_840),
                Tempo::from_bpm(60.0).unwrap(),
            )
            .unwrap();
        assert!(ramp_map.set_ramp(MusicalTime::ZERO, true));
        let ramp_timeline = TempoTimeline::new(&ramp_map, 48_000).unwrap();
        check("tempo ramp", &ramp_map, &[], LfoSync::L2, 180_000, &|frame| {
            let (tick, _) = ramp_timeline.position_at_frame(frame as f64);
            (tick / PPQ as f64) / 2.0
        });

        // Meter: 4/4 for bar 0, then 3/4 from bar 1 with a bar-synced LFO.
        let meter_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let changes = [(1_u32, TimeSignature::new(3, 4).unwrap())];
        check("meter change", &meter_map, &changes, LfoSync::Bar, 180_000, &|frame| {
            if frame < 96_000 {
                frame as f64 / 96_000.0
            } else {
                (1.0 + (frame - 96_000) as f64 / 72_000.0).rem_euclid(1.0)
            }
        });
    }

    /// Frames of the stereo song below that both renderers cover.
    const STEREO_SONG_FRAMES: usize = 216_000;
    /// A seek resets the auto-pan gain smoother and a wrap jumps its target.
    /// The 2 ms one-pole then needs about 1,100 frames to land exactly on its
    /// target again. Only this window after a jump is not compared to export.
    const STEREO_SETTLE_FRAMES: usize = 2_048;
    /// Half cycles of the bar-synced square LFO, worked out by hand:
    /// `(first project frame, right channel is the loud one)`.
    ///
    /// Bar 0 is 4/4 at 120 BPM (24,000 frames per quarter). 3/4 starts at
    /// tick 3,840 = frame 96,000, and 160 BPM (18,000 frames per quarter) at
    /// tick 4,800 = frame 120,000, inside bar 1.
    const STEREO_HALF_CYCLES: [(u64, bool); 7] = [
        (0, true),
        (48_000, false),
        (96_000, true),
        (129_000, false),
        (156_000, true),
        (183_000, false),
        (210_000, true),
    ];

    /// One output frame with the project frame it was rendered for.
    type PlacedStereo = (u64, [f32; 2]);

    fn stereo_song_map() -> daw_core::TempoMap {
        let mut map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        map.insert(
            MusicalTime::from_ticks(5 * PPQ),
            Tempo::from_bpm(160.0).unwrap(),
        )
        .unwrap();
        map
    }

    fn stereo_song_meters() -> [(u32, TimeSignature); 1] {
        [(1, TimeSignature::new(3, 4).unwrap())]
    }

    /// `tempo_synced_studio` with opposed left/right modulation and one note
    /// per quarter. Every note has its own pitch, so PCM from a wrong song
    /// position cannot match. The sine voice restarts at phase zero and has no
    /// release, so playback entering on a quarter must equal linear export.
    fn stereo_synced_studio(
        map: daw_core::TempoMap,
        meters: &[(u32, TimeSignature)],
    ) -> Studio {
        let mut studio = tempo_synced_studio(map, meters, daw_core::LfoSync::Bar);
        studio.view = View::Arrangement;
        studio.playback_view = View::Arrangement;
        let track = &mut studio.project.tracks[0];
        let pan = &mut track.effects[0].beat.auto_pan;
        pan.mode = daw_core::AutoPanMode::Pan;
        // Below full depth, so the quiet channel still carries signal.
        pan.depth = 0.8;
        let ClipKind::Midi(midi) = &mut track.clips[0].kind else {
            unreachable!()
        };
        midi.notes = (0..12_u8)
            .map(|quarter| MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 57 + quarter,
                start: MusicalTime::from_ticks(i64::from(quarter) * PPQ),
                duration: MusicalTime::from_ticks(PPQ * 3 / 4),
                velocity: 100,
                muted: false,
            })
            .collect();
        studio
    }

    fn export_stereo_song(
        map: daw_core::TempoMap,
        meters: &[(u32, TimeSignature)],
    ) -> Vec<[f32; 2]> {
        let mut studio = stereo_synced_studio(map, meters);
        let schedule = studio.compiled_arrangement_schedule();
        let mut compiled = studio.compiled_plugin_export_graph().unwrap();
        compiled
            .graph
            .set_sequencer(ArrangementSequencer::new(&schedule));
        render_export_stereo(compiled.graph, STEREO_SONG_FRAMES)
    }

    /// Index into `live` of the first frame that is not exactly the exported
    /// frame at the same project position.
    fn first_stereo_divergence(live: &[PlacedStereo], exported: &[[f32; 2]]) -> Option<usize> {
        live.iter()
            .position(|(frame, pcm)| exported.get(*frame as usize) != Some(pcm))
    }

    /// Check audible frames against the hand-computed half cycles, so live and
    /// export cannot pass by agreeing on the same wrong phase, on silence or
    /// on a mono signal.
    fn assert_stereo_half_cycles(label: &str, frames: &[PlacedStereo]) {
        let (mut left_loud, mut right_loud) = (0, 0);
        for &(frame, [left, right]) in frames {
            let &(start, expect_right) = STEREO_HALF_CYCLES
                .iter()
                .rev()
                .find(|(start, _)| *start <= frame)
                .unwrap();
            let (left, right) = (left.abs(), right.abs());
            // Skip note gaps, zero crossings and the smoothed LFO edge.
            if left.max(right) < 1e-3 || frame < start + 1_024 {
                continue;
            }
            let (loud, quiet) = if expect_right {
                right_loud += 1;
                (right, left)
            } else {
                left_loud += 1;
                (left, right)
            };
            assert!(
                loud > quiet * 3.0,
                "{label}: project frame {frame} is on the wrong LFO half: |L| {left}, |R| {right}, expected {} louder",
                if expect_right { "right" } else { "left" }
            );
        }
        assert!(
            left_loud > 1_000 && right_loud > 1_000,
            "{label}: both LFO halves must be audible, got {left_loud} left and {right_loud} right frames"
        );
    }

    fn assert_live_stereo_matches_export(
        label: &str,
        live: &[PlacedStereo],
        exported: &[[f32; 2]],
    ) {
        let settled = &live[STEREO_SETTLE_FRAMES..];
        if let Some(index) = first_stereo_divergence(settled, exported) {
            let (frame, pcm) = settled[index];
            panic!(
                "{label}: first divergence at project frame {frame}, {} frames into the segment: live [L, R] {pcm:?}, export {:?}",
                STEREO_SETTLE_FRAMES + index,
                exported.get(frame as usize)
            );
        }
        assert_stereo_half_cycles(label, settled);
    }

    /// The centered sine fixture has equal input on both channels. The
    /// unattenuated export channel is therefore an independent input reference.
    /// Predict the 2 ms gain transition in f64, including immediately after a
    /// seek or wrap, without assuming live and export have the same history.
    fn first_smoothing_mismatch(
        live: &[PlacedStereo],
        exported: &[[f32; 2]],
        reference_channel: usize,
        initial: [f64; 2],
        target: [f64; 2],
    ) -> Option<(usize, usize)> {
        live.iter().take(STEREO_SETTLE_FRAMES).enumerate().find_map(
            |(index, (frame, actual))| {
                let reference = exported[*frame as usize][reference_channel] as f64;
                if !reference.is_finite() {
                    return Some((index, reference_channel));
                }
                let decay = (-((index + 1) as f64) / 96.0).exp();
                (0..2).find_map(|channel| {
                    let gain = target[channel] + (initial[channel] - target[channel]) * decay;
                    let expected = reference * gain;
                    let tolerance = 2e-5 * reference.abs() + 1e-7;
                    (!actual[channel].is_finite()
                        || (actual[channel] as f64 - expected).abs() > tolerance)
                        .then_some((index, channel))
                })
            },
        )
    }

    fn assert_smoothing_matches(
        label: &str,
        live: &[PlacedStereo],
        exported: &[[f32; 2]],
        reference_channel: usize,
        initial: [f64; 2],
        target: [f64; 2],
    ) {
        assert!(live.len() >= STEREO_SETTLE_FRAMES);
        let peak = live.iter().take(100).fold(0.0_f32, |peak, (frame, _)| {
            peak.max(exported[*frame as usize][reference_channel].abs())
        });
        assert!(peak > 1e-3, "{label}: initial reference is silent");
        if let Some((index, channel)) =
            first_smoothing_mismatch(live, exported, reference_channel, initial, target)
        {
            panic!("{label}: smoothing mismatch at project frame {}, {index} frames after jump, channel {channel}", live[index].0);
        }
        for channel in 0..2 {
            let mut silent = live[..STEREO_SETTLE_FRAMES].to_vec();
            for (_, pcm) in silent.iter_mut().take(100) {
                pcm[channel] = 0.0;
            }
            assert!(
                first_smoothing_mismatch(&silent, exported, reference_channel, initial, target)
                    .is_some_and(|(index, found)| index < 100 && found == channel),
                "{label}: negative control must detect a silent interval on channel {channel}"
            );
        }
        let mut nonfinite = exported.to_vec();
        nonfinite[live[0].0 as usize][reference_channel] = f32::NAN;
        assert_eq!(
            first_smoothing_mismatch(live, &nonfinite, reference_channel, initial, target),
            Some((0, reference_channel)),
            "{label}: negative control must reject a nonfinite reference"
        );
    }

    /// Drives the real engine and sequencer the way Arrangement playback does
    /// and places every stereo output frame on the project timeline.
    struct StereoPlayback {
        controller: daw_engine::Controller,
        engine: daw_engine::RenderEngine,
        position: u64,
        loop_range: Option<(u64, u64)>,
        revision: u64,
    }

    impl StereoPlayback {
        fn start(studio: &mut Studio) -> Self {
            let schedule = studio.compiled_arrangement_schedule();
            let mut graph = studio.compiled_graph_with_live(true).unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&schedule));
            let (controller, engine) = daw_engine::create_engine(graph);
            let mut playback = Self {
                controller,
                engine,
                position: 0,
                loop_range: None,
                revision: 0,
            };
            playback.seek(0);
            playback.controller.immediate(EngineCommand::Play).unwrap();
            playback
        }

        /// The command `Studio::seek_to_frame` sends during playback.
        fn seek(&mut self, frame: u64) {
            self.revision += 1;
            self.controller
                .seek_arrangement(frame, self.revision)
                .unwrap();
            self.position = frame;
        }

        /// Install the studio's own loop bracket in the running engine.
        fn enable_loop(&mut self, studio: &Studio) {
            self.loop_range = studio.playback_loop_frames();
            self.controller
                .immediate(studio.arrangement_loop_command())
                .unwrap();
        }

        /// Render `frames` in uneven callbacks and return them. The engine's
        /// own transport must confirm the position after every callback.
        fn play(&mut self, frames: usize) -> Vec<PlacedStereo> {
            const CALLBACKS: [usize; 5] = [128, 37, 256, 1, 441];
            let mut played = Vec::with_capacity(frames);
            let mut buffer = [0.0_f32; 512 * 2];
            let mut left = frames;
            for size in CALLBACKS.into_iter().cycle() {
                if left == 0 {
                    break;
                }
                let take = size.min(left);
                self.engine
                    .process_interleaved(&mut buffer[..take * 2], 2);
                for frame in buffer[..take * 2].chunks_exact(2) {
                    played.push((self.position, [frame[0], frame[1]]));
                    self.position += 1;
                    if let Some((start, end)) = self.loop_range
                        && self.position == end
                    {
                        self.position = start;
                    }
                }
                left -= take;
                let telemetry = self.controller.telemetry();
                assert_eq!(
                    (
                        telemetry.project_frame.load(Ordering::Acquire),
                        telemetry.arrangement_seek_revision.load(Ordering::Acquire),
                    ),
                    (self.position, self.revision),
                    "engine transport position and applied seek"
                );
            }
            played
        }
    }

    #[test]
    fn studio_stereo_lfo_matches_export_across_tempo_meter_seek_and_loop_wrap() {
        let map = stereo_song_map();
        let meters = stereo_song_meters();
        let exported = export_stereo_song(map.clone(), &meters);
        assert_eq!(exported.len(), STEREO_SONG_FRAMES);
        let placed: Vec<PlacedStereo> = (0_u64..).zip(exported.iter().copied()).collect();
        assert_stereo_half_cycles("export", &placed);

        let mut studio = stereo_synced_studio(map, &meters);
        // Quarter-note positions, where the comparison can be exact.
        let loop_start = studio.tick_to_frame(3 * PPQ);
        let tempo_change = studio.tick_to_frame(5 * PPQ);
        let loop_end = studio.tick_to_frame(8 * PPQ);
        assert_eq!(
            (loop_start, tempo_change, loop_end),
            (72_000, 120_000, 174_000)
        );

        let mut playback = StereoPlayback::start(&mut studio);
        let opening = playback.play(56_000);
        assert_live_stereo_matches_export("linear start", &opening, &exported);
        // Nothing jumped yet, so the settling window must match as well.
        assert_eq!(first_stereo_divergence(&opening, &exported), None);

        // Forward over both changes, into 3/4 at 160 BPM.
        playback.seek(loop_end);
        let forward = playback.play(42_000);
        assert_smoothing_matches("forward seek", &forward, &exported, 1, [1.0, 1.0], [0.2, 1.0]);
        assert_live_stereo_matches_export("forward seek", &forward, &exported);

        // Loop from 4/4 at 120 BPM to 3/4 at 160 BPM. The bracket's end is on
        // the right-loud half and its start on the left-loud half, so a clock
        // that missed the wrap is on the wrong side at once.
        studio.project.arrangement_loop = Some(daw_core::ArrangementLoop {
            start: MusicalTime::from_ticks(3 * PPQ),
            end: MusicalTime::from_ticks(8 * PPQ),
            enabled: true,
        });
        assert_eq!(studio.playback_loop_frames(), Some((loop_start, loop_end)));
        playback.enable_loop(&studio);
        playback.seek(tempo_change);
        let backward = playback.play((loop_end - tempo_change) as usize);
        assert_smoothing_matches("backward seek", &backward, &exported, 1, [1.0, 1.0], [0.2, 1.0]);
        assert_live_stereo_matches_export("backward seek", &backward, &exported);
        assert_eq!(playback.position, loop_start);

        // A whole lap crosses the meter and the tempo change after a wrap.
        let first_lap = playback.play((loop_end - loop_start) as usize);
        assert_smoothing_matches("first wrap", &first_lap, &exported, 0, [0.2, 1.0], [1.0, 0.2]);
        assert_live_stereo_matches_export("lap after first wrap", &first_lap, &exported);
        let second_lap = playback.play(30_000);
        assert_smoothing_matches("second wrap", &second_lap, &exported, 0, [0.2, 1.0], [1.0, 0.2]);
        assert_live_stereo_matches_export("start after second wrap", &second_lap, &exported);
        assert_eq!(
            playback
                .controller
                .telemetry()
                .loop_wraps
                .load(Ordering::Acquire),
            2
        );
        // Both wraps start from the same settled state, so laps must also
        // agree inside the settling window that export cannot check.
        if let Some(index) = first_lap
            .iter()
            .zip(&second_lap)
            .position(|(first, second)| first != second)
        {
            panic!(
                "loop laps first diverge {index} frames after the wrap: {:?} then {:?}",
                first_lap[index], second_lap[index]
            );
        }
    }

    /// The comparison above must see a stale meter or a stale tempo on the
    /// very frame where the LFO takes the wrong branch.
    #[test]
    fn studio_stereo_comparison_pinpoints_stale_meter_and_tempo() {
        let exported = export_stereo_song(stereo_song_map(), &stereo_song_meters());
        let constant_tempo = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        for (label, stale) in [
            ("4/4 kept", export_stereo_song(stereo_song_map(), &[])),
            (
                "120 BPM kept",
                export_stereo_song(constant_tempo, &stereo_song_meters()),
            ),
        ] {
            let stale: Vec<PlacedStereo> = (0_u64..).zip(stale).collect();
            // The middle of the first 3/4 bar, 9,000 frames into a note that
            // both versions start on the same frame.
            assert_eq!(
                first_stereo_divergence(&stale, &exported),
                Some(129_000),
                "{label}"
            );
        }
    }

    #[test]
    fn studio_live_meter_change_updates_modulation_timeline() {
        use daw_core::time::{Tempo, TempoMap};
        use daw_core::{LfoSync, TimeSignature};

        let mut studio = tempo_synced_studio(
            TempoMap::new(Tempo::from_bpm(120.0).unwrap()),
            &[],
            LfoSync::Bar,
        );
        let schedule = studio.compiled_arrangement_schedule();
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(daw_engine::ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller
            .immediate(daw_engine::EngineCommand::Play)
            .unwrap();
        let mut samples = Vec::with_capacity(44_000);
        let mut buffer = [0.0_f32; 256];
        while samples.len() < 36_000 {
            let take = (36_000 - samples.len()).min(128);
            engine.process_interleaved(&mut buffer[..take * 2], 2);
            samples.extend(buffer[..take * 2].chunks_exact(2).map(|frame| frame[0]));
        }
        studio.project.time_signature = TimeSignature::new(3, 4).unwrap();
        let update = studio.meter_clock_update().unwrap();
        controller.schedule_session_scene(update).unwrap();
        while samples.len() < 44_000 {
            let take = (44_000 - samples.len()).min(128);
            engine.process_interleaved(&mut buffer[..take * 2], 2);
            samples.extend(buffer[..take * 2].chunks_exact(2).map(|frame| frame[0]));
        }
        let level = studio_timeline_rms(&samples, 42_000, 96);
        assert!(
            level < 0.01,
            "live meter change frame 42000: expected muted at 3/4 phase .583, got rms {level:.4} (stale 4/4 phase .438 is audible)"
        );
    }

    #[test]
    fn studio_live_rebuild_keeps_followed_tempo_and_export_keeps_saved_tempo() {
        use daw_core::time::{Tempo, TempoMap};
        use daw_core::{LfoSync, MusicalTime, TimeSignature};
        use daw_engine::session::{SessionLaunch, SessionSceneClockUpdate};

        let rate = 48_000;
        let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let followed = daw_engine::midi_clock::followed_map(
            &saved_map,
            MusicalTime::from_ticks(960),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
        let mut studio = tempo_synced_studio(saved_map.clone(), &[], LfoSync::Bar);
        {
            let track = &mut studio.project.tracks[0];
            let ClipKind::Midi(midi) = &mut track.clips[0].kind else {
                unreachable!()
            };
            midi.notes.push(MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 72,
                start: MusicalTime::from_ticks(1200),
                duration: MusicalTime::from_ticks(120),
                velocity: 100,
                muted: false,
            });
        }
        studio.view = View::Arrangement;
        studio.playback_view = View::Arrangement;
        let initial_schedule = studio.compiled_arrangement_schedule();
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(daw_engine::ArrangementSequencer::new(&initial_schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller
            .immediate(daw_engine::EngineCommand::Play)
            .unwrap();
        let mut samples = vec![0.0_f32; 60_100];
        let mut buffer = [0.0_f32; 128 * 2];
        let mut rendered = 0usize;
        while rendered < 24_000 {
            let take = (24_000 - rendered).min(128);
            engine.process_interleaved(&mut buffer[..take * 2], 2);
            for (dst, frame) in samples[rendered..rendered + take]
                .iter_mut()
                .zip(buffer[..take * 2].chunks_exact(2))
            {
                *dst = frame[0];
            }
            rendered += take;
        }
        assert_eq!(
            controller.telemetry().project_frame.load(Ordering::Acquire),
            24_000
        );
        let update = SessionSceneClockUpdate::new(
            11,
            24_000,
            960,
            SessionLaunch::new(0),
            &followed,
            rate,
            TimeSignature::default(),
            &[],
        )
        .unwrap()
        .external(None);
        controller.schedule_session_scene(update).unwrap();
        engine.process_interleaved(&mut buffer[..128 * 2], 2);
        for (dst, frame) in samples[rendered..rendered + 128]
            .iter_mut()
            .zip(buffer[..128 * 2].chunks_exact(2))
        {
            *dst = frame[0];
        }
        rendered += 128;
        assert_eq!(
            controller
                .telemetry()
                .external_clock_applied
                .load(Ordering::Acquire),
            11
        );
        studio.adopt_followed_map(followed.clone());

        // Insert an unrelated effect and compile/swap a live replacement.
        studio.project.tracks[0]
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
        let LiveReplacement {
            graph: mut replacement,
            schedule,
            loop_frames,
        } = studio.compile_live_replacement().unwrap();
        let followed_note = followed
            .sample_frame_at(MusicalTime::from_ticks(1200), rate)
            .unwrap();
        let saved_note = saved_map
            .sample_frame_at(MusicalTime::from_ticks(1200), rate)
            .unwrap();
        assert_ne!(followed_note, saved_note);
        assert!(
            schedule.events().iter().any(|(frame, action)| {
                *frame == followed_note
                    && matches!(
                        action.engine_command(),
                        Some(daw_engine::EngineCommand::NoteOn { note: 72, .. })
                    )
            }),
            "replacement schedule must place tick 1200 at followed frame {followed_note}, not saved {saved_note}"
        );
        replacement.set_sequencer(daw_engine::ArrangementSequencer::new(&schedule));
        replacement.set_live_arrangement_loop(loop_frames);
        assert!(controller.replace_graph_live(replacement, 1).is_ok());
        while rendered < samples.len() {
            let take = (samples.len() - rendered).min(128);
            engine.process_interleaved(&mut buffer[..take * 2], 2);
            for (dst, frame) in samples[rendered..rendered + take]
                .iter_mut()
                .zip(buffer[..take * 2].chunks_exact(2))
            {
                *dst = frame[0];
            }
            rendered += take;
        }
        controller.collect_retired();
        let level = studio_timeline_rms(&samples, 60_000, 96);
        assert!(
            level > 0.02,
            "live replacement must keep followed 60 BPM phase .438 audible, got rms {level:.4}"
        );

        // Export still compiles against the saved project map, not the followed map.
        let export_schedule = studio.compiled_arrangement_schedule();
        assert!(
            export_schedule.events().iter().any(|(frame, action)| {
                *frame == saved_note
                    && matches!(
                        action.engine_command(),
                        Some(daw_engine::EngineCommand::NoteOn { note: 72, .. })
                    )
            }),
            "export schedule must keep saved 120 BPM frame {saved_note}"
        );
        let mut compiled_export = studio.compiled_plugin_export_graph().unwrap();
        compiled_export
            .graph
            .set_sequencer(daw_engine::ArrangementSequencer::new(&export_schedule));
        let exported = render_export_graph(compiled_export.graph, 60_100);
        let export_level = studio_timeline_rms(&exported, 60_000, 96);
        assert!(
            export_level < 0.01,
            "export must keep saved 120 BPM phase .625 muted, got rms {export_level:.4}"
        );

        // Equivalent resident and streamed clips at tick 1920 must both start
        // on the followed map's frame, not saved frame 48,000.
        let saved_audio_start = saved_map
            .sample_frame_at(MusicalTime::from_ticks(1_920), rate)
            .unwrap();
        let followed_audio_start = followed
            .sample_frame_at(MusicalTime::from_ticks(1_920), rate)
            .unwrap();
        assert_eq!(saved_audio_start, 48_000);
        assert_ne!(followed_audio_start, saved_audio_start);
        let dir = std::env::temp_dir().join(format!(
            "rusty-followed-tempo-audio-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let wav_path = dir.join("followed-audio.wav");
        {
            let mut wav = hound::WavWriter::create(
                &wav_path,
                hound::WavSpec {
                    channels: 2,
                    sample_rate: rate,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                },
            )
            .unwrap();
            for _ in 0..120_000 {
                wav.write_sample(8_000_i16).unwrap();
                wav.write_sample(-8_000_i16).unwrap();
            }
            wav.finalize().unwrap();
        }
        let mut audio_outputs = Vec::new();
        for streaming in [false, true] {
            let mut audio_studio = Studio::with_sample_rate(rate);
            audio_studio.project =
                Project::new("Followed audio", Tempo::from_bpm(120.0).unwrap());
            audio_studio.project.tempo_map = saved_map.clone();
            audio_studio.project.metronome_enabled = false;
            audio_studio.view = View::Arrangement;
            audio_studio.playback_view = View::Arrangement;
            audio_studio.media_loader = MediaLoader::new(
                dir.join(format!("cache-{streaming}")),
                streaming,
            )
            .with_resident_threshold(0);
            audio_studio.decode_cached(&wav_path).unwrap();
            assert_eq!(
                matches!(
                    audio_studio.media[&wav_path].asset.as_ref(),
                    AudioAsset::Streamed(_)
                ),
                streaming
            );
            let mut track = Track::new(1, "Audio", TrackKind::Audio);
            track.clips.push(Clip {
                id: 50,
                start: MusicalTime::from_ticks(1_920),
                duration: MusicalTime::from_ticks(480),
                kind: ClipKind::Audio(AudioClip::new(wav_path.clone())),
                scale_override: None,
                envelopes: Vec::new(),
                session_capture: None,
                take_id: None,
                groove: None,
                color: None,
            });
            audio_studio.project.tracks.push(track);
            audio_studio.selected_track = Some(1);
            audio_studio.adopt_followed_map(followed.clone());
            let mut graph = audio_studio.compiled_graph().unwrap();
            let saved_frames: Vec<_> = (saved_audio_start - 8..saved_audio_start + 8)
                .map(|position| {
                    let frame = graph.render_frame(position);
                    (frame.left.to_bits(), frame.right.to_bits())
                })
                .collect();
            assert!(
                saved_frames.iter().all(|bits| *bits == (0, 0)),
                "streaming={streaming}: tick 1920 must not start on saved frame {saved_audio_start}"
            );
            let followed_frames: Vec<_> = (followed_audio_start - 8..followed_audio_start + 24)
                .map(|position| {
                    let frame = graph.render_frame(position);
                    (frame.left.to_bits(), frame.right.to_bits())
                })
                .collect();
            let onset = followed_frames
                .iter()
                .position(|bits| *bits != (0, 0))
                .map(|index| followed_audio_start - 8 + index as u64);
            assert_eq!(
                onset,
                Some(followed_audio_start),
                "streaming={streaming}: tick 1920 must start on followed frame {followed_audio_start}"
            );
            audio_outputs.push((saved_frames, followed_frames));
        }
        assert_eq!(
            audio_outputs[0], audio_outputs[1],
            "streamed clip onset/samples must match resident under followed tempo"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn studio_live_rebuild_defers_for_pending_external_clock_and_reconciles() {
        use daw_core::time::{Tempo, TempoMap};
        use daw_core::{LfoSync, MusicalTime};

        let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let followed = daw_engine::midi_clock::followed_map(
            &saved_map,
            MusicalTime::from_ticks(960),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
        let saved_note = saved_map
            .sample_frame_at(MusicalTime::from_ticks(1200), 48_000)
            .unwrap();
        let followed_note = followed
            .sample_frame_at(MusicalTime::from_ticks(1200), 48_000)
            .unwrap();
        let has_note_at = |schedule: &daw_engine::ArrangementSchedule, frame: u64| {
            schedule.events().iter().any(|(at, action)| {
                *at == frame
                    && matches!(
                        action.engine_command(),
                        Some(daw_engine::EngineCommand::NoteOn { note: 72, .. })
                    )
            })
        };
        let studio_with_note = || {
            let mut studio = tempo_synced_studio(saved_map.clone(), &[], LfoSync::Bar);
            let track = &mut studio.project.tracks[0];
            let ClipKind::Midi(midi) = &mut track.clips[0].kind else {
                unreachable!()
            };
            midi.notes.push(MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 72,
                start: MusicalTime::from_ticks(1200),
                duration: MusicalTime::from_ticks(120),
                velocity: 100,
                muted: false,
            });
            studio.view = View::Arrangement;
            studio.playback_view = View::Arrangement;
            studio.playing = true;
            studio
        };

        // Pending update not yet observed by the UI: do not compile a stale
        // replacement while the renderer may apply the followed clock.
        let mut studio = studio_with_note();
        studio.external_clock.pending = Some(PendingExternalClock {
            ticket: 11,
            map: followed.clone(),
            schedule: None,
            frame: 35_975,
        });
        studio.project.tracks[0]
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
        let compiles = studio.graph_compiles;
        assert!(studio.live_rebuild(), "pending clock must defer the live rebuild");
        assert!(studio.fx_rebuild_pending);
        assert_eq!(studio.graph_compiles, compiles, "no stale graph compile");
        assert!(!studio.live_swap_pending);

        // Rejection keeps the saved map.
        assert!(!studio.settle_external_clock(0, 11, 0));
        assert!(studio.external_clock.pending.is_none());
        studio.fx_rebuild_pending = false;
        let rejected = studio.compile_live_replacement().unwrap();
        assert!(
            has_note_at(&rejected.schedule, saved_note),
            "rejected clock update must compile against saved map {saved_note}"
        );

        // Acceptance uses the followed map once reconciled.
        studio.external_clock.pending = Some(PendingExternalClock {
            ticket: 12,
            map: followed.clone(),
            schedule: None,
            frame: 35_975,
        });
        assert!(studio.live_rebuild());
        assert!(studio.fx_rebuild_pending);
        assert!(!studio.settle_external_clock(12, 0, 0));
        assert_eq!(studio.external_clock.applied, Some(followed));
        let accepted = studio.compile_live_replacement().unwrap();
        assert!(
            has_note_at(&accepted.schedule, followed_note),
            "accepted clock update must compile against followed map {followed_note}, not saved {saved_note}"
        );
    }

    #[test]
    fn studio_schedule_refresh_defers_for_pending_external_clock_and_uses_confirmed_map() {
        use daw_core::time::{Tempo, TempoMap};
        use daw_core::{LfoSync, MusicalTime};

        let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let followed = daw_engine::midi_clock::followed_map(
            &saved_map,
            MusicalTime::from_ticks(960),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
        let saved_note = saved_map
            .sample_frame_at(MusicalTime::from_ticks(1200), 48_000)
            .unwrap();
        let followed_note = followed
            .sample_frame_at(MusicalTime::from_ticks(1200), 48_000)
            .unwrap();
        let has_note_at = |schedule: &daw_engine::ArrangementSchedule, frame: u64| {
            schedule.events().iter().any(|(at, action)| {
                *at == frame
                    && matches!(
                        action.engine_command(),
                        Some(daw_engine::EngineCommand::NoteOn { note: 72, .. })
                    )
            })
        };
        let mut studio = tempo_synced_studio(saved_map, &[], LfoSync::Bar);
        {
            let track = &mut studio.project.tracks[0];
            let ClipKind::Midi(midi) = &mut track.clips[0].kind else {
                unreachable!()
            };
            midi.notes.push(MidiNote {
                expression: None,
                step: Default::default(),
                pitch: 72,
                start: MusicalTime::from_ticks(1200),
                duration: MusicalTime::from_ticks(120),
                velocity: 100,
                muted: false,
            });
        }
        studio.view = View::Arrangement;
        studio.playback_view = View::Arrangement;
        studio.playing = true;
        studio.schedule = studio.compiled_arrangement_schedule();
        assert!(has_note_at(&studio.schedule, saved_note));

        studio.external_clock.pending = Some(PendingExternalClock {
            ticket: 21,
            map: followed.clone(),
            schedule: None,
            frame: 35_975,
        });
        studio.refresh_arrangement_schedule();
        assert!(studio.schedule_refresh_pending);
        assert!(has_note_at(&studio.schedule, saved_note), "stale schedule kept while pending");

        // Rejection compiles the saved map.
        assert!(!studio.settle_external_clock(0, 21, 0));
        assert!(studio.external_clock.pending.is_none());
        let rejected = studio.compiled_playback_schedule();
        assert!(has_note_at(&rejected, saved_note));

        // Acceptance compiles the confirmed followed map.
        studio.external_clock.pending = Some(PendingExternalClock {
            ticket: 22,
            map: followed.clone(),
            schedule: None,
            frame: 35_975,
        });
        studio.schedule_refresh_pending = false;
        studio.refresh_arrangement_schedule();
        assert!(studio.schedule_refresh_pending);
        assert!(!studio.settle_external_clock(22, 0, 0));
        assert_eq!(studio.external_clock.applied, Some(followed));
        let accepted = studio.compiled_playback_schedule();
        assert!(
            has_note_at(&accepted, followed_note),
            "confirmed schedule must place tick 1200 at followed frame {followed_note}, not saved {saved_note}"
        );
    }

    #[test]
    fn accepted_external_schedule_replaces_the_comparison_cache() {
        use daw_core::time::{Tempo, TempoMap};
        use daw_core::{
            AutomationLane, AutomationPoint, AutomationSegment, AutomationTarget, MusicalTime,
        };

        let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let followed = daw_engine::midi_clock::followed_map(
            &saved_map,
            MusicalTime::from_ticks(960),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks.clear();
        studio.project.tempo_map = saved_map.clone();
        studio.project.master.automation.clear();
        let mut lane = AutomationLane::new(AutomationTarget::MasterVolume);
        lane.points = vec![
            AutomationPoint {
                time: MusicalTime::ZERO,
                value: 0.5,
                segment: AutomationSegment::Linear,
            },
            AutomationPoint {
                time: MusicalTime::from_ticks(1441),
                value: 0.5,
                segment: AutomationSegment::Linear,
            },
        ];
        studio.project.master.automation.push(lane);
        studio.view = View::Arrangement;
        studio.playback_view = View::Arrangement;
        studio.playing = true;
        let saved_schedule = studio.compiled_arrangement_schedule();
        let saved_endpoint = saved_map
            .sample_frame_at(MusicalTime::from_ticks(1441), 48_000)
            .unwrap();
        let followed_endpoint = followed
            .sample_frame_at(MusicalTime::from_ticks(1441), 48_000)
            .unwrap();
        let edited_endpoint = followed
            .sample_frame_at(MusicalTime::from_ticks(1201), 48_000)
            .unwrap();
        assert_eq!(saved_endpoint, 36_025);
        assert_eq!(followed_endpoint, 48_025);
        assert_eq!(edited_endpoint, saved_endpoint);
        let endpoint = |schedule: &daw_engine::ArrangementSchedule| {
            schedule
                .curves()
                .iter()
                .find_map(|curve| curve.points.last().map(|point| point.0))
                .unwrap()
        };
        assert_eq!(endpoint(&saved_schedule), saved_endpoint);

        studio.adopt_followed_map(followed.clone());
        let projected_schedule = studio.compiled_playback_schedule();
        assert_eq!(endpoint(&projected_schedule), followed_endpoint);
        studio.external_clock.applied = None;
        studio.schedule = saved_schedule;
        studio.external_clock.pending = Some(PendingExternalClock {
            ticket: 31,
            map: followed.clone(),
            schedule: Some(projected_schedule.clone()),
            frame: 0,
        });
        assert!(!studio.settle_external_clock(31, 0, 0));
        assert_eq!(studio.external_clock.applied, Some(followed.clone()));
        assert_eq!(studio.schedule, projected_schedule);
        assert_eq!(endpoint(&studio.schedule), followed_endpoint);

        studio.project.master.automation[0].points[1].time = MusicalTime::from_ticks(1201);
        let edited = studio.compiled_playback_schedule();
        assert_eq!(endpoint(&edited), edited_endpoint);
        assert_ne!(
            edited, studio.schedule,
            "accepted schedule cache must not suppress the edited replacement"
        );
    }

    #[test]
    fn unreachable_external_clock_update_is_rejected_and_pending_edits_drain() {
        use daw_core::time::{Tempo, TempoMap};
        use daw_core::{ArrangementLoop, LfoSync, MusicalTime, TimeSignature};
        use daw_engine::session::{SessionLaunch, SessionSceneClockUpdate};
        use std::sync::atomic::Ordering;

        let saved_map = TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        let followed = daw_engine::midi_clock::followed_map(
            &saved_map,
            MusicalTime::from_ticks(960),
            Tempo::from_bpm(60.0).unwrap(),
        )
        .unwrap();
        let mut studio = tempo_synced_studio(saved_map, &[], LfoSync::Bar);
        studio.view = View::Arrangement;
        studio.playback_view = View::Arrangement;
        studio.playing = true;
        studio.project.arrangement_loop = Some(ArrangementLoop {
            start: MusicalTime::ZERO,
            end: MusicalTime::from_ticks(3840),
            enabled: true,
        });
        studio.display_loop = Some((0, 96_000));
        assert!(!studio.external_update_reachable(98_000, 95_000));
        assert!(studio.external_update_reachable(4_000, 100));

        let schedule = studio.compiled_arrangement_schedule();
        let mut graph = studio.compiled_graph_with_live(false).unwrap();
        graph.set_sequencer(daw_engine::ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller
            .immediate(daw_engine::EngineCommand::Play)
            .unwrap();
        controller
            .immediate(daw_engine::EngineCommand::SetArrangementLoop {
                start: 0,
                end: 96_000,
                enabled: true,
            })
            .unwrap();
        let mut buffer = [0.0_f32; 128 * 2];
        let mut rendered = 0usize;
        while rendered < 95_000 {
            let take = (95_000 - rendered).min(128);
            engine.process_interleaved(&mut buffer[..take * 2], 2);
            rendered += take;
        }
        assert_eq!(
            controller.telemetry().project_frame.load(Ordering::Acquire),
            95_000
        );
        let update = SessionSceneClockUpdate::new(
            7,
            98_000,
            3840,
            SessionLaunch::new(0),
            &followed,
            48_000,
            TimeSignature::default(),
            &[],
        )
        .unwrap()
        .external(None);
        controller.schedule_session_scene(update).unwrap();
        studio.external_clock.pending = Some(PendingExternalClock {
            ticket: 7,
            map: followed,
            schedule: None,
            frame: 98_000,
        });
        for _ in 0..20 {
            engine.process_interleaved(&mut buffer, 2);
        }
        let telemetry = controller.telemetry();
        assert_eq!(
            telemetry.external_clock_rejected.load(Ordering::Acquire),
            0,
            "unreachable update must still be waiting before cancellation"
        );
        let now = telemetry.project_frame.load(Ordering::Acquire);
        assert!(
            studio.settle_external_clock(
                telemetry.external_clock_applied.load(Ordering::Acquire),
                telemetry.external_clock_rejected.load(Ordering::Acquire),
                now,
            ),
            "target beyond the loop end must be cancelled"
        );
        controller.cancel_external_clock();
        for _ in 0..4 {
            engine.process_interleaved(&mut buffer, 2);
        }
        assert_eq!(
            telemetry.external_clock_rejected.load(Ordering::Acquire),
            7,
            "cancelled ticket must settle as rejected"
        );
        assert!(!studio.settle_external_clock(
            telemetry.external_clock_applied.load(Ordering::Acquire),
            telemetry.external_clock_rejected.load(Ordering::Acquire),
            telemetry.project_frame.load(Ordering::Acquire),
        ));
        assert!(studio.external_clock.pending.is_none());

        // Both deferred edits drain once the pending ticket settles. Without
        // an audio device, flush clears the flags and the production compile
        // helpers accept the effect edit and the Loop-off edit.
        studio.project.tracks[0]
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Eq3));
        studio.project.arrangement_loop = None;
        studio.fx_rebuild_pending = true;
        studio.schedule_refresh_pending = true;
        studio.playing = false;
        studio.flush_pending_edits(false);
        assert!(!studio.fx_rebuild_pending);
        assert!(!studio.schedule_refresh_pending);
        let replacement = studio.compile_live_replacement().unwrap();
        assert!(replacement.graph.node_keys().len() > 2);
        assert!(studio.playback_loop_frames().is_none());
        let _ = studio.compiled_playback_schedule();
    }

    #[test]
    fn disabled_stepped_knob_ignores_wheel_and_drag_until_reenabled() {
        let ctx = eg_test_context();
        let mut studio = single_effect_studio(BuiltinEffectKind::AutoPan);
        studio.midi_take = Some(MidiTake::new(
            1,
            0,
            48_000,
            daw_core::TempoMap::default(),
        ));
        let output = chain_frame(&ctx, &mut studio, Vec::new());
        let mode = knob_center(&output, "mode");
        for _ in 0..30 {
            let _ = chain_frame(
                &ctx,
                &mut studio,
                vec![egui::Event::PointerMoved(mode), wheel_event(-1.0)],
            );
        }
        assert_eq!(
            studio.project.tracks[0].effects[0].beat.auto_pan.mode,
            daw_core::AutoPanMode::Pan,
            "disabled stepped knob ignores wheel input"
        );
        let down = egui::Event::PointerButton {
            pos: mode,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = chain_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(mode), down],
        );
        let mut pos = mode;
        for _ in 0..30 {
            pos.y += 4.0;
            let _ = chain_frame(
                &ctx,
                &mut studio,
                vec![egui::Event::PointerMoved(pos)],
            );
        }
        assert_eq!(
            studio.project.tracks[0].effects[0].beat.auto_pan.mode,
            daw_core::AutoPanMode::Pan,
            "disabled stepped knob ignores drag input"
        );
        let up = egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = chain_frame(
            &ctx,
            &mut studio,
            vec![egui::Event::PointerMoved(pos), up],
        );
        studio.midi_take = None;
        let _ = chain_frame(&ctx, &mut studio, Vec::new());
        for _ in 0..30 {
            let _ = chain_frame(
                &ctx,
                &mut studio,
                vec![egui::Event::PointerMoved(mode), wheel_event(-1.0)],
            );
        }
        assert_eq!(
            studio.project.tracks[0].effects[0].beat.auto_pan.mode,
            daw_core::AutoPanMode::Tremolo,
            "re-enabled stepped knob still accepts sustained wheel input"
        );
    }
}
