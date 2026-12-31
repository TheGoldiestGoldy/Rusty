// SPDX-License-Identifier: GPL-3.0-or-later
// Rusty's built-in instruments PNO-1, EPN-1, SYN-1 and FM-1 (Rust ports of
// Paul Kellett's MIT-licensed mda Piano, ePiano, JX10 and DX10): Library rows,
// track assignment and the Ember/Grid device panel.
//
// The panel follows the LNF-1 chassis language: a light device body inside the
// black DAW, a black dot-matrix LCD, light knobs whose value arcs glow ember,
// and numbered page keys. Parameter edits go straight to the device's
// lock-free store, so knobs are heard while dragging with no graph rebuild.

use super::*;

const NATIVE_INK: Color32 = EG_CHASSIS_INK;
const NATIVE_DIM: Color32 = Color32::from_rgb(111, 108, 102);
const NATIVE_EDGE: Color32 = Color32::from_rgb(189, 186, 178);

/// Saved values for `kind`, falling back to the stored preset name and then
/// to the first factory preset. Always returns exactly one value per
/// parameter.
pub(super) fn native_values_for(instrument: &BuiltinInstrument, kind: BuiltinKind) -> Vec<f32> {
    match instrument.native_params.as_deref() {
        // Preserve the named LDR-3 patch's defaults for a partial bank, just
        // as the automation editor does for an absent parameter.
        Some(values) if kind == BuiltinKind::Ladder && values.len() < kind.param_count() => {
            let mut result = kind.sanitize(values);
            if let Some(preset) = kind.preset_index(&instrument.preset) {
                result[values.len()..]
                    .copy_from_slice(&kind.presets()[preset].values[values.len()..]);
            }
            result
        }
        Some(values) => kind.sanitize(values),
        None => kind.preset_index(&instrument.preset).map_or_else(
            || kind.default_values(),
            |index| kind.presets()[index].values.to_vec(),
        ),
    }
}

/// Text for the dot-matrix LCD: upper case, unsupported characters blanked.
fn lcd_text(text: &str, max: usize) -> String {
    text.chars()
        .map(|ch| {
            let upper = ch.to_ascii_uppercase();
            if upper == ' ' || eg_glyph(upper).iter().any(|row| *row != 0) {
                upper
            } else {
                ' '
            }
        })
        .take(max)
        .collect()
}

/// Display state for one device panel, kept per track.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct NativePanelState {
    pub(super) page: usize,
    /// Parameter last touched, shown large on the LCD.
    pub(super) focus: Option<usize>,
}

/// Display and controls side by side, or stacked where they don't fit, as in
/// the devices window.
pub(super) fn native_columns(ui: &egui::Ui, needed: f32) -> egui::Layout {
    if ui.available_width() >= needed {
        egui::Layout::left_to_right(egui::Align::TOP)
    } else {
        egui::Layout::top_down(egui::Align::Min)
    }
}

/// The display and pages; the knobs and keys sit to their right.
const NATIVE_LEFT_WIDTH: f32 = 420.0;

impl Studio {
    /// The Rusty native device on `track_id`, if any.
    pub(super) fn native_device_of(
        &self,
        track_id: u64,
    ) -> Option<(BuiltinKind, Vec<f32>, String)> {
        let instrument = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id && track.kind == TrackKind::Midi)?
            .instrument
            .as_ref()?;
        let kind = BuiltinKind::from_bank(&instrument.bank)?;
        Some((
            kind,
            native_values_for(instrument, kind),
            instrument.preset.clone(),
        ))
    }

    /// Put `kind` with factory preset `preset` on the selected MIDI track, or
    /// on a new MIDI track when none is selected.
    pub(super) fn assign_native_device(&mut self, kind: BuiltinKind, preset: usize) {
        if self.audio_take_active() {
            self.status = "finish the take before changing instruments".into();
            return;
        }
        let track_id = match self.selected_track.filter(|id| {
            self.project
                .tracks
                .iter()
                .any(|track| track.id == *id && track.kind == TrackKind::Midi)
        }) {
            Some(id) => id,
            None => {
                self.add_midi_track();
                let Some(id) = self.selected_track else {
                    return;
                };
                id
            }
        };
        if !self.can_assign_flat_instrument(track_id) {
            return;
        }
        let preset = &kind.presets()[preset.min(kind.presets().len() - 1)];
        let values = preset.values.to_vec();
        if let Some(track) = self.project.track_mut(track_id) {
            track.instrument = Some(BuiltinInstrument::native(kind.bank(), preset.name, values));
            // The graph gives a live instrument priority over the built-in
            // source. Keep its saved state, bypass it and leave inserts alone.
            if let Some(plugin) = track.live_clap_mut() {
                plugin.enabled = false;
            }
        }
        self.native_panels
            .insert(track_id, NativePanelState::default());
        self.soundfont_rebuild_pending = true;
        self.dirty = true;
        self.arrange_drag.held_channel = None;
        self.device_tab = DeviceTab::Native;
        self.show_devices = true;
        self.status = format!(
            "{} {} on the track. play the keyboard below or press space",
            kind.code(),
            preset.name
        );
    }

    /// Store new values for the device on `track_id` and send them to the
    /// running instrument. `preset` renames the starting preset.
    pub(super) fn set_native_values(
        &mut self,
        track_id: u64,
        values: &[f32],
        preset: Option<&str>,
    ) {
        let Some(track) = self.project.track_mut(track_id) else {
            return;
        };
        let Some(instrument) = track.instrument.as_mut() else {
            return;
        };
        instrument.native_params = Some(values.to_vec());
        if let Some(name) = preset {
            instrument.preset = name.to_string();
        }
        self.presets
            .current
            .remove(&(track_id, daw_core::INSTRUMENT_DEVICE));
        self.instrument_handles
            .publish_native((track_id, instrument.uid), values);
        self.dirty = true;
    }

    /// Library rows for the native devices. Clicking a row or preset auditions
    /// its generated preview; dragging carries the device onto a track.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn native_instrument_browser(
        &self,
        ui: &mut egui::Ui,
        query: &str,
        selected: Option<&str>,
        select: &mut Option<String>,
        preview: &mut Option<(BuiltinKind, usize)>,
        mark: &mut Option<MarkAction>,
        visible: &mut Vec<(String, LibraryItem)>,
    ) {
        let query = query.to_lowercase();
        let idle = !self.audio_take_present() && !self.midi_take_present();
        for kind in BuiltinKind::ALL {
            let Some(device) = daw_core::native_device(kind.bank()) else {
                continue;
            };
            let device_id = format!("native-device:{}", kind.bank());
            let device_matches = self.library_text_matches(
                &device_id,
                &format!("{} {} {}", device.name, kind.role(), device.summary),
                &query,
            );
            let presets: Vec<(usize, &str)> = kind
                .presets()
                .iter()
                .enumerate()
                .filter(|(_, preset)| {
                    // By name, so marks stay put if presets are reordered.
                    let id = format!("native-preset:{}:{}", kind.bank(), preset.name);
                    self.library_shows(&id)
                        && (device_matches || self.library_text_matches(&id, preset.name, &query))
                })
                .map(|(index, preset)| (index, preset.name))
                .collect();
            if presets.is_empty() && !(device_matches && self.library_shows(&device_id)) {
                continue;
            }
            let row = eg_list_row(
                ui,
                EgGlyph::Keys,
                &marked_name(&self.library.marks, &device_id, &format!("{}  {}", device.name, kind.role().to_lowercase())),
                "DRAG",
                selected == Some(device_id.as_str()),
                idle,
            )
            .on_hover_text(format!(
                "{} · {} presets · click to audition, or drag it onto a midi track or empty space to load it",
                device.summary,
                kind.presets().len()
            ))
            .on_disabled_hover_text("finish the active take to change instruments.");
            row.dnd_set_drag_payload(LibraryItem::Device(kind, 0));
            paint_row_marks(ui, &row, &self.library.marks, &device_id);
            eg_context_menu(&row, "instrument", device.name, |ui| {
                mark_menu(ui, &self.library.marks, &device_id, true, mark);
            });
            if selected == Some(device_id.as_str()) && self.library.scroll_to_selected {
                row.scroll_to_me(Some(egui::Align::Center));
            }
            visible.push((device_id.clone(), LibraryItem::Device(kind, 0)));
            if row.secondary_clicked() {
                *select = Some(device_id);
            } else if row.clicked() {
                *select = Some(device_id);
                *preview = Some((kind, 0));
            }
            // Searching opens the preset list so matching patches show.
            let force_open =
                (!query.is_empty() || self.library.filter.marks_only()).then_some(true);
            let fold = egui::Id::new(("native_presets", kind.bank()));
            if eg_disclosure_row(ui, fold, "presets", presets.len(), force_open) {
                for (index, name) in presets {
                    let preset_id = format!("native-preset:{}:{name}", kind.bank());
                    let preset = eg_row(
                        ui,
                        EgRow {
                            glyph: EgGlyph::Dots,
                            name: &marked_name(&self.library.marks, &preset_id, name),
                            tag: "",
                            selected: selected == Some(preset_id.as_str()),
                            enabled: idle,
                            nested: true,
                            progress: None,
                        },
                    )
                    .on_hover_text(format!(
                        "preview {} {name}; drag onto a midi track to load it",
                        device.name
                    ));
                    preset.dnd_set_drag_payload(LibraryItem::Device(kind, index));
                    paint_row_marks(ui, &preset, &self.library.marks, &preset_id);
                    eg_context_menu(&preset, "preset", name, |ui| {
                        mark_menu(ui, &self.library.marks, &preset_id, true, mark);
                    });
                    if selected == Some(preset_id.as_str()) && self.library.scroll_to_selected {
                        preset.scroll_to_me(Some(egui::Align::Center));
                    }
                    visible.push((preset_id.clone(), LibraryItem::Device(kind, index)));
                    if preset.secondary_clicked() {
                        *select = Some(preset_id);
                    } else if preset.clicked() {
                        *select = Some(preset_id);
                        *preview = Some((kind, index));
                    }
                }
            }
        }
    }

    /// The Built-in device tab.
    pub(super) fn draw_native_device(&mut self, ui: &mut egui::Ui) {
        let Some(track_id) = self.displayed_channel() else {
            ui.weak("select a midi track, or pick an instrument below to make one.");
            self.draw_native_picker(ui, None);
            return;
        };
        let Some((kind, mut values, preset_name)) = self.native_device_of(track_id) else {
            ui.weak("this track has no built-in instrument. pick one to load it here.");
            self.draw_native_picker(ui, Some(track_id));
            return;
        };
        if kind == BuiltinKind::June {
            self.june_card(ui, track_id, &mut values, &preset_name);
            return;
        }
        let mut state = self
            .native_panels
            .get(&track_id)
            .copied()
            .unwrap_or_default();
        state.page = state.page.min(kind.pages().len() - 1);
        let preset_index = kind.preset_index(&preset_name);
        let edited = preset_index.is_some_and(|index| {
            kind.presets()[index]
                .values
                .iter()
                .zip(&values)
                .any(|(a, b)| (a - b).abs() > 1.0e-4)
        });
        let mut changed = false;
        let values_before = values.clone();
        let mut load_preset = None;
        if kind == BuiltinKind::Tines {
            load_preset =
                self.tines_panel(ui, track_id, &mut values, &mut state, preset_index, edited);
            changed = values != values_before;
        } else if kind == BuiltinKind::Ladder {
            load_preset = ui
                .push_id(("ladder", track_id), |ui| {
                    self.ladder_face(ui, track_id, &mut state, &mut values, &preset_name, edited)
                })
                .inner;
            changed = values != values_before;
        } else {
            let credit = kind.credit();
            egui::Frame::new()
                .fill(EG_CHASSIS)
                .stroke(Stroke::new(1.0_f32, NATIVE_EDGE))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (led, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                        eg_led(ui.painter(), led.center(), true, EG_EMBER);
                        ui.label(
                            egui::RichText::new(kind.code())
                                .font(eg_display(15.0))
                                .color(NATIVE_INK),
                        );
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "{} · NATIVE · {} VOICES",
                                kind.role().to_uppercase(),
                                kind.voices()
                            ))
                            .font(eg_mono(9.0))
                            .color(NATIVE_DIM),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if let Some(upstream) = credit.upstream {
                                ui.label(
                                egui::RichText::new(format!(
                                    "after {upstream} · {}",
                                    credit.licence
                                ))
                                .font(eg_mono(9.0))
                                .color(NATIVE_DIM),
                            )
                            .on_hover_text(format!(
                                "rust port of {upstream} by {}, {} licence. see help > licences.",
                                credit.authors, credit.licence
                            ));
                            }
                        });
                    });
                    ui.add_space(6.0);
                    let gap = ui.spacing().item_spacing.y;
                    ui.with_layout(native_columns(ui, 990.0), |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(NATIVE_LEFT_WIDTH.min(ui.available_width()));
                            ui.spacing_mut().item_spacing.y = gap;
                            let lcd_response = draw_native_lcd(
                                ui,
                                kind,
                                &values,
                                preset_index,
                                &preset_name,
                                edited,
                                state,
                            );
                            if let Some(step) = lcd_response {
                                let count = kind.presets().len();
                                let current = preset_index.unwrap_or(0);
                                load_preset =
                                    Some((current + count).wrapping_add_signed(step) % count);
                            }
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                for (index, page) in kind.pages().iter().enumerate() {
                                    let label = format!("{} {}", index + 1, page.label);
                                    if eg_key(
                                        ui,
                                        ("native_page", index),
                                        Vec2::new(76.0, 26.0),
                                        &label,
                                        state.page == index,
                                        EgKeyStyle::Toggle,
                                    )
                                    .on_hover_text(format!("show the {} controls", page.label))
                                    .clicked()
                                    {
                                        state.page = index;
                                    }
                                }
                            });
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                egui::ComboBox::from_id_salt(("native_preset_menu", track_id))
                                .width(170.0)
                                .selected_text(preset_name.as_str())
                                .show_ui(ui, |ui| {
                                    eg_menu_body(ui);
                                    for (index, preset) in kind.presets().iter().enumerate() {
                                        if ui
                                            .selectable_label(
                                                preset_index == Some(index),
                                                preset.name,
                                            )
                                            .clicked()
                                        {
                                            load_preset = Some(index);
                                        }
                                    }
                                })
                                .response
                                .on_hover_text(
                                    "factory presets. loading one replaces the current settings",
                                );
                            });
                        });
                        ui.add_space(14.0);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = gap;
                            let page = kind.pages()[state.page];
                            ui.horizontal(|ui| {
                                for (slot, &param) in page.params.iter().enumerate() {
                                    let spec = kind.specs()[param];
                                    let reset = preset_index
                                        .map_or(kind.presets()[0].values[param], |index| {
                                            kind.presets()[index].values[param]
                                        });
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(64.0, 92.0),
                                        egui::Layout::top_down(egui::Align::Center),
                                        |ui| {
                                            ui.set_width(64.0);
                                            if draw_native_knob(
                                                ui,
                                                slot,
                                                spec,
                                                &mut values[param],
                                                reset,
                                            ) {
                                                changed = true;
                                                state.focus = Some(param);
                                            }
                                        },
                                    );
                                }
                            });
                            ui.separator();
                            self.draw_lnf1_keyboard(ui);
                        });
                    });
                });
        }
        if let Some(index) = load_preset {
            let preset = &kind.presets()[index];
            self.set_native_values(track_id, preset.values, Some(preset.name));
            state.focus = None;
            self.status = format!("{} preset: {}", kind.code(), preset.name);
        } else if changed {
            self.set_native_values(track_id, &values, None);
            // A moved device knob is a confirmed gesture: write its lane.
            let instrument = self
                .project
                .tracks
                .iter()
                .find(|track| track.id == track_id)
                .and_then(|track| track.instrument.as_ref())
                .cloned();
            if let Some(instrument) = instrument {
                for (param, (before, after)) in values_before.iter().zip(&values).enumerate() {
                    if before != after
                        && let Some(info) =
                            daw_core::params::instrument_param_info(&instrument, param as u16)
                    {
                        let target = AutomationTarget::DeviceParam {
                            device_uid: instrument.uid,
                            param: info.index,
                        };
                        self.automation_knob_change(track_id, target, info.normalize(*after));
                    }
                }
            }
        }
        self.native_panels.insert(track_id, state);
    }

    /// Device cards for a track with no built-in instrument.
    fn draw_native_picker(&mut self, ui: &mut egui::Ui, target: Option<u64>) {
        ui.add_space(6.0);
        let mut chosen = None;
        ui.horizontal_wrapped(|ui| {
            for kind in BuiltinKind::ALL {
                let Some(device) = daw_core::native_device(kind.bank()) else {
                    continue;
                };
                let (rect, response) =
                    ui.allocate_exact_size(Vec2::new(160.0, 84.0), Sense::click());
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 6.0, EG_CHASSIS);
                painter.rect_stroke(
                    rect,
                    6.0,
                    Stroke::new(
                        1.0_f32,
                        if response.hovered() {
                            EG_EMBER
                        } else {
                            NATIVE_EDGE
                        },
                    ),
                    egui::StrokeKind::Inside,
                );
                eg_led(
                    &painter,
                    rect.left_top() + Vec2::new(12.0, 14.0),
                    response.hovered(),
                    EG_EMBER,
                );
                painter.text(
                    rect.left_top() + Vec2::new(22.0, 6.0),
                    egui::Align2::LEFT_TOP,
                    device.name,
                    eg_display(14.0),
                    NATIVE_INK,
                );
                painter.text(
                    rect.left_top() + Vec2::new(12.0, 30.0),
                    egui::Align2::LEFT_TOP,
                    kind.role().to_uppercase(),
                    eg_mono(9.0),
                    NATIVE_DIM,
                );
                painter.text(
                    rect.left_bottom() + Vec2::new(12.0, -10.0),
                    egui::Align2::LEFT_BOTTOM,
                    format!("{} PRESETS", kind.presets().len()),
                    eg_mono(9.0),
                    NATIVE_DIM,
                );
                if response.on_hover_text(device.summary).clicked() {
                    chosen = Some(kind);
                }
            }
        });
        if let Some(kind) = chosen {
            self.load_native_device(target, kind.bank());
        }
    }
}

/// The black LCD: preset number and name in dot matrix, the focused
/// parameter, and a bar graph of the visible page. Returns -1 or +1 when the
/// preset arrows are clicked.
fn draw_native_lcd(
    ui: &mut egui::Ui,
    kind: BuiltinKind,
    values: &[f32],
    preset_index: Option<usize>,
    preset_name: &str,
    edited: bool,
    state: NativePanelState,
) -> Option<isize> {
    let width = ui.available_width().min(560.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 112.0), Sense::hover());
    let painter = ui.painter_at(rect);
    eg_lcd_backdrop(&painter, rect);
    let pitch = 2.6;
    let number = preset_index.map_or_else(|| "--".to_string(), |index| format!("{:02}", index + 1));
    let title = format!("{number} {}", lcd_text(preset_name, 20));
    eg_dot_matrix(
        &painter,
        rect.left_top() + Vec2::new(36.0, 12.0),
        title.trim_end(),
        pitch,
        EG_EMBER,
        true,
    );
    if edited {
        painter.text(
            rect.right_top() + Vec2::new(-36.0, 40.0),
            egui::Align2::RIGHT_TOP,
            "EDITED",
            eg_mono(10.0),
            EG_AMBER,
        );
    }

    let page = kind.pages()[state.page];
    let focus = state.focus.filter(|param| page.params.contains(param));
    let (label, value) = focus.map_or_else(
        || {
            (
                page.label.to_uppercase(),
                format!("{} PRESETS", kind.presets().len()),
            )
        },
        |param| {
            let spec = kind.specs()[param];
            (spec.short.to_string(), (spec.format)(values[param]))
        },
    );
    painter.text(
        rect.left_top() + Vec2::new(36.0, 40.0),
        egui::Align2::LEFT_TOP,
        format!("{label}  {value}"),
        eg_mono(11.0),
        EG_BONE,
    );

    // Bars for the page's parameters.
    let bars = Rect::from_min_max(
        Pos2::new(rect.left() + 36.0, rect.top() + 62.0),
        Pos2::new(rect.right() - 36.0, rect.bottom() - 12.0),
    );
    let slot = bars.width() / page.params.len().max(1) as f32;
    for (index, &param) in page.params.iter().enumerate() {
        let x = bars.left() + slot * index as f32 + slot * 0.2;
        let full = Rect::from_min_max(
            Pos2::new(x, bars.top()),
            Pos2::new(x + slot * 0.6, bars.bottom()),
        );
        painter.rect_filled(full, 1.0, EG_CARBON);
        let height = full.height() * values[param].clamp(0.0, 1.0);
        let lit = Rect::from_min_max(Pos2::new(full.left(), full.bottom() - height), full.max);
        let colour = if Some(param) == focus {
            EG_EMBER
        } else {
            EG_ASH
        };
        painter.rect_filled(lit, 1.0, colour);
    }
    eg_scanlines(&painter, rect);

    let mut step = None;
    for (offset, glyph, delta) in [(10.0, "‹", -1_isize), (width - 26.0, "›", 1)] {
        let arrow = Rect::from_min_size(
            rect.left_top() + Vec2::new(offset, 8.0),
            Vec2::new(18.0, 22.0),
        );
        let response = ui
            .interact(
                arrow,
                ui.id().with(("native_lcd_arrow", delta)),
                Sense::click(),
            )
            .on_hover_text(if delta < 0 {
                "previous preset"
            } else {
                "next preset"
            });
        painter.text(
            arrow.center(),
            egui::Align2::CENTER_CENTER,
            glyph,
            eg_ui(18.0),
            if response.hovered() {
                EG_EMBER_HI
            } else {
                EG_ASH
            },
        );
        if response.clicked() {
            step = Some(delta);
        }
    }
    step
}

/// One light-chassis knob with its value and label. Shift drags finely;
/// double-click returns to the preset's value.
fn draw_native_knob(
    ui: &mut egui::Ui,
    slot: usize,
    spec: daw_engine::NativeParamSpec,
    value: &mut f32,
    reset: f32,
) -> bool {
    let before = *value;
    let mut normal = before;
    let response = ui
        .push_id(("native-knob", slot, spec.name), |ui| {
            eg_knob_wired(ui, &mut normal, 48.0, true, eg_control_color(slot))
        })
        .inner
        .on_hover_text(format!(
            "{}: {}. drag up or down; shift drags finely; double-click resets.",
            spec.name, spec.help
        ));
    let mut changed = false;
    if response.double_clicked() {
        *value = reset;
        changed = true;
    } else if response.changed() {
        let fine = ui.input(|input| input.modifiers.shift);
        let delta = (normal - before) * if fine { 0.1 } else { 1.0 };
        *value = (before + delta).clamp(0.0, 1.0);
        changed = true;
    }
    ui.label(
        egui::RichText::new((spec.format)(*value))
            .font(eg_mono(10.0))
            .color(NATIVE_INK),
    );
    ui.label(
        egui::RichText::new(spec.short)
            .font(eg_mono(8.5))
            .color(NATIVE_DIM),
    );
    changed
}

#[cfg(test)]
mod native_device_tests {
    use super::*;

    fn studio() -> Studio {
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx);
        Studio::new(&creation, None)
    }

    #[test]
    fn loading_a_device_creates_a_midi_track_with_saved_preset_values() {
        let mut studio = studio();
        studio.selected_track = None;
        let tracks = studio.project.tracks.len();
        studio.assign_native_device(BuiltinKind::Poly, 3);
        assert_eq!(studio.project.tracks.len(), tracks + 1);
        let id = studio.selected_track.unwrap();
        let (kind, values, preset) = studio.native_device_of(id).unwrap();
        assert_eq!(kind, BuiltinKind::Poly);
        assert_eq!(preset, BuiltinKind::Poly.presets()[3].name);
        assert_eq!(values, BuiltinKind::Poly.presets()[3].values);
        assert!(studio.soundfont_rebuild_pending);
        assert_eq!(studio.device_tab, DeviceTab::Native);
    }

    #[test]
    fn built_in_picker_loads_the_shown_channel_without_overwriting_the_selected_row() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks = vec![
            Track::new(1, "empty", TrackKind::Midi),
            Track::new(2, "keep", TrackKind::Midi),
        ];
        studio.selected_track = Some(2);
        studio.assign_native_device(BuiltinKind::June, 3);
        let before = studio.project.tracks[1].clone();
        studio.open_channel(1);
        studio.click_track_header(2, false);
        studio.arrange_drag.held_channel = Some((2, 1));
        let pos = Pos2::new(60.0, 70.0);
        for pressed in [None, Some(true), Some(false)] {
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::PointerMoved(pos));
            if let Some(pressed) = pressed {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.draw_native_device(ui));
            });
        }
        assert_eq!(studio.project.tracks[1], before);
        assert!(studio.native_device_of(1).is_some());
        assert_eq!(studio.displayed_channel(), Some(1));
    }

    #[test]
    fn knob_edits_reach_the_shared_store_and_survive_a_save() {
        let mut studio = studio();
        studio.selected_track = None;
        studio.assign_native_device(BuiltinKind::Piano, 0);
        let id = studio.selected_track.unwrap();
        let mut values = studio.native_device_of(id).unwrap().1;
        values[4] = 0.111;
        studio.set_native_values(id, &values, None);
        assert!(
            (studio
                .instrument_handles
                .native(&studio.instrument_key(id).unwrap())
                .unwrap()
                .get(4)
                - 0.111)
                .abs()
                < 1.0e-6
        );
        let json = serde_json::to_string(&studio.project).unwrap();
        let project: Project = serde_json::from_str(&json).unwrap();
        let instrument = project
            .tracks
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .instrument
            .clone()
            .unwrap();
        assert_eq!(native_values_for(&instrument, BuiltinKind::Piano)[4], 0.111);
    }

    #[test]
    fn old_assignments_without_values_use_their_preset() {
        let instrument = BuiltinInstrument::new(BuiltinKind::Fm.bank(), "Harpsichord");
        let index = BuiltinKind::Fm.preset_index("Harpsichord").unwrap();
        assert_eq!(
            native_values_for(&instrument, BuiltinKind::Fm),
            BuiltinKind::Fm.presets()[index].values
        );
    }

    #[test]
    fn lcd_text_blanks_characters_the_display_cannot_draw() {
        assert_eq!(lcd_text("Echo Pad [SA]", 32), "ECHO PAD [SA]");
        assert_eq!(lcd_text("a&b", 32), "A B");
    }

    #[test]
    fn device_panel_and_picker_draw_without_panicking() {
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut studio = Studio::new(&creation, None);
        for kind in [
            None,
            Some(BuiltinKind::Piano),
            Some(BuiltinKind::EPiano),
            Some(BuiltinKind::Tines),
            Some(BuiltinKind::Poly),
            Some(BuiltinKind::Fm),
        ] {
            if let Some(kind) = kind {
                studio.selected_track = None;
                studio.assign_native_device(kind, 1);
            }
            for page in 0..3 {
                if let Some(id) = studio.selected_track {
                    studio.native_panels.insert(
                        id,
                        NativePanelState {
                            page,
                            focus: Some(0),
                        },
                    );
                }
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| studio.draw_native_device(ui));
                });
            }
        }
    }
}
