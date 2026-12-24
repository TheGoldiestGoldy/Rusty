// SPDX-License-Identifier: GPL-3.0-or-later
// Slate Studio's custom editor surface. Functional architecture follows DAW
// conventions but uses original visual styling and no proprietary assets.

const TRACK_HEADER_W: f32 = 226.0;
const TIMELINE_TOP: f32 = 38.0;
const MARKER_STRIP_H: f32 = 22.0;
/// One drawn overlap fade: (clip id, x0, x1, handle x, top, bottom, ticks, ms).
type CrossfadeDraw = (u64, f32, f32, f32, f32, f32, i64, Option<u32>);
const TEMPO_LANE_HEIGHT: f32 = 70.0;
const TRACK_ROW_H: f32 = 78.0;
const AUDIO_TRACK_ROW_H: f32 = 98.0;
const BG_CANVAS: Color32 = INK_0;
const BG_HEADER: Color32 = INK_0;
const SUNSET: Color32 = ACCENT_BRIGHT;
const RECORDING_RED: Color32 = Color32::from_rgb(255, 132, 121);
const RECORDING_FILL: Color32 = Color32::from_rgb(74, 28, 31);
/// Match egui's default double-click window so a single MIDI-lane click can
/// be delayed without changing when egui recognizes the second click.
const MIDI_LANE_DOUBLE_CLICK_DELAY: f64 = 0.3;
const MIDI_LANE_DOUBLE_CLICK_DISTANCE: f32 = 6.0;

#[derive(Clone, Copy)]
enum TempoLaneEdit {
    Point {
        original: Option<MusicalTime>,
        at: MusicalTime,
        bpm: f64,
    },
    Remove(MusicalTime),
    Ramp(MusicalTime, bool),
    Meter(u32, TimeSignature),
}

/// ctx-memory key of the frozen snap while a tempo point is being dragged.
const TEMPO_DRAG_FROZEN: &str = "arrangement_tempo_drag_frozen";

fn clear_tempo_drag_freeze(data: &mut egui::util::IdTypeMap) {
    data.remove::<EditGestureSnap<ArrangeGrid>>(egui::Id::new(TEMPO_DRAG_FROZEN));
}

fn tempo_lane_ui(
    ui: &mut egui::Ui,
    lane: Rect,
    zoom: f32,
    map: &daw_core::TempoMap,
    meters: (TimeSignature, &[(u32, TimeSignature)]),
    (grid, snap): (ArrangeGrid, bool),
    editable: bool,
) -> Option<TempoLaneEdit> {
    let left = lane.left() + TRACK_HEADER_W;
    // A point drag freezes the snap and scale it started with; zoom waits.
    let frozen_key = egui::Id::new(TEMPO_DRAG_FROZEN);
    let live = EditGestureSnap { grid, enabled: snap, px_per_quarter: zoom, scroll_x: 0.0, time_origin_x: left };
    let frozen = ui.ctx().data(|data| data.get_temp::<EditGestureSnap<ArrangeGrid>>(frozen_key));
    let (grid, snap, point_zoom) = frozen.map_or((grid, snap, zoom), |f| (f.grid, f.enabled, f.px_per_quarter));
    let graph = Rect::from_min_max(Pos2::new(left, lane.top()), lane.max);
    let painter = ui.painter_at(lane);
    painter.rect_filled(lane, 0.0, EG_CARBON);
    painter.line_segment(
        [lane.left_bottom(), lane.right_bottom()],
        Stroke::new(1.0_f32, EG_LINE2),
    );
    eg_label(
        &painter,
        lane.left_center() + Vec2::new(14.0, 0.0),
        egui::Align2::LEFT_CENTER,
        "TEMPO",
        EG_ASH,
    );
    let painter = painter.with_clip_rect(graph.intersect(ui.clip_rect()));
    let tick_x = |t: MusicalTime| left + t.ticks() as f32 * zoom / PPQ as f32;
    let bpm_y = |bpm: f64| {
        lane.bottom() - 9.0 - (lane.height() - 18.0) * ((bpm - 20.0) / 280.0).clamp(0.0, 1.0) as f32
    };
    let point_at = |pos: Pos2| {
        let raw_tick = ((pos.x - left) * PPQ as f32 / point_zoom).round() as i64;
        let tick = snap_timeline_tick(meters.0, meters.1, grid, snap, raw_tick);
        let bpm = (20.0
            + 280.0 * f64::from((lane.bottom() - 9.0 - pos.y) / (lane.height() - 18.0)))
        .clamp(20.0, 300.0);
        (MusicalTime::from_ticks(tick), (bpm * 10.0).round() / 10.0)
    };

    let background = ui.interact(graph, egui::Id::new("arrangement_tempo_lane"), Sense::click())
        .help("TEMPO LANE", "double-click to add a point. drag points to move them. right-click for tempo and meter options.");
    let mut edit = None;
    if editable {
        if background.double_clicked()
            && let Some(pos) = background.interact_pointer_pos()
        {
            let (at, bpm) = point_at(pos);
            edit = Some(TempoLaneEdit::Point {
                original: None,
                at,
                bpm,
            });
        }
        let origin_id = background.id.with("origin");
        let signature_id = background.id.with("signature");
        if background.secondary_clicked()
            && let Some(pos) = background.interact_pointer_pos()
        {
            ui.ctx().data_mut(|data| {
                data.insert_temp(origin_id, pos);
                data.remove::<TimeSignature>(signature_id);
            });
        }
        egui::Popup::context_menu(&background)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                let Some(pos) = ui.ctx().data(|data| data.get_temp::<Pos2>(origin_id)) else {
                    return;
                };
                let raw = ((pos.x - left) * PPQ as f32 / zoom).round() as i64;
                let (bar, _) = daw_core::meter::bar_and_offset_of_tick(meters.1, meters.0, raw);
                let Ok(bar_index) = u32::try_from(bar) else {
                    return;
                };
                let (at, bpm) = point_at(pos);
                if ui.button("add tempo point").clicked() {
                    edit = Some(TempoLaneEdit::Point {
                        original: None,
                        at,
                        bpm,
                    });
                    ui.close();
                }
                ui.separator();
                ui.label(format!("time signature at bar {}", bar + 1));
                let mut signature = ui
                    .ctx()
                    .data(|data| data.get_temp::<TimeSignature>(signature_id))
                    .unwrap_or_else(|| daw_core::meter::meter_at(meters.1, meters.0, bar));
                ui.add(
                    egui::DragValue::new(&mut signature.numerator)
                        .range(1..=32)
                        .prefix("beats  ")
                        .update_while_editing(false),
                );
                ui.horizontal(|ui| {
                    for denominator in [1, 2, 4, 8, 16, 32] {
                        ui.selectable_value(
                            &mut signature.denominator,
                            denominator,
                            format!("1/{denominator}"),
                        );
                    }
                });
                ui.ctx()
                    .data_mut(|data| data.insert_temp(signature_id, signature));
                if ui.button("apply").clicked() {
                    edit = Some(TempoLaneEdit::Meter(bar_index, signature));
                    ui.close();
                }
            });
    }

    let mut points = map.changes().peekable();
    while let Some((at, tempo)) = points.next() {
        let pos = Pos2::new(tick_x(at), bpm_y(tempo.bpm()));
        let (next_x, next_y) = points
            .peek()
            .map_or((graph.right(), pos.y), |&(next, tempo)| {
                (tick_x(next), bpm_y(tempo.bpm()))
            });
        let ramp = map.is_ramp_start(at);
        if ramp && points.peek().is_some() {
            painter.line_segment(
                [pos, Pos2::new(next_x, next_y)],
                Stroke::new(1.5_f32, EG_EMBER),
            );
        } else {
            painter.line_segment(
                [pos, Pos2::new(next_x, pos.y)],
                Stroke::new(1.5_f32, EG_EMBER),
            );
            painter.line_segment(
                [Pos2::new(next_x, pos.y), Pos2::new(next_x, next_y)],
                Stroke::new(1.0_f32, EG_EMBER),
            );
        }
        let rect = Rect::from_center_size(pos, Vec2::splat(12.0)).intersect(graph);
        if !ui.is_rect_visible(rect) {
            continue;
        }
        painter.circle_filled(pos, 4.0, EG_EMBER_HI);
        let id = egui::Id::new(("arrangement_tempo_point", at.ticks()));
        let response = ui
            .interact(
                rect,
                id,
                if editable {
                    Sense::click_and_drag()
                } else {
                    Sense::hover()
                },
            )
            .on_hover_text(format!("{:.2} BPM", tempo.bpm()));
        if !editable {
            continue;
        }
        let value_popup = egui::Popup::menu(&response)
            .id(id.with("value"))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        if response.double_clicked() {
            egui::Popup::open_id(ui.ctx(), id.with("value"));
        }
        value_popup.open_memory(None).show(|ui| {
            let mut bpm = tempo.bpm();
            if ui
                .add(
                    egui::DragValue::new(&mut bpm)
                        .speed(0.1)
                        .range(0.000_001..=1_000_000.0)
                        .suffix(" BPM")
                        .update_while_editing(false),
                )
                .changed()
            {
                edit = Some(TempoLaneEdit::Point {
                    original: Some(at),
                    at,
                    bpm,
                });
            }
        });
        if response.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().data_mut(|data| data.insert_temp(frozen_key, live));
        }
        if response.dragged_by(egui::PointerButton::Primary)
            && ui.input(|input| input.key_pressed(egui::Key::Escape))
        {
            ui.ctx().data_mut(|data| {
                data.remove_temp::<(MusicalTime, f64)>(id);
                data.remove::<EditGestureSnap<ArrangeGrid>>(frozen_key);
            });
            ui.ctx().stop_dragging();
            continue;
        }
        if response.dragged_by(egui::PointerButton::Primary)
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let (target, bpm) = point_at(pointer);
            let target = if at == MusicalTime::ZERO { at } else { target };
            painter.circle_stroke(
                Pos2::new(tick_x(target), bpm_y(bpm)),
                5.0,
                Stroke::new(1.5_f32, EG_BONE),
            );
            ui.ctx()
                .data_mut(|data| data.insert_temp(id, (target, bpm)));
        }
        if response.drag_stopped_by(egui::PointerButton::Primary) {
            ui.ctx().data_mut(|data| data.remove::<EditGestureSnap<ArrangeGrid>>(frozen_key));
        }
        if response.drag_stopped_by(egui::PointerButton::Primary)
            && let Some((target, bpm)) = ui
                .ctx()
                .data_mut(|data| data.remove_temp::<(MusicalTime, f64)>(id))
        {
            edit = Some(TempoLaneEdit::Point {
                original: Some(at),
                at: target,
                bpm,
            });
        }
        response.context_menu(|ui| { eg_menu_body(ui);
            if ui.selectable_label(ramp, "ramp to next point").clicked() {
                edit = Some(TempoLaneEdit::Ramp(at, !ramp));
                ui.close();
            }
            if ui
                .add_enabled(
                    at != MusicalTime::ZERO,
                    egui::Button::new("delete tempo point"),
                )
                .clicked()
            {
                edit = Some(TempoLaneEdit::Remove(at));
                ui.close();
            }
        });
    }
    edit
}

impl Studio {
    fn apply_tempo_lane_edit(&mut self, edit: TempoLaneEdit) {
        let meter_edit = matches!(edit, TempoLaneEdit::Meter(..));
        if meter_edit && !self.meter_edit_allowed() {
            return;
        }
        let map = &mut self.project.tempo_map;
        let changed = match edit {
            TempoLaneEdit::Point { original, at, bpm } => {
                let Ok(tempo) = Tempo::from_bpm(bpm) else {
                    return;
                };
                let previous = map
                    .changes()
                    .find(|&(point, _)| point == at)
                    .map(|(_, tempo)| tempo);
                if let Some(original) = original.filter(|&original| original != at) {
                    if previous.is_some() || !map.changes().any(|(point, _)| point == original) {
                        return;
                    }
                    let ramp = map.is_ramp_start(original);
                    if !map.remove(original) {
                        return;
                    }
                    let _ = map.insert(at, tempo);
                    map.set_ramp(at, ramp);
                    true
                } else {
                    previous != Some(tempo) && map.insert(at, tempo).is_ok()
                }
            }
            TempoLaneEdit::Remove(at) => map.remove(at),
            TempoLaneEdit::Ramp(at, ramp) => map.set_ramp(at, ramp),
            TempoLaneEdit::Meter(0, meter) => self.set_time_signature(meter.numerator, meter.denominator),
            TempoLaneEdit::Meter(bar, meter) => {
                let changes = &mut self.project.meter_changes;
                let initial = self.project.time_signature;
                if daw_core::meter::meter_at(changes, initial, u64::from(bar)) == meter {
                    return;
                }
                daw_core::meter::set_meter(changes, initial, bar, meter);
                true
            }
        };
        if changed {
            self.dirty = true;
            if !matches!(edit, TempoLaneEdit::Meter(0, _)) {
                self.note_recording_plan_changed();
            }
            if meter_edit {
                self.live_meter_pending = true;
                self.flush_live_meter();
            } else {
                self.restart_for_edit();
            }
        }
    }
}

/// Row-1 sizes of the top bar. Below `TOP_BAR_COMPACT_BELOW` and again below
/// `TOP_BAR_NARROW_BELOW` points of row width the keys, LCDs and scope shrink
/// so nothing overlaps at 1280 px.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TopBarMetrics {
    mode_key: f32,
    transport_key: f32,
    play_key: f32,
    click_key: f32,
    /// COUNT-IN key: wide enough for the longest COUNT value at the 11 px
    /// legend without clipping or running under its LED.
    count_key: f32,
    /// Global automation ARM key (190). The RE-ENABLE key reuses the width
    /// on the row below.
    automation_key: f32,
    position_lcd: f32,
    position_lcd_height: f32,
    position_pitch: f32,
    clock_pitch: f32,
    tempo_lcd: f32,
    tempo_pitch: f32,
    /// Dot pitch of the BEATS/BAR and BEAT VALUE readouts.
    signature_pitch: f32,
    /// Width of the BEATS/BAR / BEAT VALUE block after the tempo LCD.
    signature_block: f32,
    scope: f32,
    meter: f32,
    spacing: f32,
    group_gap: f32,
}

const TOP_BAR_COMPACT_BELOW: f32 = 1640.0;
/// Below this the keys, LCDs and scope trim further so the readout still
/// fits at 1280 px next to the BEATS/BAR and BEAT VALUE block.
const TOP_BAR_NARROW_BELOW: f32 = 1460.0;
/// Room for the grid keys, output picker and label, project field and Save.
const TOP_BAR_INLINE_PROJECT_WIDTH: f32 = 640.0;

impl TopBarMetrics {
    fn readout_columns(lcd: Rect) -> [Rect; 2] {
        let middle = lcd.center().x;
        [
            Rect::from_min_max(lcd.min, Pos2::new(middle, lcd.bottom())),
            Rect::from_min_max(Pos2::new(middle, lcd.top()), lcd.max),
        ]
    }

    /// Scale each string to its own column and align both to the LCD baseline.
    fn readouts(&self, lcd: Rect, position: &str, clock: &str) -> [(Pos2, f32); 2] {
        let [position_column, time_column] = Self::readout_columns(lcd);
        let centered = |column: Rect, text, fit_text, preferred_pitch: f32| {
            let pitch = preferred_pitch.min((column.width() - 6.0) / eg_dot_matrix_width(fit_text, 1.0));
            let width = eg_dot_matrix_width(text, pitch);
            (Pos2::new(column.center().x - width / 2.0, lcd.bottom() - 5.0 - 7.0 * pitch), pitch)
        };
        // Reserve three minute digits so the regular clock keeps its dot
        // pitch across 59:59.99 → 100:00.00 and while the position grows.
        let clock_fit = if clock.len() < "000:00.00".len() { "000:00.00" } else { clock };
        [
            centered(position_column, position, position, self.position_pitch),
            centered(time_column, clock, clock_fit, self.clock_pitch),
        ]
    }

    fn for_width(row_width: f32) -> Self {
        if row_width >= TOP_BAR_COMPACT_BELOW {
            Self {
                mode_key: 44.0, transport_key: 40.0, play_key: 48.0, click_key: 52.0,
                count_key: 68.0, automation_key: 44.0,
                position_lcd: 268.0, position_lcd_height: 46.0, position_pitch: 3.2, clock_pitch: 2.4,
                tempo_lcd: 108.0, tempo_pitch: 3.0, signature_pitch: 1.8, signature_block: 142.0,
                scope: 112.0, meter: 112.0, spacing: 5.0, group_gap: EG_GRID,
            }
        } else if row_width >= TOP_BAR_NARROW_BELOW {
            Self {
                mode_key: 38.0, transport_key: 34.0, play_key: 42.0, click_key: 46.0,
                count_key: 68.0, automation_key: 40.0,
                position_lcd: 216.0, position_lcd_height: 38.0, position_pitch: 2.6, clock_pitch: 2.0,
                tempo_lcd: 92.0, tempo_pitch: 2.6, signature_pitch: 1.6, signature_block: 130.0,
                scope: 84.0, meter: 96.0, spacing: 3.0, group_gap: 5.0,
            }
        } else {
            Self {
                mode_key: 30.0, transport_key: 28.0, play_key: 38.0, click_key: 42.0,
                count_key: 68.0, automation_key: 30.0,
                position_lcd: 180.0, position_lcd_height: 32.0, position_pitch: 2.2, clock_pitch: 1.65,
                tempo_lcd: 84.0, tempo_pitch: 2.4, signature_pitch: 1.4, signature_block: 124.0,
                scope: 40.0, meter: 80.0, spacing: 3.0, group_gap: 4.0,
            }
        }
    }
}

/// Beat values offered by the BEAT VALUE control, in stepping order.
const BEAT_VALUES: [u8; 5] = [1, 2, 4, 8, 16];
/// Largest BEATS/BAR the top-bar control steps to.
const MAX_BEATS_PER_BAR: u8 = 16;

/// BEATS/BAR after `steps` (+ up, - down), within 1..=16. A larger imported
/// value only ever steps down.
fn step_beats_per_bar(current: u8, steps: i32) -> u8 {
    let next = i32::from(current) + steps;
    if steps > 0 {
        next.min(i32::from(MAX_BEATS_PER_BAR)).max(i32::from(current)) as u8
    } else {
        next.max(1) as u8
    }
}

/// BEAT VALUE after `steps` through `BEAT_VALUES`, clamped at either end.
/// A value outside the list (1/32 from a MIDI file) only steps back in.
fn step_beat_value(current: u8, steps: i32) -> u8 {
    let last = BEAT_VALUES.len() as i32 - 1;
    let index = match BEAT_VALUES.iter().position(|value| *value == current) {
        Some(index) => index as i32,
        None if steps < 0 => last + 1,
        None => return current,
    };
    BEAT_VALUES[(index + steps).clamp(0, last) as usize]
}

/// Whole steps from a vertical drag (16 px each) or the scroll wheel (40 px
/// each) on `response`; up is positive. Partial movement carries over.
fn eg_step_gesture(ui: &egui::Ui, response: &egui::Response) -> i32 {
    let id = response.id.with("step_carry");
    if !response.hovered() && !response.dragged() {
        ui.data_mut(|data| data.remove::<f32>(id));
        return 0;
    }
    let mut delta = 0.0;
    if response.dragged() {
        delta -= response.drag_delta().y / 16.0;
    }
    if response.hovered() {
        delta += ui.input(|input| input.smooth_scroll_delta.y) / 40.0;
    }
    let carry = ui.data(|data| data.get_temp::<f32>(id)).unwrap_or(0.0) + delta;
    let steps = carry.trunc();
    ui.data_mut(|data| data.insert_temp(id, carry - steps));
    steps as i32
}

fn arrangement_track_height(track: &Track) -> f32 {
    if track.kind == TrackKind::Audio { AUDIO_TRACK_ROW_H + 20.0 } else { TRACK_ROW_H + 20.0 }
}

#[derive(Clone)]
struct InputMeterDisplay {
    track_id: u64,
    label: &'static str,
    color: Color32,
    peak: f32,
    error: Option<String>,
}

fn lane_input_meter(meters: &[InputMeterDisplay], track_id: u64) -> Option<&InputMeterDisplay> {
    meters.iter().find(|meter| meter.track_id == track_id)
}

fn input_meter_fraction(peak: f32) -> f32 {
    ((20.0 * peak.max(0.001).log10() + 60.0) / 60.0).clamp(0.0, 1.0)
}

fn paint_input_meter(
    ui: &mut egui::Ui,
    rect: Rect,
    track_id: u64,
    meter: Option<&InputMeterDisplay>,
    elapsed: Option<&str>,
) {
    let meter = meter.filter(|meter| meter.track_id == track_id);
    let state = meter.map_or("select track to meter", |meter| meter.label);
    let color = meter.map_or(STUDIO_DIM, |meter| meter.color);
    let meter_width = rect.width() * 0.44;
    let stacked = rect.width() < 170.0;
    let bar = if stacked {
        {
            let bar_height = (rect.height() - 13.0).clamp(4.0, 6.0);
            Rect::from_min_size(Pos2::new(rect.left(), rect.bottom() - bar_height), Vec2::new(rect.width(), bar_height))
        }
    } else {
        Rect::from_center_size(Pos2::new(rect.right() - meter_width * 0.5, rect.center().y),
            Vec2::new(meter_width, 7.0))
    };
    let painter = ui.painter_at(rect);
    painter.text(
        Pos2::new(rect.left(), if stacked { rect.top() + 5.0 } else { rect.center().y }),
        egui::Align2::LEFT_CENTER,
        elapsed.unwrap_or(state),
        if elapsed.is_some() { FontId::monospace(10.0) } else { FontId::proportional(10.0) },
        if elapsed.is_some() { RECORDING_RED } else { color },
    );
    let peak = meter.map_or(0.0, |meter| meter.peak);
    let fill = input_meter_fraction(peak);
    painter.rect_filled(bar, 2.0, INK_0);
    if fill > 0.0 {
        painter.rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * fill, bar.height())),
            2.0, if peak >= 1.0 { RECORDING_RED } else { ACCENT_BRIGHT });
    }
    let response = ui.interact(rect, egui::Id::new(("track_input_meter", ui.id(), track_id)), Sense::hover());
    if response.hovered() {
        hover_help_record(ui.ctx(), "INPUT METER", meter.and_then(|meter| meter.error.as_deref())
            .unwrap_or("input level, -60 to 0 dBFS."), rect);
    }
    response.on_hover_text_at_pointer(meter.and_then(|meter| meter.error.as_deref())
            .unwrap_or("physical input peak (−60 to 0 dBFS), independent of software monitoring"));
}

fn recording_elapsed(frames: u64, sample_rate: u32) -> String {
    let tenths = frames.saturating_mul(10) / u64::from(sample_rate);
    format!("REC {:02}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

struct RecordingTrackDisplay {
    track_id: u64,
    start_frame: u64,
    frames: u64,
    elapsed: String,
    frames_per_bin: u64,
    peaks: Vec<f32>,
}

/// A missing source keeps its reference; the clip is visibly red and silent.
fn missing_media_body(painter: &egui::Painter, clip_rect: Rect, top: f32) {
    let body = Rect::from_min_max(
        Pos2::new(clip_rect.left() + 1.0, top),
        clip_rect.max - Vec2::splat(1.0),
    );
    if body.width() <= 0.0 || body.height() <= 0.0 {
        return;
    }
    painter.rect_filled(body, 0.0, EG_REC.gamma_multiply(0.18));
    eg_hatch(painter, body, 7.0, Color32::from_white_alpha(12));
    painter
        .with_clip_rect(body.intersect(painter.clip_rect()))
        .text(
            body.center(),
            egui::Align2::CENTER_CENTER,
            "MISSING",
            eg_mono(9.5),
            EG_REC,
        );
}

fn paint_recording_waveform(painter: &egui::Painter, rect: Rect, take: &RecordingTrackDisplay, pixels_per_frame: f32) {
    let painter = painter.with_clip_rect(rect);
    let y = rect.center().y;
    let step = (take.frames_per_bin as f32 * pixels_per_frame).max(f32::EPSILON);
    let bins_per_column = (1.0 / step).ceil().max(1.0) as usize;
    let first = ((painter.clip_rect().left() - rect.left()) / step).floor().max(0.0) as usize;
    for (index, bins) in take.peaks.chunks(bins_per_column).enumerate().skip(first / bins_per_column) {
        let x = rect.left() + ((index * bins_per_column) as f32 + bins.len() as f32 * 0.5) * step;
        if x > painter.clip_rect().right() { break; }
        let peak = bins.iter().copied().fold(0.0, f32::max);
        // A display curve keeps quiet takes legible without changing the samples.
        let height = peak.clamp(0.0, 1.0).sqrt() * rect.height() * 0.43;
        painter.line_segment([Pos2::new(x, y - height), Pos2::new(x, y + height)],
            Stroke::new(1.0_f32, RECORDING_RED));
    }
}

/// Hover may retarget the channel only when no edit owns the pointer or
/// keyboard: no drag, take, text entry, pop-up, floating window or modal.
fn hover_channel_selection_allowed(studio: &Studio, ctx: &egui::Context) -> bool {
    if ctx.wants_keyboard_input() || egui::Popup::is_any_open(ctx) {
        return false;
    }
    if ctx.input(|input| input.pointer.any_down()) {
        return false;
    }
    // Crossing the Arrangement on the way from the Library to the device
    // dock must not take an explicitly opened Master or recipe bus away.
    if studio.detail == Detail::Channel
        && (studio.master_selected() || studio.editing_recipe_bus())
    {
        return false;
    }
    if studio.recorder.is_some()
        || studio.midi_take.is_some()
        || studio.session_performance.is_some()
        || studio.settings.open
        || studio.show_devices
        || studio.piano_tool_dialog.is_some()
        || studio.template_ui.is_some()
        || studio.new_project_prompt.is_some()
        || studio.show_sessions
        || studio.recover_list.is_some()
        || studio.show_missing_media
        || studio.track_rename.is_some()
        || studio.marker_rename.is_some()
    {
        return false;
    }
    !(studio.arrange_gesture.is_some()
        || studio.ruler_gesture.is_some()
        || studio.clip_drag_preview.is_some()
        || studio.clip_resize_drag.is_some()
        || studio.clip_gesture_snap.is_some()
        || studio.piano_note_drag.is_some()
        || studio.automation_drag.is_some()
        || studio.crossfade_drag.is_some()
        || midi_lane_drag_active(ctx))
}

/// Maps a click in an arrangement lane or ruler to an absolute project frame.
/// The track-control column is excluded by the caller.
fn timeline_seek_frame(
    pointer_x: f32,
    canvas_left: f32,
    zoom: f32,
    tempo_map: &daw_core::TempoMap,
    sample_rate: u32,
) -> u64 {
    let beats = ((pointer_x - canvas_left - TRACK_HEADER_W) / zoom.max(1.0)).max(0.0);
    let tick = MusicalTime::from_ticks((f64::from(beats) * PPQ as f64).round() as i64);
    tempo_map.sample_frame_at(tick, sample_rate).unwrap_or(0)
}

impl Studio {
    fn input_meter_for_track(&self, track_id: u64) -> Option<InputMeterDisplay> {
        if !self.project.tracks.iter().any(|track| track.id == track_id && track.kind == TrackKind::Audio) {
            return None;
        }
        let (label, color, peak, error) = match self.track_input_status(track_id) {
            TrackInputStatus::Selected => ("input selected", STUDIO_DIM, 0.0, None),
            TrackInputStatus::Ready { peak } if peak > 0.001 => ("input signal", ACCENT_BRIGHT, peak, None),
            TrackInputStatus::Ready { peak } => ("no input signal", STUDIO_DIM, peak, None),
            TrackInputStatus::Unavailable(error) => ("input unavailable", RECORDING_RED, 0.0, Some(error.to_owned())),
        };
        Some(InputMeterDisplay { track_id, label, color, peak, error })
    }

    fn visible_input_meter(&self) -> Option<InputMeterDisplay> {
        let selected_audio = self.selected_track.filter(|id| {
            self.project
                .tracks
                .iter()
                .any(|track| track.id == *id && track.kind == TrackKind::Audio)
        });
        let track_id = selected_audio
            .or_else(|| self.recorder.as_ref().map(|take| take.track_id))
            .or(self.selected_track)?;
        self.input_meter_for_track(track_id)
    }

    fn visible_input_meters(&self) -> Vec<InputMeterDisplay> {
        let mut track_ids = Vec::new();
        if let Some(take) = &self.recorder {
            track_ids.push(take.track_id);
            track_ids.extend(take.preview.secondary_track_ids());
        }
        if let Some(selected) = self.selected_track {
            track_ids.push(selected);
        }
        track_ids.sort_unstable();
        track_ids.dedup();
        track_ids
            .into_iter()
            .filter_map(|track_id| self.input_meter_for_track(track_id))
            .collect()
    }

    /// One growing take per recording track: the first armed track, then the
    /// other lanes of a multi-track take. They share a start and a length.
    fn recording_track_displays(&self) -> Vec<RecordingTrackDisplay> {
        let Some(take) = self.recorder.as_ref() else { return Vec::new() };
        // A loop take shows only the pass being written over the loop.
        let (done, frames) = take.passes.as_ref().map_or((0, take.progress_frames), |passes| {
            let done = take.progress_frames / passes.length * passes.length;
            (done, take.progress_frames - done)
        });
        std::iter::once((take.track_id, Arc::clone(&take.preview)))
            .chain(take.preview.secondary_previews())
            .map(|(track_id, preview)| {
                let (frames_per_bin, mut peaks) = preview.snapshot();
                let skip = (done / frames_per_bin.max(1)) as usize;
                peaks.drain(..skip.min(peaks.len()));
                RecordingTrackDisplay {
                    track_id,
                    start_frame: take.start_frame,
                    frames,
                    elapsed: recording_elapsed(take.progress_frames, self.sample_rate),
                    frames_per_bin,
                    peaks,
                }
            })
            .collect()
    }

    /// Apply the metronome on/off and volume to the running engine.
    fn ramp_metronome(&mut self) {
        let target_gain = if self.project.metronome_enabled {
            self.project.metronome_volume.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if let Some(driver) = self.driver.as_mut() {
            let _ = driver.controller().immediate(EngineCommand::RampGain {
                node: METRONOME_ID,
                target_gain,
                duration_frames: 128,
            });
        }
    }

    fn set_metronome_enabled(&mut self, enabled: bool) {
        if self.project.metronome_enabled == enabled {
            return;
        }
        self.project.metronome_enabled = enabled;
        self.dirty = true;
        self.note_recording_plan_changed();
        self.ramp_metronome();
    }

    fn adjust_metronome_volume(&mut self, delta: f32) {
        let next = (self.project.metronome_volume + delta).clamp(0.0, 1.0);
        if next.to_bits() == self.project.metronome_volume.to_bits() {
            return;
        }
        self.project.metronome_volume = next;
        self.dirty = true;
        self.note_recording_plan_changed();
        self.ramp_metronome();
    }

    fn studio_transport(&mut self, ctx: &egui::Context) {
        let mut action: Option<&'static str> = None;
        egui::TopBottomPanel::top("slate_main_transport")
            .frame(egui::Frame::default()
                .fill(EG_VOID)
                .stroke(Stroke::new(1.0_f32, EG_LINE2))
                .inner_margin(egui::Margin::symmetric(12, 6)))
            .show(ctx, |ui| {
                help_region(ui, ui.max_rect(), "TOP BAR");
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                ui.spacing_mut().button_padding = Vec2::new(8.0, 3.0);
                let recording = self.recorder.is_some()
                    || self.midi_take.is_some()
                    || self.session_performance.is_some();
                let midi_track_selected = self.selected_track.is_some_and(|id| self.project.tracks.iter()
                        .any(|track| track.id == id && track.kind == TrackKind::Midi));
                // ---- Row 1: brand · mode keys · transport keys · LCDs · meters
                ui.horizontal(|ui| {
                    // Narrow windows trim keys, LCDs and the scope; the hover
                    // readout gives way first, then hides (top_bar_metrics).
                    let metrics = TopBarMetrics::for_width(ui.available_width());
                    ui.spacing_mut().item_spacing.x = metrics.spacing;
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            eg_heading(ui, "RUSTY", eg_wordmark(24.0), EG_PHOSPHOR);
                            ui.label(egui::RichText::new(".").font(FontId::new(24.0, egui::FontFamily::Name(EG_FONT_LABEL.into()))).color(EG_EMBER));
                        });
                        ui.label(egui::RichText::new(format!("{} · {}",
                            crate::RUSTY_DISPLAY_VERSION, crate::RUSTY_BUILD_SHA).to_uppercase())
                            .font(eg_mono(9.0)).color(EG_SMOKE))
                            .help("BUILD", "the exact version and source commit of this rusty build.");
                    });
                    ui.add_space(metrics.group_gap);
                    let key = Vec2::new(metrics.mode_key, 40.0);
                    if eg_key(ui, "mode_arr", key, "ARR", self.view == View::Arrangement, EgKeyStyle::Toggle)
                        .help("ARRANGEMENT", "edit the song on the timeline. tab switches views.").clicked() {
                        self.change_view(View::Arrangement);
                    }
                    if eg_key(ui, "mode_ses", key, "SES", self.view == View::Session, EgKeyStyle::Toggle)
                        .help("SESSION", "launch clips and scenes live. tab switches views.").clicked() {
                        self.change_view(View::Session);
                    }
                    if eg_key(ui, "mode_mix", key, "MIX", self.detail == Detail::Mixer, EgKeyStyle::Toggle)
                        .help("MIXER", "show or hide the mixer in the lower panel.").clicked() {
                        let previous = self.detail;
                        self.detail = if self.detail == Detail::Mixer { Detail::Clip } else { Detail::Mixer };
                        self.on_detail_changed(previous);
                    }
                    ui.add_space(metrics.group_gap);
                    let transport = Vec2::new(metrics.transport_key, 40.0);
                    if eg_key(ui, "home", transport, "|◀", false, EgKeyStyle::Toggle)
                        .help("RETURN", "back to the start of the song. key: home.").clicked() {
                        action = self.return_to_start_action();
                    }
                    if eg_key(ui, "stop", transport, "■", false, EgKeyStyle::Toggle)
                        .help("STOP", "stop playback and recording.").clicked() { action = Some("stop"); }
                    let is_playing = self.playing;
                    if eg_key(ui, "play", Vec2::new(metrics.play_key, 40.0), if is_playing { "II" } else { "▶" },
                        is_playing, EgKeyStyle::Primary)
                        .help(if is_playing { "PAUSE" } else { "PLAY" }, if is_playing {
                            "pause here. key: space."
                        } else {
                            "play from the playhead. key: space."
                        }).clicked() {
                        action = Some(if is_playing { "pause" } else { "play" });
                    }
                    let record_control = self.transport_record_control();
                    if eg_key(ui, "record", transport, record_control.icon, record_control.on, EgKeyStyle::Record)
                        .help("RECORD", &record_control.help).clicked() { action = Some("record"); }
                    // COUNT, AUTO, PUNCH and CLICK form one contiguous
                    // two-row block; Session adds Loop on the upper row.
                    let block_plan = plan_transport_block(ui, &metrics, self.view);
                    let (_, block_rect) = ui.allocate_space(block_plan.size());
                    let block_layout = block_plan.layout(block_rect);
                    let count_bars = self.count_in_bars();
                    let count_label = if count_bars == 0 { "COUNT".to_owned() } else { format!("COUNT {count_bars}") };
                    let punch_active = self.project.punch_range.is_some_and(|range| range.active());
                    let loop_active = self.project.arrangement_loop.is_some_and(|range| range.active());
                    let click_enabled = !self.waiting_for_record_start();
                    let mut specs = vec![
                        TransportBlockKeySpec {
                            id: TransportKeyId::Count,
                            label: count_label,
                            on: count_bars != 0,
                            style: EgKeyStyle::Toggle,
                            enabled: !recording,
                        },
                        TransportBlockKeySpec {
                            id: TransportKeyId::Punch,
                            label: "PUNCH".to_owned(),
                            on: punch_active,
                            style: EgKeyStyle::Toggle,
                            enabled: !recording,
                        },
                        TransportBlockKeySpec {
                            id: TransportKeyId::Auto,
                            label: "AUTO".to_owned(),
                            on: self.automation_armed,
                            style: if self.automation_armed { EgKeyStyle::Record } else { EgKeyStyle::Toggle },
                            enabled: true,
                        },
                        TransportBlockKeySpec {
                            id: TransportKeyId::Click,
                            label: "CLICK".to_owned(),
                            on: self.project.metronome_enabled,
                            style: EgKeyStyle::Toggle,
                            enabled: click_enabled,
                        },
                    ];
                    if self.view == View::Session {
                        specs.push(TransportBlockKeySpec {
                            id: TransportKeyId::Loop,
                            label: "⟲".to_owned(),
                            on: loop_active,
                            style: EgKeyStyle::Toggle,
                            enabled: true,
                        });
                    }
                    let block = transport_block_ui(ui, &block_layout, &specs);
                    let count = block.count.help("COUNT-IN", "cycle off, one, two or four bars before recording.");
                    if count.clicked() {
                        self.cycle_count_in_bars();
                    }
                    let auto = block.auto.help("AUTOMATION ARM", if self.automation_armed {
                        "armed: while playing, knob moves write into their automation lanes."
                    } else {
                        "arm to record knob moves into automation lanes while playing."
                    });
                    if auto.clicked() {
                        self.toggle_automation_arm();
                    }
                    let punch = block.punch.help("PUNCH", "record only between the red ruler handles. drag the lower edge of the ruler to set the range.");
                    if punch.clicked() {
                        self.toggle_punch_range();
                    }
                    let click = block.click.help("METRONOME", format!("click track at {:.0}%. scroll on the key for volume.",
                        self.project.metronome_volume * 100.0));
                    if click.clicked() {
                        let click_on = self.project.metronome_enabled;
                        self.set_metronome_enabled(!click_on);
                    }
                    let scroll = if click.hovered() { ui.input(|i| i.smooth_scroll_delta.y) } else { 0.0 };
                    if scroll != 0.0 {
                        self.adjust_metronome_volume(scroll / 400.0);
                    }
                    if let Some(loop_key) = block.loop_key {
                        let loop_key = loop_key.help("LOOP", "set whether the bracket repeats during arrangement playback.");
                        if loop_key.clicked() {
                            self.toggle_arrangement_loop();
                        }
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        // RE-EN restores lanes bypassed by a manual touch while
                        // disarmed. It keeps the second row, right of CLICK.
                        if self.automation_reenable.is_empty() {
                            return;
                        }
                        ui.allocate_space(Vec2::new(metrics.automation_key, 19.0));
                        if eg_key(ui, "automation_reenable", Vec2::new(metrics.automation_key, 19.0),
                            "RE-EN", false, EgKeyStyle::Record)
                            .help("RE-ENABLE AUTOMATION", "restore the automation lane(s) bypassed by a manual touch.")
                            .clicked()
                        {
                            self.reenable_automation();
                        }
                    });
                    ui.add_space(metrics.group_gap);
                    // Position LCD: bars.beats.sixteenths + clock.
                    let tick = self.playback_tick_at(self.playhead_frame);
                    let changes = &self.project.meter_changes;
                    let initial = self.project.time_signature;
                    let (bar, offset) = daw_core::meter::bar_and_offset_of_tick(changes, initial, tick);
                    let meter = daw_core::meter::meter_at(changes, initial, bar);
                    let valid = daw_core::TimeSignature::new(meter.numerator, meter.denominator).unwrap_or_default();
                    let beat_ticks = 4 * PPQ / i64::from(valid.denominator);
                    let bars = bar + 1;
                    let beat = offset / beat_ticks + 1;
                    let sixteenth = (offset % beat_ticks) * 4 / beat_ticks + 1;
                    let hundredths = u128::from(self.playhead_frame) * 100 / u128::from(self.sample_rate);
                    let clock = format!("{:02}:{:02}.{:02}", hundredths / 6000, hundredths / 100 % 60, hundredths % 100);
                    let (lcd, lcd_response) = ui.allocate_exact_size(Vec2::new(metrics.position_lcd, metrics.position_lcd_height), Sense::hover());
                    let painter = ui.painter_at(lcd);
                    eg_lcd_backdrop(&painter, lcd);
                    let [position_column, time_column] = TopBarMetrics::readout_columns(lcd);
                    for (column, label) in [(position_column, "position"), (time_column, "time")] {
                        eg_label(&painter, Pos2::new(column.center().x, lcd.top() + 3.0),
                            egui::Align2::CENTER_TOP, label, EG_EMBER.gamma_multiply(0.45));
                    }
                    let position = self.count_in_display().unwrap_or_else(|| format!("{bars:03}.{beat}.{sixteenth}"));
                    let [(bar_origin, bar_pitch), (clock_origin, clock_pitch)] = metrics.readouts(lcd, &position, &clock);
                    eg_dot_matrix(&painter, bar_origin, &position, bar_pitch, EG_EMBER, true);
                    eg_dot_matrix(&painter, clock_origin, &clock, clock_pitch, EG_EMBER_HI, true);
                    eg_scanlines(&painter, lcd);
                    lcd_response.help("POSITION", "playhead position in bars and in time.");
                    // Tempo LCD: drag the BPM up/down.
                    let bpm = self.playback_tempo_map().bpm_at(MusicalTime::from_ticks(tick))
                        .unwrap_or(120.0);
                    let (tempo_rect, _) = ui.allocate_exact_size(Vec2::new(metrics.tempo_lcd, 46.0), Sense::hover());
                    let painter = ui.painter_at(tempo_rect);
                    eg_lcd_backdrop(&painter, tempo_rect);
                    eg_label(&painter, tempo_rect.left_top() + Vec2::new(8.0, 3.0), egui::Align2::LEFT_TOP,
                        "tempo", EG_EMBER.gamma_multiply(0.45));
                    eg_dot_matrix(&painter, tempo_rect.left_top() + Vec2::new(10.0, 17.0),
                        &format!("{bpm:5.1}").replace(' ', "0"), metrics.tempo_pitch, EG_EMBER, true);
                    eg_scanlines(&painter, tempo_rect);
                    let tempo_response = ui.interact(tempo_rect, egui::Id::new("tempo_lcd_bpm"),
                        if recording { Sense::hover() } else { Sense::click_and_drag() })
                        .on_hover_cursor(egui::CursorIcon::ResizeVertical)
                        .help("TEMPO", "displays the playhead tempo. drag to edit the opening bpm. shift: fine steps.");
                    if tempo_response.dragged() {
                        let fine = ui.input(|i| i.modifiers.shift);
                        let opening = self.project.tempo_map.tempo_at(MusicalTime::ZERO)
                            .map_or(120.0, |tempo| tempo.bpm());
                        let next = (opening - f64::from(tempo_response.drag_delta().y) * if fine { 0.05 } else { 0.25 })
                            .clamp(20.0, 300.0);
                        if (next - opening).abs() > 1e-6 && let Ok(tempo) = Tempo::from_bpm((next * 20.0).round() / 20.0) {
                            let _ = self.project.tempo_map.insert(MusicalTime::ZERO, tempo);
                            self.dirty = true;
                            self.note_recording_plan_changed();
                        }
                    }
                    if tempo_response.drag_stopped() { action = Some("refresh"); }
                    // TAP: tap tempo next to the tempo LCD.
                    let tap_now = Instant::now();
                    let tapping = self.tap.burst_active(tap_now);
                    let tap_key = ui.add_enabled_ui(!recording, |ui| {
                        eg_key(ui, "tap_tempo", Vec2::new(metrics.transport_key, 40.0), "TAP", tapping, EgKeyStyle::Toggle)
                    }).inner.help("TAP TEMPO", "tap on the beat: the tempo follows your last four taps.");
                    if tap_key.clicked() && !recording && self.tap_tempo(tap_now) {
                        action = Some("refresh");
                    }
                    // MIDI learn and computer keyboard, beside TAP. Hidden in
                    // the narrowest bar so the scope keeps its place.
                    if ui.available_width() >= 1200.0 {
                    let midi_active = self.midi_mappings_panel
                        || self.midi_learn.is_some()
                        || self.midi_learn_conflict.is_some();
                    if eg_key(ui, "midi_map", Vec2::new(metrics.click_key, 40.0), "MIDI", midi_active, EgKeyStyle::Toggle)
                        .help("MIDI LEARN", "map a hardware control to a parameter or transport action. key: ctrl+m.").clicked() {
                        self.midi_mappings_panel = !self.midi_mappings_panel;
                    }
                    if eg_key(ui, "computer_keys", Vec2::new(metrics.click_key, 40.0), "KEYS", self.computer_keyboard, EgKeyStyle::Toggle)
                        .help("COMPUTER KEYS", "play the selected midi track from the a-k row. z/x octave, c/v velocity. key: k.").clicked() {
                        self.set_computer_keyboard(!self.computer_keyboard);
                    }
                    }
                    // Time signature: BEATS/BAR over BEAT VALUE.
                    if self.time_signature_block(ui, &metrics, recording) {
                        self.live_meter_pending = true;
                        self.flush_live_meter();
                    }
                    if let Some(take) = self.recorder.as_ref() {
                        let dropped = take.dropped.load(Ordering::Relaxed);
                        ui.label(egui::RichText::new(recording_elapsed(take.progress_frames, self.sample_rate))
                            .font(eg_mono(12.0)).color(EG_REC))
                            .help("TAKE TIME", "length of the microphone audio captured so far.");
                        if dropped != 0 {
                            ui.colored_label(EG_REC, format!("{dropped} LOST"))
                                .help("LOST FRAMES", "input overflowed. check disk load and the source.");
                        }
                    }
                    self.top_bar_left_end = ui.cursor().left();
                    // Right side: output meter, scope, then the hover readout,
                    // which takes whatever width is left.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let dt = ui.input(|i| i.stable_dt);
                        let (peak_left, peak_right) = self.update_master_meters(dt);
                        // Motion rule FX-09: no repaints while stopped and silent.
                        let live = self.playing || !self.master_meters_idle();
                        if live {
                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
                        }
                        self.top_bar_meter_rect = Rect::NOTHING;
                        if ui.available_width() < metrics.meter {
                            return;
                        }
                        let (meter_rect, meter_response) = ui.allocate_exact_size(Vec2::new(metrics.meter, 40.0), Sense::hover());
                        self.top_bar_meter_rect = meter_rect;
                        let painter = ui.painter_at(meter_rect.expand(2.0));
                        // The L and R letters sit beside the ladders, so the legend only names
                        // the meter; "out l/r · peak" ran past the window edge.
                        eg_label(&painter, meter_rect.left_top(), egui::Align2::LEFT_TOP, "out · peak", EG_ASH);
                        let ladder = Vec2::new(metrics.meter - 10.0, 7.0);
                        for (row, meter, letter) in [(0.0, self.master_meter_left, "L"), (1.0, self.master_meter_right, "R")] {
                            let rect = Rect::from_min_size(meter_rect.left_top() + Vec2::new(0.0, 16.0 + row * 10.0), ladder);
                            eg_segment_meter(&painter, rect, meter, 30, false);
                            painter.text(Pos2::new(meter_rect.right(), rect.center().y), egui::Align2::RIGHT_CENTER,
                                letter, eg_mono(8.0), EG_ASH);
                        }
                        meter_response.help("OUTPUT PEAK", master_peak_help(peak_left, peak_right));
                        if ui.available_width() < metrics.scope + ui.spacing().item_spacing.x {
                            return;
                        }
                        let (scope_rect, scope_response) = ui.allocate_exact_size(Vec2::new(metrics.scope, 40.0), Sense::hover());
                        self.top_bar_scope_rect = scope_rect;
                        let painter = ui.painter_at(scope_rect.expand(2.0));
                        // Live master waveform; a flat centre line when stopped and silent.
                        self.refresh_master_scope(scope_rect.width().round() as usize, live);
                        eg_scope(&painter, scope_rect, &self.scope_samples);
                        eg_scanlines(&painter, scope_rect);
                        scope_response.help("SCOPE", "master output waveform, live.");
                        self.hover_help_slot(ui);
                        // Paint last, without allocating a widget or modifying either layout.
                        if !recording && (!self.hover_help.mode.shows_readout() || self.hover_help.slot.is_some()) {
                            let right = self.hover_help.slot.map_or(scope_rect.left(), |(_, r)| r.left());
                            let gap = Rect::from_min_max(Pos2::new(self.top_bar_left_end, scope_rect.top()),
                                Pos2::new(right, scope_rect.bottom()));
                            let bar_ticks = bar_ticks_for(valid);
                            let phase = offset as f32 / bar_ticks as f32;
                            let bar_seconds = bar_ticks as f64 / PPQ as f64 * 60.0 / bpm;
                            self.oled.paint(ui, gap, self.playing.then_some((bar, phase)),
                                bar_seconds, self.arrangement_seek_revision);
                        }
                    });
                });
                ui.add_space(4.0);
                // Keep the narrow layout stable when playback exposes additional controls.
                let mut split_controls = ui.available_width() < 1500.0;
                // ---- Menus, track controls and seek
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    // Menu titles are text buttons: boxed, lamp legend,
                    // cobalt under the pointer (owner, 13 Dec 2026).
                    let menu_bar_visuals = ui.visuals().clone();
                    ui.menu_button(eg_toolbar_legend("FILE"), |ui| { eg_menu_body(ui);
                        if ui.add(egui::Button::new("new project").shortcut_text("ctrl+n"))
                            .help("NEW PROJECT", "start an empty project. unsaved work is saved, discarded or kept first.")
                            .clicked() {
                            action = Some("new_project"); ui.close();
                        }
                        if ui.add(egui::Button::new("open…").shortcut_text("ctrl+o")).help("OPEN", "open a saved rusty project.").clicked() {
                            action = Some("open"); ui.close();
                        }
                        if ui.add(egui::Button::new("save").shortcut_text("ctrl+s")).help("SAVE", "save the project to its file.").clicked() {
                            action = Some("save"); ui.close();
                        }
                        if ui.button("save as…").help("SAVE AS", "save the project under a new name or folder.").clicked() {
                            action = Some("save_as"); ui.close();
                        }
                        if ui.button("collect all and save")
                            .help("COLLECT MEDIA", "copy referenced media into this project's media folder and save portable references.")
                            .clicked() { action = Some("collect_media"); ui.close(); }
                        if ui.button("recover this project's autosave…")
                            .help("RECOVER", "open a valid autosave, then use save as.")
                            .clicked() { action = Some("recover"); ui.close(); }
                        if ui.button("save as template…")
                            .help("SAVE TEMPLATE", "save this project's setup, with copies of its media, as a reusable template.")
                            .clicked() { action = Some("save_template"); ui.close(); }
                        if ui.button("new from template…")
                            .help("NEW FROM TEMPLATE", "start an unsaved project from a template.")
                            .clicked() { action = Some("new_template"); ui.close(); }
                        if ui.button("open demo song")
                            .help("DEMO SONG", "open the built-in example song as an unsaved project.")
                            .clicked() { action = Some("demo_song"); ui.close(); }
                        if ui.button("export…")
                            .help("EXPORT", "render the arrangement mix, tracks, stems or midi.").clicked() {
                            action = Some("export"); ui.close();
                        }
                        ui.separator();
                        if ui.button("import audio…").help("IMPORT", "add a wav, flac, mp3 or ogg file.").clicked() {
                            action = Some("audio"); ui.close();
                        }
                        if ui.button("import midi file…")
                            .on_hover_text("open a .mid file: each midi track becomes a rusty track with notes, cc and pitch bend")
                            .clicked() { action = Some("import_midi"); ui.close(); }
                        if ui.button("export midi clip…")
                            .on_hover_text("save the selected midi clip as a type 1 .mid file at 960 ppq")
                            .clicked() { action = Some("export_midi_clip"); ui.close(); }
                        if ui.button("export all midi…")
                            .on_hover_text("save every midi track of the arrangement as one type 1 .mid file with tempo")
                            .clicked() { action = Some("export_midi_all"); ui.close(); }
                    }).response.help("FILE", "open, save, recover, import and export.");
                    ui.menu_button(eg_toolbar_legend("EDIT"), |ui| { eg_menu_body(ui);
                        if ui.add_enabled(self.history.can_undo(),
                            egui::Button::new("undo").shortcut_text("ctrl+z"))
                            .help("UNDO", "undo the last change to notes, clips or tracks.")
                            .clicked() { action = Some("undo"); ui.close(); }
                        if ui.add_enabled(self.history.can_redo(),
                            egui::Button::new("redo").shortcut_text("ctrl+shift+z"))
                            .help("REDO", "redo the change you just undid.")
                            .clicked() { action = Some("redo"); ui.close(); }
                        ui.separator();
                        if ui.add_enabled(self.selected_clip.is_some(),
                            egui::Button::new("copy").shortcut_text("ctrl+c"))
                            .help("COPY", "copy the selected clips.")
                            .clicked() { action = Some("copy_clip"); ui.close(); }
                        if ui.add_enabled(!self.clip_clipboard.is_empty(),
                            egui::Button::new("paste").shortcut_text("ctrl+v"))
                            .help("PASTE", "paste the copied clips at the playhead.")
                            .clicked() { action = Some("paste_clip"); ui.close(); }
                        if ui.add_enabled(self.selected_clip.is_some(),
                            egui::Button::new("duplicate").shortcut_text("ctrl+d"))
                            .help("DUPLICATE", "place a copy of the selected clips right after them.")
                            .clicked() { action = Some("duplicate_clip"); ui.close(); }
                        if ui.add_enabled(self.view == View::Arrangement && self.selected_clip.is_some(),
                            egui::Button::new("split").shortcut_text("s"))
                            .help("SPLIT", "cut the selected clip in two at the playhead.")
                            .clicked() { action = Some("split_clip"); ui.close(); }
                        let note_target = self.piano_editable_clip().is_some();
                        let has_notes = note_target && !self.piano_selection.is_empty();
                        let (label, help, enabled) = match self.edit_focus {
                            EditFocus::Clips if self.midi_detail_owns_edits() =>
                                ("delete notes", "delete only the selected notes.", has_notes),
                            EditFocus::Clips =>
                                ("delete clips", "delete the selected clips.", self.selected_clip.is_some()),
                            EditFocus::Automation =>
                                ("delete points", "delete the selected automation points.", !self.automation_selected.is_empty()),
                            EditFocus::Channel =>
                                ("delete", "select notes, clips or automation points first.", false),
                        };
                        if ui.add_enabled(enabled && !self.settings.open && !self.show_devices
                                && self.piano_tool_dialog.is_none(),
                            egui::Button::new(label).shortcut_text("del"))
                            .help("DELETE", help)
                            .clicked() { action = Some("delete_selection"); ui.close(); }
                        ui.separator();
                        if ui.add_enabled(has_notes,
                            egui::Button::new("copy notes").shortcut_text("ctrl+c"))
                            .help("COPY NOTES", "copy the selected notes with the rests inside the selection.")
                            .clicked() { action = Some("copy_notes"); ui.close(); }
                        if ui.add_enabled(has_notes,
                            egui::Button::new("cut notes").shortcut_text("ctrl+x"))
                            .help("CUT NOTES", "copy the selected notes, then remove only those notes.")
                            .clicked() { action = Some("cut_notes"); ui.close(); }
                        if ui.add_enabled(note_target && self.piano_phrase.is_some()
                                && self.piano_insertion.is_some(),
                            egui::Button::new("paste notes").shortcut_text("ctrl+v"))
                            .help("PASTE NOTES", "paste the copied phrase once at the ruler paste line.")
                            .clicked() { action = Some("paste_notes"); ui.close(); }
                    }).response.help("EDIT", "undo, copy, paste, split and delete. note actions follow the piano roll.");
                    ui.menu_button(eg_toolbar_legend("VIEW"), |ui| { eg_menu_body(ui);
                        if self.view == View::Arrangement {
                            let id = egui::Id::new("show_arrangement_tempo");
                            let mut shown = ui.ctx().data(|data| data.get_temp::<bool>(id)).unwrap_or(false);
                            if ui.checkbox(&mut shown, "tempo lane").changed() {
                                ui.ctx().data_mut(|data| data.insert_temp(id, shown));
                                ui.close();
                            }
                        }
                        if ui.add(egui::Button::new("audio and midi…").shortcut_text("F3"))
                            .help("AUDIO / MIDI", "open settings on DEVICES: audio inputs and the midi keyboard.")
                            .clicked() {
                            self.open_settings(SettingsSection::Devices);
                            ui.close();
                        }
                        ui.separator();
                        if ui.checkbox(&mut self.history_panel_open, "history")
                            .help("HISTORY", "every recorded edit with a label. click a step to jump there.")
                            .changed() { ui.close(); }
                        ui.separator();
                        self.hover_help_mode_menu(ui);
                    }).response.help("VIEW", "tempo lane, audio / midi devices and hover help.");
                    self.plugins_menu(ui);
                    // Boxed like the menu titles; lit while settings are open.
                    if ui.add(egui::Button::new(eg_toolbar_legend("SETTINGS")).selected(self.settings.open))
                        .help("SETTINGS", "open preferences. F1 or ctrl+/ searches settings, help, and shortcuts.")
                        .clicked()
                    {
                        self.toggle_settings(None);
                    }
                    // The rest of the row keeps the shared key look.
                    *ui.visuals_mut() = menu_bar_visuals;
                    ui.separator();
                    if ui.button(eg_toolbar_legend("+ AUDIO")).help("ADD AUDIO", "import audio onto the selected audio track.").clicked() {
                        action = Some("audio");
                    }
                    if ui.button(eg_toolbar_legend("+ MIDI")).help("ADD MIDI", "add a midi instrument track.").clicked() {
                        action = Some("midi");
                    }
                    if midi_track_selected {
                        let overdub = ui.add_enabled_ui(!recording, |ui| {
                            eg_key(ui, "midi_overdub", Vec2::new(34.0, 20.0), "OVR", self.midi_overdub, EgKeyStyle::Toggle)
                        }).inner.help("MIDI OVERDUB", "add notes and controllers to the arrangement clip under the playhead. in a gap, record a new clip.");
                        if overdub.clicked() { self.midi_overdub = !self.midi_overdub; }
                    }
                    if self.midi_capture_track().is_some()
                        && ui.add_enabled(!recording, egui::Button::new(eg_toolbar_legend("CAPTURE")))
                            .help("CAPTURE MIDI", "make an arrangement clip from recent hardware midi. ctrl+shift+r.")
                            .clicked()
                    {
                        self.capture_recent_midi(live_clock_ns());
                    }
                    if ui.button(eg_toolbar_legend("+ GROUP")).help("ADD GROUP", "add an empty group bus.").clicked() {
                        action = Some("group");
                    }
                    if self.playing && self.playback_view == View::Session
                        && ui.small_button("back to arrangement")
                            .help("back to arrangement", "return playback to the timeline without stopping the transport.")
                            .clicked()
                    {
                        action = Some("back_to_arrangement");
                    }
                    ui.separator();
                    let end = self.max_project_seconds().max(10.0) as f32;
                    let frame = self.seek_preview_frame.unwrap_or(self.playhead_frame);
                    let mut position = (frame as f32 / self.sample_rate as f32).min(end);
                    let mut response = eg_fader(ui, &mut position, end, 0.0, Vec2::new(180.0, 16.0), false, EG_EMBER)
                        .help("SEEK", "click or drag to move the playhead. the wheel nudges it; double-click returns to the start.");
                    if response.clicked() && !response.double_clicked() && let Some(pointer) = response.interact_pointer_pos() {
                        let track = response.rect.shrink2(Vec2::new(6.0, 0.0));
                        position = ((pointer.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0) * end;
                        response.mark_changed();
                    }
                    if response.changed() {
                        self.seek_preview_frame = Some((position as f64 * self.sample_rate as f64) as u64);
                    }
                    if (response.drag_stopped() || (response.changed() && !response.dragged()))
                        && let Some(target) = self.seek_preview_frame.take() { self.seek_to_frame(target); }
                    // Capture, OVR and Session playback actions can use the space
                    // that the grid and project controls need on a regular row.
                    split_controls |= ui.available_width() < TOP_BAR_INLINE_PROJECT_WIDTH;
                    if !split_controls && self.grid_and_project_controls(ui, recording) {
                        action = Some("save");
                    }
                });
                if split_controls {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if self.grid_and_project_controls(ui, recording) {
                            action = Some("save");
                        }
                    });
                }
            });
        self.menu_action(action);
    }

    fn return_to_start_action(&mut self) -> Option<&'static str> {
        if self.transport_take_active() {
            self.error = Some(
                "stop the current take before returning to the start: moving the transport while armed would misalign the recording."
                    .into(),
            );
            None
        } else {
            self.playhead_frame = 0;
            let _ = self.note_explicit_transport_change();
            self.explicit_restart_destination = Some((0, self.transport_context_revision));
            self.oled.reset_motion();
            Some("refresh")
        }
    }

    /// Apply one top-bar or Edit menu action. The Edit menu's note entries go
    /// through the same piano commands as the keyboard.
    fn menu_action(&mut self, action: Option<&str>) {
        match action {
            Some("new_project") => self.new_project_request(NewProjectTarget::Blank),
            Some("demo_song") => self.new_project_request(NewProjectTarget::Demo),
            Some("back_to_arrangement") => self.back_to_arrangement(),
            Some("play") => self.start_playback(),
            Some("pause") => self.pause_playback(),
            Some("stop") => self.stop_playback(),
            Some("refresh") => self.restart_stream(),
            Some("open") => self.open_project(),
            Some("save") => self.save_project(false),
            Some("save_as") => self.save_project(true),
            Some("collect_media") => self.collect_all_and_save(),
            Some("recover") => self.recover_autosave(),
            Some("save_template") => self.open_template_save(),
            Some("new_template") => self.open_template_new(),
            Some("audio") => {
                if let Some(path) = Self::pick_path(false, true) { self.import_audio(path); }
            }
            Some("midi") => self.add_midi_track_from_ui(),
            Some("import_midi") => {
                if let Some(path) = Self::pick_midi_path(false, "") { self.import_midi_file(&path, None); }
            }
            Some("export_midi_clip") => self.export_midi_file(false),
            Some("export_midi_all") => self.export_midi_file(true),
            Some("record") => self.toggle_recording(),
            Some("undo") => self.history_step(false),
            Some("redo") => self.history_step(true),
            Some("copy_clip") => { self.copy_selected_clip(); }
            Some("paste_clip") => self.paste_clip(),
            Some("duplicate_clip") => self.duplicate_selected_clip(),
            Some("split_clip") => self.split_selected_clip(),
            Some("delete_selection") => self.delete_edit_selection(),
            Some("copy_notes") => {
                self.piano_keyboard_focus = true;
                self.piano_note_owned = true;
                self.edit_focus = EditFocus::Clips;
                self.piano_copy();
            }
            Some("cut_notes") => {
                self.piano_keyboard_focus = true;
                self.piano_note_owned = true;
                self.edit_focus = EditFocus::Clips;
                self.piano_cut();
            }
            Some("paste_notes") => {
                self.piano_keyboard_focus = true;
                self.piano_note_owned = true;
                self.edit_focus = EditFocus::Clips;
                self.piano_paste();
            }
            Some("export") => self.open_arrangement_export(),
            Some("group") => self.apply_track_action(TrackAction::NewGroup(None)),
            _ => {}
        }
    }
}

impl Studio {
    fn meter_clock_update(&self) -> Result<daw_engine::session::SessionSceneClockUpdate, &'static str> {
        daw_engine::session::SessionSceneClockUpdate::for_meter(
            self.playback_tempo_map(), self.sample_rate, self.project.time_signature,
            &self.project.meter_changes,
        )
    }

    fn flush_live_meter(&mut self) {
        if !self.playing {
            self.live_meter_pending = false;
        }
        if !self.live_meter_pending {
            return;
        }
        self.observe_clock_adoption();
        if self.pending_performance_scene.is_some() || self.external_clock.pending.is_some() {
            return;
        }
        let Ok(update) = self.meter_clock_update() else {
            self.live_meter_pending = false;
            self.error = Some("could not update the playback meter".into());
            return;
        };
        if let Some(driver) = self.driver.as_mut()
            && driver.controller().schedule_session_scene(update).is_ok()
        {
            self.live_meter_pending = false;
        }
    }

    fn meter_edit_allowed(&mut self) -> bool {
        if self.pending_performance_scene.is_some() {
            self.error = Some("wait for the queued scene to launch, then edit the meter.".into());
            return false;
        }
        true
    }

    /// Set the time signature from a top-bar control. True when it changed.
    fn set_time_signature(&mut self, numerator: u8, denominator: u8) -> bool {
        let Ok(signature) = TimeSignature::new(numerator, denominator) else { return false };
        if !self.meter_edit_allowed() {
            return false;
        }
        let legacy_override = self.project.meter_changes.first().is_some_and(|&(bar, _)| bar == 0);
        if signature == self.project.time_signature && !legacy_override {
            return false;
        }
        // Older files may store an explicit override at bar zero. Editing the
        // opening signature folds it into the project's initial meter.
        if legacy_override {
            self.project.meter_changes.remove(0);
        }
        self.project.time_signature = signature;
        self.dirty = true;
        self.note_recording_plan_changed();
        true
    }

    /// BEATS/BAR over BEAT VALUE, after the tempo LCD. Drag, scroll or click
    /// a value (click opens a list); the small keys step down and up. Locked
    /// while recording. Returns true when the signature changed.
    fn time_signature_block(&mut self, ui: &mut egui::Ui, metrics: &TopBarMetrics, recording: bool) -> bool {
        let (block, _) = ui.allocate_exact_size(Vec2::new(metrics.signature_block, 46.0), Sense::hover());
        let key = 16.0;
        let lcd_w = (eg_dot_matrix_width("1/16", metrics.signature_pitch) + 8.0).ceil();
        let mut changed = false;
        for (row, beats) in [(0.0, true), (1.0, false)] {
            let top = block.top() + 2.0 + row * 22.0;
            let row_rect = Rect::from_min_max(Pos2::new(block.left(), top), Pos2::new(block.right(), top + 20.0));
            let up_rect = Rect::from_center_size(Pos2::new(row_rect.right() - key * 0.5, row_rect.center().y), Vec2::splat(key));
            let down_rect = up_rect.translate(Vec2::new(-(key + 2.0), 0.0));
            let lcd = Rect::from_min_max(Pos2::new(down_rect.left() - 3.0 - lcd_w, row_rect.top()),
                Pos2::new(down_rect.left() - 3.0, row_rect.bottom()));
            let (title, [help, decrease_help, increase_help]) = TIME_SIGNATURE_HELP[usize::from(!beats)];
            let (label, id) = if beats {
                ("BEATS/BAR", "beats_per_bar")
            } else {
                ("BEAT VALUE", "beat_value")
            };
            let painter = ui.painter_at(row_rect);
            painter.text(Pos2::new(row_rect.left(), row_rect.center().y), egui::Align2::LEFT_CENTER,
                label, eg_mono(8.0), EG_ASH);
            let signature = self.opening_time_signature();
            let text = if beats {
                signature.numerator.to_string()
            } else {
                format!("1/{}", signature.denominator)
            };
            let response = ui.interact(lcd, egui::Id::new(("time_signature_lcd", id)),
                if recording { Sense::hover() } else { Sense::click_and_drag() })
                .on_hover_cursor(egui::CursorIcon::ResizeVertical)
                .help(title, help);
            let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
            eg_lcd_backdrop(&painter, lcd);
            if response.hovered() || open {
                painter.rect_stroke(lcd.shrink(1.5), 3.0, Stroke::new(1.0_f32, EG_EMBER.gamma_multiply(0.35)),
                    egui::StrokeKind::Inside);
            }
            let width = eg_dot_matrix_width(&text, metrics.signature_pitch);
            eg_dot_matrix(&painter, Pos2::new(lcd.right() - 4.0 - width,
                lcd.center().y - metrics.signature_pitch * 3.5), &text, metrics.signature_pitch, EG_EMBER_HI, true);
            eg_scanlines(&painter, lcd);
            let mut steps = if recording { 0 } else { eg_step_gesture(ui, &response) };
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
                                if ui.selectable_label(signature.numerator == value, format!("{value:>2}"))
                                    .help("BEATS PER BAR", format!("{value} beats in every bar.")).clicked() {
                                    pick = Some(value);
                                }
                            }
                        } else {
                            for value in BEAT_VALUES {
                                if ui.selectable_label(signature.denominator == value, format!("1/{value}"))
                                    .help("BEAT VALUE", format!("each beat is a 1/{value} note.")).clicked() {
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
                let clicked = ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    if recording {
                        ui.disable();
                    }
                    eg_key(ui, (id, step), Vec2::splat(key), glyph, false, EgKeyStyle::Toggle)
                        .help(title, key_help).clicked()
                }).inner;
                if clicked {
                    steps += step;
                }
            }
            if recording {
                continue;
            }
            let signature = self.opening_time_signature();
            let (numerator, denominator) = if beats {
                (pick.unwrap_or_else(|| step_beats_per_bar(signature.numerator, steps)), signature.denominator)
            } else {
                // Up means a shorter beat: 1/4 to 1/8.
                (signature.numerator, pick.unwrap_or_else(|| step_beat_value(signature.denominator, steps)))
            };
            changed |= self.set_time_signature(numerator, denominator);
        }
        changed
    }

    /// Row-2 GRID selector: dot-matrix readout (click for the list, scroll to
    /// step), finer/coarser keys and the SNAP key.
    fn grid_and_project_controls(&mut self, ui: &mut egui::Ui, recording: bool) -> bool {
        let mut save = false;
        self.grid_selector(ui);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button(eg_legend("SAVE")).help("SAVE", "save the project. key: ctrl+s.").clicked() { save = true; }
            ui.add(egui::TextEdit::singleline(&mut self.project.name)
                .text_color(EG_BONE).desired_width(150.0).hint_text("project")).help("PROJECT NAME", "Name of this project. Click to rename it.");
            if self.dirty {
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                eg_led(ui.painter(), dot.center(), true, EG_EMBER);
                help_at(ui, dot, "UNSAVED", "the project has changes that are not saved yet.");
            }
            let previous = self.backend;
            let native_pipewire = self.offer_native_pipewire();
            ui.add_enabled_ui(!recording, |ui| {
                egui::ComboBox::from_id_salt("slate_output_backend")
                    .selected_text(match self.backend {
                        Backend::Alsa => "ALSA",
                        Backend::PulseAudio => "PULSE",
                        Backend::Jack => "JACK",
                        Backend::PipeWire => "PIPEWIRE",
                    })
                    .width(72.0)
                    .show_ui(ui, |ui| { eg_menu_body(ui);
                        ui.selectable_value(&mut self.backend, Backend::Alsa,
                            "alsa · low latency");
                        ui.selectable_value(&mut self.backend, Backend::PulseAudio,
                            "pulseaudio · buffered");
                        ui.selectable_value(&mut self.backend, Backend::Jack,
                            "pipewire / jack");
                        if native_pipewire {
                            ui.selectable_value(&mut self.backend, Backend::PipeWire, "pipewire (new)");
                        }
                    }).response.help("OUTPUT", "audio system for playback: alsa, pulseaudio or jack.");
            });
            if self.backend != previous {
                // Same path as Settings > AUDIO: saved, then the stream reopens.
                let chosen = std::mem::replace(&mut self.backend, previous);
                self.set_backend(chosen);
            }
            let fallback = self.current_audio_driver().is_some_and(|driver| driver.fallback_reason().is_some());
            let (label, color) = if fallback { ("REQUESTED", EG_AMBER) } else { ("OUTPUT", EG_ASH) };
            ui.label(egui::RichText::new(label).font(eg_mono(9.5)).color(color));
        });
        save
    }

    fn grid_selector(&mut self, ui: &mut egui::Ui) {
        const GRID_HELP: &str = "arrangement grid: what you see and what clips snap to. does not change any notes. q toggles snap.";
        ui.separator();
        ui.label(egui::RichText::new("GRID").font(eg_mono(9.5)).color(EG_ASH));
        let (rect, response) = ui.allocate_exact_size(Vec2::new(64.0, 22.0), Sense::click());
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand).help("GRID", GRID_HELP);
        let painter = ui.painter_at(rect);
        eg_lcd_backdrop(&painter, rect);
        let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
        if response.hovered() || open {
            painter.rect_stroke(rect.shrink(1.5), 3.0, Stroke::new(1.0_f32, EG_EMBER.gamma_multiply(0.35)),
                egui::StrokeKind::Inside);
        }
        let text = self.effective_arrange_grid().lcd_label();
        let color = if self.snap { EG_EMBER } else { EG_EMBER.gamma_multiply(0.5) };
        eg_dot_matrix(&painter, Pos2::new(rect.center().x - eg_dot_matrix_width(text, 2.0) * 0.5, rect.top() + 4.0),
            text, 2.0, color, self.snap);
        eg_scanlines(&painter, rect);
        // Scroll up: coarser.
        let scroll = eg_step_gesture(ui, &response);
        let mut choice = None;
        let current = self.grid;
        egui::Popup::from_toggle_button_response(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.label(egui::RichText::new("GRID").font(eg_mono(9.5)).color(EG_ASH));
                for grid in ARRANGE_GRIDS {
                    if ui.radio(grid == current, grid.label()).help("GRID", GRID_HELP).clicked() {
                        choice = Some(GridChoice::Spacing(grid));
                        ui.close();
                    }
                }
            });
        if let Some(choice) = choice {
            self.apply_grid_choice(choice);
        }
        // Right-click keeps the grid-size menu that used to hang off the
        // duplicate Arrangement SNAP key. Give the popup its own id so it
        // cannot collide with the left-click GRID popup.
        let mut context_choice = None;
        let (grid_now, snap_now) = (self.grid, self.snap);
        egui::Popup::context_menu(&response)
            .id(egui::Id::new("arrangement_grid_context_menu"))
            .show(|ui| grid_menu(ui, grid_now, snap_now, &mut context_choice));
        if let Some(choice) = context_choice {
            self.apply_grid_choice(choice);
        }
        for _ in 0..scroll.unsigned_abs() {
            self.step_arrange_grid(scroll < 0);
        }
        if eg_key(ui, "grid_finer", Vec2::splat(22.0), "‹", false, EgKeyStyle::Toggle)
            .help("FINER GRID", "smaller grid steps, down to 1/32.").clicked() {
            self.step_arrange_grid(true);
        }
        if eg_key(ui, "grid_coarser", Vec2::splat(22.0), "›", false, EgKeyStyle::Toggle)
            .help("COARSER GRID", "larger grid steps, up to 4 bars.").clicked() {
            self.step_arrange_grid(false);
        }
        if eg_key(ui, "grid_snap", Vec2::new(50.0, 22.0), "SNAP", self.snap, EgKeyStyle::Toggle)
            .help("SNAP", "snap clips to the grid. key q.").clicked() {
            self.snap = !self.snap;
        }
        let adaptive = self.arrange_grid_mode == EditorGridMode::Adaptive;
        if eg_key(ui, "grid_mode", Vec2::new(56.0, 22.0), "ADAPT", adaptive, EgKeyStyle::Toggle)
            .help("ADAPTIVE GRID", "on: the grid follows zoom and shows the finest readable division. off: it stays at the chosen division. the chosen division is kept.").clicked() {
            self.set_arrange_grid_mode(self.arrange_grid_mode.toggled());
        }
    }

    fn arrangement_loop_key(&mut self, ui: &mut egui::Ui, size: Vec2, legend: &str) {
        let looping = self.project.arrangement_loop.is_some_and(|range| range.active());
        let (style, help) = if self.view == View::Arrangement {
            (EgKeyStyle::Loop, "repeat the bracket in the ruler. key: l.")
        } else {
            (EgKeyStyle::Toggle, "set whether the bracket repeats during arrangement playback.")
        };
        if eg_key(ui, "loop", size, legend, looping, style)
            .help("LOOP", help).clicked() {
            self.toggle_arrangement_loop();
        }
    }

    fn studio_arrangement(&mut self, ui: &mut egui::Ui) {
        let mut marker_ui = MarkerUiState::load(ui.ctx());
        marker_ui.begin_arrangement_frame(ui.ctx());
        let marker_wants_keyboard = ui.ctx().wants_keyboard_input();
        let marker_modal_open = self.settings.open
            || self.show_devices
            || self.piano_tool_dialog.is_some()
            || self.new_project_prompt.is_some();
        let marker_add_key = !marker_wants_keyboard
            && !marker_modal_open
            && ui.input(|input| input.key_pressed(egui::Key::M) && !input.modifiers.command);
        let marker_scope = marker_project_scope(self.project_path.as_deref(), &self.project);
        marker_ui.observe_project(&self.project.markers, marker_scope, marker_add_key);
        let marker_press = marker_pointer_press(ui.ctx());
        if let Some(pos) = marker_press
            && self.marker_rename.is_none()
            && (!marker_ui.show || marker_ui.last_lane.is_none_or(|lane| !lane.contains(pos)))
        {
            marker_ui.clear_marker_context();
        }
        if marker_external_keyboard_owner(self, ui.ctx())
            && !marker_ui.rename_closed_this_frame(ui.ctx())
        {
            marker_ui.clear_marker_context();
        }
        if !marker_ui.show {
            marker_ui.clear_marker_context();
        }
        let markers_visible = marker_ui.show;
        let mut toggle_markers_visibility = false;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(format!(
                "{:02} TRK · {:02} CLP", self.project.tracks.len(), self.clip_count()
            )).font(eg_mono(10.0)).color(EG_ASH))
                .help("COUNT", "number of tracks and clips in the song.");
            ui.add_space(8.0);
            ui.label(egui::RichText::new("ZOOM").font(eg_mono(9.0)).color(EG_ASH));
            let span = (ARRANGE_ZOOM.1 / ARRANGE_ZOOM.0).ln();
            let mut zoom_normal = (self.zoom / ARRANGE_ZOOM.0).ln() / span;
            let unity = (ARRANGE_ZOOM_DEFAULT / ARRANGE_ZOOM.0).ln() / span;
            if eg_fader(ui, &mut zoom_normal, 1.0, unity, Vec2::new(96.0, 16.0), false, EG_COBALT)
                .help("ZOOM", "timeline zoom. drag or wheel; ctrl+scroll also zooms; double-click or ctrl+0 resets.")
                .changed() {
                self.zoom = (ARRANGE_ZOOM.0 * (zoom_normal * span).exp()).clamp(ARRANGE_ZOOM.0, ARRANGE_ZOOM.1);
            }
            ui.add_space(8.0);
            if eg_key(ui, "arrangement-fit", Vec2::new(40.0, 18.0), "FIT", false,
                EgKeyStyle::Toggle)
                .help("ZOOM TO FIT (Z)", "show the whole song. shift+z zooms to the selected clips.")
                .clicked() {
                self.zoom_to_fit_arrangement();
            }
            if eg_key(ui, "arrangement-follow", Vec2::new(62.0, 18.0), "FOLLOW",
                self.follow_playhead, EgKeyStyle::Toggle)
                .help("FOLLOW PLAYHEAD", "scroll the timeline to keep the playhead visible.")
                .clicked() {
                self.follow_playhead = !self.follow_playhead;
            }
            self.arrangement_loop_key(ui, Vec2::new(52.0, 18.0), "LOOP");
            // Always-reachable MARKERS show/hide key beside the ruler controls;
            // the toolbar row never scrolls horizontally with the timeline.
            let toggle = eg_key(ui, "markers_visibility", Vec2::new(78.0, 18.0), "MARKERS",
                markers_visible, EgKeyStyle::Toggle)
                .help("MARKERS (F6)", if markers_visible {
                    "song locations row. click to hide it; markers, loop and playback stay intact."
                } else {
                    "show the song markers row to read and edit named locations."
                });
            if toggle.clicked() {
                toggle_markers_visibility = true;
            }
        });
        ui.add_space(4.0);
        let keyboard_clip_request = self.midi_lane_keyboard_request(ui.ctx());
        let recording = self.audio_take_active();
        if self.transport_take_active() {
            ui.colored_label(RECORDING_RED,
                "seeking is disabled during a take. stop recording before moving the playhead.");
        }

        let tempo = self.project.tempo_map.tempo_at(MusicalTime::ZERO)
            .map_or(120.0, |t| t.bpm());
        let seconds_per_beat = 60.0 / tempo;
        let input_meters = self.visible_input_meters();
        let takes = self.recording_track_displays();
        let recording_end = takes.first().map_or(0.0, |take| {
            take.start_frame.saturating_add(take.frames) as f64 / f64::from(self.sample_rate)
        });
        let end_seconds = self.max_project_seconds().max(recording_end).max(32.0);
        let end_tick = self.tick_at_frame((end_seconds * f64::from(self.sample_rate)) as u64)
            .max(self.arrangement_end_tick());
        let tempo_end = self.project.tempo_map.changes().next_back().map_or(0, |(at, _)| at.ticks());
        let meter_end = self.project.meter_changes.last().map_or(0, |&(bar, _)| {
            daw_core::meter::bar_start_tick(&self.project.meter_changes, self.project.time_signature, u64::from(bar))
        });
        let beats = (end_tick.max(tempo_end).max(meter_end).div_euclid(PPQ) as usize + 24).clamp(64, 3000);
        let width = TRACK_HEADER_W + beats as f32 * self.zoom + 12.0;
        let visible_tracks: Vec<_> = self.project.tracks.iter().enumerate()
            .filter_map(|(index, track)| {
                let mut depth = 0;
                for group in self.project.group_ancestors(track) {
                    if self.folded_arrangement_groups.contains(&group.id) {
                        return None;
                    }
                    depth += 1;
                }
                Some((index, depth))
            }).collect();
        let track_height = visible_tracks.iter()
            .map(|&(index, _)| arrangement_row_total_height(&self.project.tracks[index]))
            .sum::<f32>();
        let show_tempo = ui.ctx().data(|data| data.get_temp::<bool>(egui::Id::new("show_arrangement_tempo"))).unwrap_or(false);
        let marker_editable = self.read_only.is_none();
        // Escape cancels an in-flight marker drag without touching the project
        // and closes the marker list. A rename window handles its own escape.
        let escape_pressed = ui.input(|input| input.key_pressed(egui::Key::Escape));
        if escape_pressed && marker_ui.drag.take().is_some() {
            self.status = "marker move canceled".into();
            ui.ctx().request_repaint();
        }
        if escape_pressed && marker_ui.list_open && self.marker_rename.is_none() {
            marker_ui.list_open = false;
        }
        if escape_pressed {
            marker_ui.pending_jump = None;
        }
        // A single click waits through egui's double-click window. A second
        // click opens rename and clears the pending jump, so editing never
        // seeks the playhead first.
        let marker_now = ui.ctx().input(|input| input.time);
        if let Some(pending) = marker_ui.pending_jump {
            if marker_now < pending.deadline {
                ui.ctx().request_repaint_after(Duration::from_secs_f64(
                    (pending.deadline - marker_now).max(0.0),
                ));
            } else if !ui.ctx().input(|input| input.pointer.primary_down()) {
                marker_ui.pending_jump = None;
                if let Some(tick) = self.project.markers.iter()
                    .find(|marker| marker.id == pending.id)
                    .map(|marker| marker.at.ticks())
                {
                    marker_ui.selected = Some(pending.id);
                    self.jump_to_marker_tick(tick);
                    if !self.audio_take_active()
                        && let Some(name) = self.project.markers.iter()
                            .find(|marker| marker.id == pending.id)
                            .map(|marker| marker_display_name(marker).to_string())
                    {
                        let readout = marker_readout(tick, self.project.time_signature,
                            &self.project.meter_changes, &self.project.tempo_map, self.sample_rate);
                        self.status = format!("marker {name} · {readout}");
                    }
                    ui.ctx().request_repaint();
                }
            }
        }
        // Comma/period navigation is dispatched by Studio::editor_shortcuts.
        // When the playhead lands on a visible marker, highlight and focus
        // the reached marker so keyboard-only editing stays deliberate.
        let marker_keyboard_blocked = marker_shortcuts_blocked(self, ui.ctx());
        let nav_key = ui.input(|input| {
            input.key_pressed(egui::Key::Comma) || input.key_pressed(egui::Key::Period)
        });
        if nav_key && self.marker_rename.is_none() && !ui.ctx().wants_keyboard_input() {
            let tick = self.tick_at_frame(self.playhead_frame);
            let mut on_tick: Vec<&daw_core::Marker> = self.project.markers.iter()
                .filter(|marker| marker.at.ticks() == tick)
                .collect();
            on_tick.sort_by_key(|marker| marker.id);
            let picked = marker_ui.selected
                .and_then(|id| on_tick.iter().find(|marker| marker.id == id).copied())
                .or_else(|| on_tick.first().copied());
            if let Some(marker) = picked && marker_ui.show {
                if marker_keyboard_blocked {
                    marker_ui.selected = Some(marker.id);
                    marker_ui.focused = None;
                } else {
                    marker_ui.focus_marker(marker.id);
                }
            }
        }
        // Marker keyboard equivalents use keys the global Arrangement map
        // leaves free: F2 rename, Ctrl+Left/Right move, Ctrl+Delete remove,
        // F4 list, F6 show/hide. F4/F6 are global marker controls; the three
        // edit keys are consumed only while a visible marker holds explicit
        // marker focus, so hidden or unfocused markers never steal them.
        if !marker_keyboard_blocked {
            let marker_focus_id = marker_ui.focused_marker();
            let (key_f4, key_f6, key_f2, key_left, key_right, key_delete) =
                ui.ctx().input_mut(|input| (
                    input.consume_key(egui::Modifiers::NONE, egui::Key::F4),
                    input.consume_key(egui::Modifiers::NONE, egui::Key::F6),
                    marker_focus_id.is_some()
                        && input.consume_key(egui::Modifiers::NONE, egui::Key::F2),
                    marker_focus_id.is_some()
                        && input.consume_key(egui::Modifiers::COMMAND, egui::Key::ArrowLeft),
                    marker_focus_id.is_some()
                        && input.consume_key(egui::Modifiers::COMMAND, egui::Key::ArrowRight),
                    marker_focus_id.is_some()
                        && input.consume_key(egui::Modifiers::COMMAND, egui::Key::Delete),
                ));
            if key_f6 {
                marker_ui.show = !marker_ui.show;
                marker_ui.clear_marker_context();
                self.status = if marker_ui.show { "markers shown".into() } else { "markers hidden".into() };
                ui.ctx().request_repaint();
            }
            if key_f4 {
                marker_ui.list_open = true;
            }
            if let Some(id) = marker_focus_id
                && let Some(marker) = self.project.markers.iter().find(|marker| marker.id == id).cloned()
            {
                if key_f2 {
                    self.begin_marker_rename(id, &mut marker_ui);
                }
                if key_left || key_right {
                    let direction = if key_left { -1 } else { 1 };
                    let target = nudge_marker_tick(
                        marker.at.ticks(), direction, self.project.time_signature,
                        &self.project.meter_changes, self.effective_arrange_grid(),
                    );
                    self.move_marker(id, target);
                }
                if key_delete && self.delete_marker(id) {
                    marker_ui.clear_marker_context();
                }
            }
        }
        let markers_visible = marker_ui.show;
        let timeline_height = TIMELINE_TOP
            + if markers_visible { MARKER_STRIP_H } else { 0.0 }
            + if show_tempo { TEMPO_LANE_HEIGHT } else { 0.0 };
        let mut tempo_edit = None;
        let master_lane_height = self.project.master.automation.len() as f32 * AUTOMATION_LANE_H;
        let height = (timeline_height + track_height.max(TRACK_ROW_H) + master_lane_height + TRACK_ROW_H)
            .max(ui.available_height() - 4.0);
        let mut clip_click = None;
        let mut drag_selection = None;
        let mut clicked_empty_lane = false;
        // Double-click on empty MIDI lane space: (track, x in the lane).
        let mut midi_clip_request: Option<(u64, f32)> = None;
        // Deliberate empty-lane drag: (track, snapped start, snapped end).
        let mut midi_clip_span_request: Option<(u64, i64, i64)> = None;
        let midi_drag_identity = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (self as *const Studio as usize).hash(&mut hasher);
            self.project_path.hash(&mut hasher);
            hasher.finish()
        };
        let midi_drag_prefix = midi_lane_project_prefix(
            midi_drag_identity,
            &self.project.name,
            self.project.tracks.len(),
            self.project.time_signature,
            &self.project.meter_changes,
            self.next_id,
            self.history.revision(),
        );
        let mut selected_track = None;
        let mut changed_tracks = Vec::new();
        let mut automation_changes: Vec<(u64, AutomationTarget, f32)> = Vec::new();
        let mut solo_click = None;
        let mut drop_move = None;
        let move_preview = self.clip_drag_preview.map_or(0.0, |(id, delta)| {
            if self.arrangement_clip_selected(id) {
                self.arrangement_move_delta(delta) as f32 / PPQ as f32 * self.zoom
            } else {
                0.0
            }
        });
        let mut drop_trim: Option<(u64, ClipTrimEdge, f32)> = None;
        let mut track_action: Option<TrackAction> = None;
        let mut take_comp: Option<(u64, u64, i64, i64)> = None;
        let mut clip_action: Option<ClipAction> = None;
        let mut input_pick: Option<(u64, InputChoice)> = None;
        let input_devices = self.input_devices_snapshot();
        let tap_sources = input_tap_sources(&self.project);
        let input_editable = self.recorder.is_none();
        let mut arm_toggle: Option<u64> = None;
        let mut monitor_toggle: Option<u64> = None;
        let mut grid_choice: Option<GridChoice> = None;
        let mut library_drop: Option<(Option<u64>, LibraryItem)> = None;
        let mut row_spans: Vec<(u64, f32, f32)> = Vec::new();
        let mut clip_rects: Vec<(u64, u64, Rect)> = Vec::new();
        let mut header_click: Option<(u64, bool)> = None;
        let mut header_drag: Option<u64> = None;
        let mut fold_toggle = None;
        let mut band_start: Option<Pos2> = None;
        let mut gesture_done: Option<GestureDone> = None;
        let gesture = self.arrange_gesture.clone();
        let (grid_now, snap_now) = (self.effective_arrange_grid(), self.snap);
        let key_zoom = self.take_key_zoom(ZoomTarget::Arrangement);
        let primary = self.selected_clip;
        let master_meter = self.master_meter_mono();
        let lane_labels: Vec<Vec<_>> = self.project.tracks.iter()
            .map(|track| (track.id, track.automation.as_slice()))
            .chain(std::iter::once((MASTER_CHANNEL_KEY, self.project.master.automation.as_slice())))
            .map(|(owner, lanes)| lanes.iter().map(|lane| (
                self.automation_lane_label(owner, lane.target),
                self.device_automation_info(owner, lane.target),
            )).collect())
            .collect();
        let reveal_lane = ui.ctx().data_mut(|data| {
            let key = egui::Id::new(REVEAL_AUTOMATION_LANE);
            let lane = data.get_temp::<(u64, AutomationTarget)>(key);
            data.remove::<(u64, AutomationTarget)>(key);
            lane
        });
        let selected_ids = self.arrangement_selection.clone();
        let is_clip_selected = |id| {
            primary == Some(id)
                || (selected_ids.last().copied() == primary && selected_ids.contains(&id))
        };
        let groups = group_menu_entries(&self.project);
        let can_paste = self.channel_clipboard.is_some();
        let mut open_channel = None;
        let mut seek_to = None;
        let mut automation_edit = None;
        let mut automation_target = None;
        let automation_returns: Vec<_> = self.project.returns().map(|track| (track.id, track.name.clone())).collect();
        self.arrangement_overview(ui, end_tick);
        let effective_grid = self.effective_arrange_grid();
        let live_clap_controls = &self.live_clap_controls;
        let live_plugin_runtimes = &self.live_plugin_runtimes;
        let ruler_before = (self.project.arrangement_loop, self.project.punch_range);
        let ruler_snap = self.ruler_gesture.map_or_else(
            || self.arrange_gesture_snap(0.0, 0.0), |gesture| gesture.snap);
        let ruler_bar_ticks = self.bar_ticks();
        let mut loop_edit = None;
        let mut punch_edit = None;
        let mut loop_finished = false;
        let meter_changes = &self.project.meter_changes;
        let initial_meter = self.project.time_signature;
        let frames_per_tick = self.sample_rate as f64 * seconds_per_beat / PPQ as f64;
        let play_tick = self.playback_tick_at(self.playhead_frame);
        // Automation point selection and the paste position, snapshotted for
        // the lane loop inside the scroll closure.
        let automation_selected_snapshot = self.automation_selected.clone();
        let tempo_map = &self.project.tempo_map;
        ui.input(|input| {
            if input.pointer.primary_pressed() {
                self.arrangement_plain_press = input.modifiers == egui::Modifiers::NONE;
            }
            if input.modifiers != egui::Modifiers::NONE || input.pointer.secondary_down() {
                self.arrangement_plain_press = false;
            }
        });
        let plain_click = self.arrangement_plain_press;
        let meters = self.track_meters.clone();
        let mut zoom_result: Option<(f32, f32)> = None;
        let mut follow_scroll: Option<f32> = None;
        let mut last_viewport: Option<(f32, f32)> = None;
        let mut crossfade_commit = false;
        let mut run_insert_time = false;
        let mut run_delete_time = false;
        let mut clear_time_selection = false;
        let mut run_add_marker = false;
        let mut run_loop_markers = false;
        let mut open_markers_list = false;
        let mut pending_marker_rename: Option<u64> = None;
        let mut pending_marker_delete: Option<u64> = None;
        let mut pending_marker_move: Option<(u64, i64)> = None;
        let mut pending_marker_move_to_playhead: Option<u64> = None;
        let mut marker_lane_rect: Option<Rect> = None;
        let pending_scroll = self.pending_arrange_scroll.take();
        if !ui.input(|input| input.pointer.primary_down() || input.pointer.primary_released()) {
            clear_midi_lane_drag_state(ui.ctx());
        }

        let mut pending_seek_transport_change = false;
        let surface = egui::ScrollArea::both();
        let surface = match pending_scroll {
            Some(x) => surface.horizontal_scroll_offset(x),
            None => surface,
        };
        surface
            .id_salt("slate_arrangement_surface")
            // Dragging clips must not also drag the entire viewport sideways.
            .scroll_source(egui::scroll_area::ScrollSource::SCROLL_BAR |
                egui::scroll_area::ScrollSource::MOUSE_WHEEL)
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                let (canvas, canvas_response) = ui.allocate_exact_size(
                    Vec2::new(width, height), Sense::click_and_drag()
                );
                if canvas_response.drag_started_by(egui::PointerButton::Primary) {
                    self.pending_empty_lane_seek = None;
                    band_start = ui.input(|input| input.pointer.press_origin());
                }
                // Whole-project zoom: Ctrl+scroll here, or Ctrl+= / Ctrl+-.
                if let Some(request) = wheel_zoom_request(ui, ZoomTarget::Arrangement,
                    ui.clip_rect()).or(key_zoom) {
                    let new_zoom = zoom_by(self.zoom, request.factor, ARRANGE_ZOOM);
                    let view_left = canvas.left() + viewport.min.x;
                    let anchor_view_x = request.anchor_x
                        .filter(|x| *x >= view_left + TRACK_HEADER_W)
                        .map_or(TRACK_HEADER_W, |x| x - view_left);
                    zoom_result = Some((new_zoom, zoom_anchor_offset(self.zoom, new_zoom,
                        TRACK_HEADER_W, viewport.min.x, anchor_view_x)));
                }
                let viewport_clip = ui.clip_rect();
                last_viewport = Some((viewport.min.x, viewport.width()));
                let ruler_y = canvas.top() + viewport.min.y;
                // Pin the ruler in the viewport, with the same horizontally
                // scrolled origin as the lanes. Clip lane painting AND input below it.
                let ruler_band = Rect::from_min_size(
                    Pos2::new(canvas.left(), ruler_y), Vec2::new(canvas.width(), timeline_height));
                ui.set_clip_rect(viewport_clip.intersect(Rect::from_min_max(
                    Pos2::new(viewport_clip.left(), ruler_band.bottom()), viewport_clip.max)));
                let painter = ui.painter_at(canvas);
                painter.rect_filled(canvas, 0.0, BG_CANVAS);
                let header = Rect::from_min_max(canvas.min,
                    Pos2::new(canvas.left() + TRACK_HEADER_W, canvas.bottom()));
                painter.rect_filled(header, 0.0, BG_HEADER);

                let first_beat = ((ui.clip_rect().left() - canvas.left() - TRACK_HEADER_W)
                    / self.zoom).floor().max(0.0) as usize;
                let last_beat = ((ui.clip_rect().right() - canvas.left() - TRACK_HEADER_W)
                    / self.zoom).ceil().max(0.0) as usize + 1;
                let first_tick = first_beat as i64 * PPQ;
                let last_tick = last_beat.min(beats) as i64 * PPQ;
                let bars: Vec<_> = daw_core::meter::bars_in_tick_range(
                    meter_changes, initial_meter, first_tick, last_tick + 1,
                ).collect();
                let bright_every = match grid_now {
                    ArrangeGrid::TwoBars => 2,
                    _ => 4,
                };
                let grid_dots = grid_dot_ticks(&bars, grid_now, self.zoom, first_tick, last_tick);
                for &(bar, start, _) in &bars {
                    let x = canvas.left() + TRACK_HEADER_W + start as f32 / PPQ as f32 * self.zoom;
                    // Ember/Grid: hairline bars, a brighter rule every 4 bars
                    // (or every grid step when the grid is 2 or 4 bars).
                    painter.line_segment([Pos2::new(x, canvas.top() + timeline_height),
                        Pos2::new(x, canvas.bottom())],
                        Stroke::new(1.0_f32, if bar % bright_every == 0 { EG_LINE2 } else { EG_LINE }));
                }

                let mut next_row_y = canvas.top() + timeline_height;
                for &(track_idx, depth) in &visible_tracks {
                    let track = &mut self.project.tracks[track_idx];
                    let row_y = next_row_y;
                    let row_h = arrangement_track_height(track);
                    next_row_y += row_h + under_track_height(track);
                    let row_rect = Rect::from_min_size(
                        Pos2::new(canvas.left(), row_y),
                        Vec2::new(canvas.width(), row_h),
                    );
                    // A row scrolled out of view gets no widgets or paint,
                    // only its span and clip rectangles for band selection.
                    let row_seen = Rect::from_min_size(row_rect.min, Vec2::new(
                        canvas.width(), row_h + under_track_height(track)));
                    if !ui.is_rect_visible(row_seen) && !ui.ctx().is_being_dragged(
                        egui::Id::new(("arrangement_track_head", track.id)))
                    {
                        row_spans.push((track.id, row_y, row_seen.bottom()));
                        for clip in &track.clips {
                            let start = clip.start.ticks() as f32 / PPQ as f32;
                            let duration = clip.duration.ticks() as f32 / PPQ as f32;
                            let x = canvas.left() + TRACK_HEADER_W + start * self.zoom;
                            clip_rects.push((track.id, clip.id, Rect::from_min_size(
                                Pos2::new(x, row_y + 6.0),
                                Vec2::new((duration * self.zoom).max(14.0), row_h - 12.0))));
                        }
                        continue;
                    }
                    // Pure black lanes; grid steps are dots, bars are lines.
                    painter.rect_filled(row_rect, 0.0, EG_VOID);
                    let lane_dots = Rect::from_min_max(
                        Pos2::new(canvas.left() + TRACK_HEADER_W, row_y),
                        Pos2::new(canvas.right(), row_y + row_h));
                    let zoom = self.zoom;
                    eg_dot_grid(&painter, lane_dots, grid_dots.iter()
                        .map(|&tick| canvas.left() + TRACK_HEADER_W + tick as f32 / PPQ as f32 * zoom));
                    for &(bar, start, _) in &bars {
                        let x = canvas.left() + TRACK_HEADER_W + start as f32 / PPQ as f32 * self.zoom;
                        painter.line_segment([Pos2::new(x, row_y), Pos2::new(x, row_y + row_h)],
                            Stroke::new(1.0_f32, if bar % bright_every == 0 { EG_LINE2 } else { EG_LINE }));
                    }
                    let head_rect = Rect::from_min_size(row_rect.min,
                        Vec2::new(TRACK_HEADER_W, row_h));
                    let track_selected = self.selected_track == Some(track.id)
                        || self.selected_tracks.contains(&track.id);
                    painter.rect_filled(head_rect, 0.0, EG_CARBON);
                    if track_selected {
                        eg_selected_header(&painter, head_rect);
                    }
                    row_spans.push((track.id, row_y, row_y + row_h + under_track_height(track)));
                    // The header body: click selects (Shift/Ctrl adds), drag
                    // moves the selected tracks. Buttons and sliders added
                    // after this sit on top of it and keep working.
                    let head_response = ui.interact(head_rect,
                        egui::Id::new(("arrangement_track_head", track.id)), Sense::click_and_drag())
                        .on_hover_cursor(egui::CursorIcon::Grab);
                    help_at(ui, head_rect, "TRACK",
                        "click selects, shift adds, drag reorders. double-click opens its channel.");
                    if head_response.clicked() {
                        header_click = Some((track.id, ui.input(|input|
                            input.modifiers.shift || input.modifiers.command)));
                    }
                    if head_response.double_clicked() {
                        open_channel = Some(track.id);
                    }
                    if head_response.drag_started_by(egui::PointerButton::Primary) {
                        self.pending_empty_lane_seek = None;
                        header_drag = Some(track.id);
                    }
                    painter.line_segment(
                        [Pos2::new(row_rect.left(), row_rect.bottom() - 0.5),
                         Pos2::new(row_rect.right(), row_rect.bottom() - 0.5)],
                        Stroke::new(1.0_f32, EG_LINE2),
                    );
                    painter.line_segment(
                        [Pos2::new(head_rect.right() - 0.5, row_y),
                         Pos2::new(head_rect.right() - 0.5, row_y + row_h)],
                        Stroke::new(1.0_f32, EG_LINE2),
                    );
                    // The timeline *lane* belongs to this track, including
                    // empty spaces between clips. Right-click anywhere here
                    // must show this track's actions, not "create new track".
                    let lane = Rect::from_min_size(
                        Pos2::new(canvas.left() + TRACK_HEADER_W, row_y),
                        Vec2::new((canvas.right() - canvas.left() - TRACK_HEADER_W).max(1.0), row_h)
                    );
                    let lane_response = ui.interact(lane,
                        egui::Id::new(("arrangement_track_lane", track.id)), Sense::click_and_drag());
                    let id = track.id;
                    let kind = track.kind;
                    let parent = track.group_id;
                    if lane_response.drag_started_by(egui::PointerButton::Primary) {
                        self.pending_empty_lane_seek = None;
                        let press = ui.input(|input| input.pointer.press_origin());
                        let plain_drag = self.arrangement_plain_press
                            && ui.input(|input| {
                                !input.modifiers.shift && !input.modifiers.command && !input.modifiers.alt
                            });
                        let over_clip_at_press = press.is_some_and(|press| {
                            lane_pointer_over_clip(
                                track,
                                press,
                                canvas.left(),
                                row_y,
                                row_h,
                                self.zoom,
                                self.selected_clip,
                                &self.arrangement_selection,
                                move_preview,
                                self.clip_resize_preview,
                                self.clip_resize_drag,
                            )
                        });
                        if kind == TrackKind::Midi
                            && plain_drag
                            && !over_clip_at_press
                            && let Some(press) = press
                        {
                            let zoom = self.zoom.max(f32::EPSILON);
                            let origin_raw_tick = ((press.x
                                - (canvas.left() + TRACK_HEADER_W))
                                / zoom
                                * PPQ as f32)
                                .round()
                                .max(0.0) as i64;
                            let drag = MidiLaneClipDrag {
                                track: id,
                                origin: press,
                                origin_raw_tick,
                                lane_top: row_y,
                                lane_bottom: row_y + row_h,
                                snap: EditGestureSnap {
                                    grid: effective_grid,
                                    enabled: self.snap,
                                    px_per_quarter: self.zoom,
                                    scroll_x: viewport.min.x,
                                    time_origin_x: canvas.left() + TRACK_HEADER_W,
                                },
                                signature: initial_meter,
                                meters: meter_changes.clone(),
                                project_token: midi_lane_track_token(midi_drag_prefix, track),
                                band_fallback: false,
                            };
                            store_midi_lane_drag_state(ui.ctx(), drag);
                        } else {
                            band_start = press;
                        }
                    }
                    help_at(ui, lane, "LANE", if recording {
                        "drag to select clips. no seeking while recording."
                    } else if kind == TrackKind::Midi {
                        "click seeks. double-click or drag creates a midi clip; shift-drag selects; right-click opens lane actions. ctrl+i creates one at the playhead."
                    } else {
                        "click to seek, drag to select. right-click: actions."
                    });
                    if lane_response.secondary_clicked() {
                        self.pending_empty_lane_seek = None;
                        if let Some(pos) = lane_response.interact_pointer_pos() {
                            ui.ctx().data_mut(|data| {
                                data.insert_temp(
                                    midi_lane_menu_x_id(id),
                                    pos.x - (canvas.left() + TRACK_HEADER_W),
                                );
                            });
                        }
                    }
                    lane_response.context_menu(|ui| { eg_menu_body(ui);
                        if kind == TrackKind::Midi {
                            let remembered = ui.ctx().data(|data| {
                                data.get_temp::<f32>(midi_lane_menu_x_id(id))
                            });
                            if let Some(x_offset) = remembered.or_else(|| {
                                ui.ctx().input(|input| input.pointer.latest_pos()).map(|pos| {
                                    pos.x - (canvas.left() + TRACK_HEADER_W)
                                })
                            }) {
                                if ui
                                    .add(
                                        egui::Button::new("create midi clip here")
                                            .shortcut_text("ctrl+i"),
                                    )
                                    .help(
                                        "CREATE MIDI CLIP",
                                        "add one empty bar at this spot on this midi track. ctrl+i does the same at the playhead.",
                                    )
                                    .clicked()
                                {
                                    midi_clip_request = Some((id, x_offset));
                                    ui.close();
                                }
                                ui.separator();
                            }
                        }
                        track_context_menu(ui, id, kind, parent, &groups, can_paste, &mut track_action);
                        grid_menu(ui, grid_now, snap_now, &mut grid_choice);
                    });
                    if lane_response.clicked() {
                        selected_track = Some(id);
                        if let Some(pos) = lane_response.interact_pointer_pos() {
                            // The clip owns selection and seeking inside its body.
                            // Keep the lane fallback out of clip and trim hit targets.
                            let over_clip = lane_pointer_over_clip(
                                track,
                                pos,
                                canvas.left(),
                                row_y,
                                row_h,
                                self.zoom,
                                self.selected_clip,
                                &self.arrangement_selection,
                                move_preview,
                                self.clip_resize_preview,
                                self.clip_resize_drag,
                            );
                            if !over_clip {
                                clicked_empty_lane = true;
                                let now = ui.ctx().input(|input| input.time);
                                // egui counts releases globally. The first
                                // click must also belong to this same lane
                                // and be near the second click.
                                let create_clip = kind == TrackKind::Midi
                                    && lane_response.double_clicked()
                                    && self.pending_empty_lane_seek.is_some_and(|pending| {
                                        pending.track == id && now <= pending.deadline
                                            && pending.position.distance(pos)
                                                <= MIDI_LANE_DOUBLE_CLICK_DISTANCE
                                    });
                                if !plain_click {
                                    self.pending_empty_lane_seek = None;
                                } else if create_clip {
                                    self.pending_empty_lane_seek = None;
                                    if recording {
                                        self.error = Some(
                                            "stop the current take before adding a midi clip.".into(),
                                        );
                                    } else {
                                        midi_clip_request = Some((
                                            id,
                                            pos.x - (canvas.left() + TRACK_HEADER_W),
                                        ));
                                    }
                                } else if kind == TrackKind::Midi || !lane_response.double_clicked() {
                                    let frame = timeline_seek_frame(
                                        pos.x, canvas.left(), self.zoom,
                                        tempo_map, self.sample_rate,
                                    );
                                    if kind == TrackKind::Midi {
                                        // A pending click is already a new transport
                                        // intent: cancel any queued auto-take now so
                                        // it cannot start before the double-click
                                        // deadline resolves or a finalizer finishes.
                                        pending_seek_transport_change = true;
                                        self.pending_empty_lane_seek = Some(PendingEmptyLaneSeek {
                                            frame,
                                            deadline: now + MIDI_LANE_DOUBLE_CLICK_DELAY,
                                            track: id,
                                            position: pos,
                                        });
                                        ui.ctx().request_repaint_after(
                                            Duration::from_secs_f64(MIDI_LANE_DOUBLE_CLICK_DELAY),
                                        );
                                    } else {
                                        seek_to = Some(frame);
                                    }
                                }
                            }
                        }
                    }
                    let color = if track.frozen.is_some() { EG_BONE } else { eg_track_color_of(track, track_idx) };
                    painter.rect_filled(
                        Rect::from_min_size(row_rect.min, Vec2::new(3.0, row_h)),
                        0.0, if track.muted { EG_SMOKE } else { color });
                    let track_tag = match track.kind {
                        TrackKind::Midi => "MIDI",
                        TrackKind::Group => "GRP",
                        TrackKind::Return => "RET",
                        _ => "AUD",
                    };
                    painter.text(Pos2::new(row_rect.left() + 12.0, row_y + 13.0),
                        egui::Align2::LEFT_CENTER,
                        format!("{:02}", track_idx + 1), eg_mono(10.0),
                        if self.selected_track == Some(track.id) { EG_EMBER } else { EG_ASH });
                    painter.text(Pos2::new(row_rect.left() + 12.0, row_y + 25.0),
                        egui::Align2::LEFT_CENTER, track_tag, eg_mono(7.5), EG_SMOKE);
                    let indent = depth.min(3) as f32 * 6.0;
                    let group_button_width = if track.kind == TrackKind::Group { 19.0 } else { 0.0 };
                    if track.kind == TrackKind::Group {
                        let folded = self.folded_arrangement_groups.contains(&track.id);
                        let rect = Rect::from_min_size(
                            row_rect.min + Vec2::new(37.0 + indent, 8.0), Vec2::new(17.0, 20.0)
                        );
                        let fold_button = ui.put(rect, |ui: &mut egui::Ui| {
                            ui.spacing_mut().button_padding = Vec2::new(2.0, 0.0);
                            ui.add(egui::Button::new(if folded { "+" } else { "-" }).small())
                        });
                        if fold_button.help("GROUP FOLD", "show or hide this group’s tracks in arrangement.")
                            .clicked() {
                            fold_toggle = Some(track.id);
                        }
                    }
                    let track_name = track.name.clone();
                    let recordable = matches!(track.kind, TrackKind::Audio | TrackKind::Midi);
                    let title_width = match track.kind {
                        TrackKind::Audio => 62.0,
                        _ if recordable => 95.0,
                        _ => 121.0,
                    };
                    let title_rect = Rect::from_min_size(
                        row_rect.min + Vec2::new(38.0 + indent + group_button_width, 7.0),
                        Vec2::new(title_width - indent - group_button_width, 24.0)
                    );
                    let title_response = ui.put(title_rect, |ui: &mut egui::Ui| {
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(egui::RichText::new(track_name)
                                .color(if track_selected { EG_EMBER } else { EG_BONE })
                                .font(eg_display(13.5)))
                                .sense(Sense::click()).truncate())
                        }).inner
                    });
                    let title_response = title_response.help("TRACK NAME",
                        "Click selects, double-click opens its channel. Right-click to copy, rename or group.");
                    if title_response.clicked() {
                        header_click = Some((track.id, ui.input(|input|
                            input.modifiers.shift || input.modifiers.command)));
                    }
                    if title_response.double_clicked() {
                        open_channel = Some(track.id);
                    }
                    let id = track.id;
                    let kind = track.kind;
                    let parent = track.group_id;
                    title_response.context_menu(|ui| { eg_menu_body(ui);
                        track_print_menu(ui, track, &mut track_action);
                        track_context_menu(ui, id, kind, parent, &groups, can_paste, &mut track_action);
                    });
                    if track.kind == TrackKind::Audio {
                        // Small input drop-down right on the track (1.A).
                        let mut view = TrackInputView::of(track);
                        if let Some(&channels) = self.session_input_channels.get(&track.id) {
                            view.channels = channels;
                        }
                        let id = track.id;
                        let picked = ui.put(
                            Rect::from_min_size(
                                Pos2::new(row_rect.left() + 102.0, row_y + 7.0),
                                Vec2::new(33.0, 22.0),
                            ),
                            |ui: &mut egui::Ui| {
                                let picked = input_dropdown(ui, ("arrange-input", id), &view,
                                    input_devices.as_ref(), &tap_sources, input_editable);
                                if let Some(choice) = picked {
                                    input_pick = Some((id, choice));
                                }
                                ui.allocate_response(Vec2::ZERO, Sense::hover())
                            },
                        );
                        let _ = picked;
                    }
                    let key_track = track.id;
                    if recordable {
                        let rect = Rect::from_min_size(
                            Pos2::new(row_rect.left() + 137.0, row_y + 7.0), Vec2::splat(22.0));
                        let armed = track.armed;
                        if ui.put(rect, |ui: &mut egui::Ui| eg_key(ui, ("arm", key_track),
                            Vec2::splat(22.0), "●", armed,
                            if armed { EgKeyStyle::Record } else { EgKeyStyle::Toggle }))
                            .help("ARM", match (armed, track.kind) {
                                (true, TrackKind::Audio) => "armed: rec records this input. click to disarm. mon is the switch for hearing it.",
                                (false, TrackKind::Audio) => "arm this track so rec records its input. mon is the switch for hearing it.",
                                (true, _) => "armed: rec records into this track. click to disarm.",
                                (false, _) => "arm this track so rec records into it.",
                            }).clicked() {
                            arm_toggle = Some(track.id);
                        }
                    }
                    let mut btn = |label: &str, x: f32, on: bool, title: &str, body: &str| {
                        let rect = Rect::from_min_size(
                            Pos2::new(row_rect.left() + x, row_y + 7.0),
                            Vec2::new(22.0, 22.0));
                        ui.put(rect, |ui: &mut egui::Ui| eg_key(ui, (label, key_track),
                            Vec2::splat(22.0), label, on, EgKeyStyle::Toggle))
                            .help(title, body).clicked()
                    };
                    if btn("M", 163.0, track.muted, "MUTE", "silence this track. its clips stay in place.") {
                        if self.session_performance.is_some() && !self.live_pad_routes.is_empty() {
                            self.status = "end arrangement recording before changing mute on a routed drum mix".into();
                        } else {
                            track.muted = !track.muted;
                        }
                        changed_tracks.push(track.id);
                    }
                    if btn("S", 189.0, track.solo, "SOLO", "solo this channel. ctrl-click adds or removes it from the solo set.") {
                        solo_click = Some((track.id, ui.input(|input| input.modifiers.ctrl)));
                        changed_tracks.push(track.id);
                    }
                    // Two Rusty knobs, volume and pan: drag, Shift-drag for
                    // fine, the mouse wheel, double-click resets. Each knob
                    // has its label and value beside it in one 88 px cell.
                    let knob_cell = |ui: &mut egui::Ui, x: f32, id: egui::Id, normal: &mut f32, color: Color32, bipolar: bool| {
                        ui.put(Rect::from_min_size(Pos2::new(row_rect.left() + x, row_y + 36.0), Vec2::splat(34.0)),
                            |ui: &mut egui::Ui| ui.push_id(id, |ui| if bipolar {
                                eg_knob_bipolar(ui, normal, 28.0, color)
                            } else {
                                eg_knob_wired(ui, normal, 28.0, false, color)
                            }).inner)
                    };
                    let mut volume_normal = (track.volume / 1.5).clamp(0.0, 1.0);
                    let volume_response = knob_cell(ui, 8.0, egui::Id::new(("head-vol", track.id)), &mut volume_normal, EG_EMBER, false)
                        .help("VOLUME", format!("track level, now {:.0}%. 100% is unity gain. wheel or drag; double-click resets.", track.volume * 100.0));
                    let volume_changed = if volume_response.double_clicked() {
                        track.volume = 1.0;
                        true
                    } else if volume_response.changed() {
                        track.volume = volume_normal * 1.5;
                        true
                    } else {
                        false
                    };
                    if volume_changed {
                        changed_tracks.push(track.id);
                        automation_changes.push((track.id, AutomationTarget::Volume, track.volume));
                    }
                    painter.text(Pos2::new(row_rect.left() + 46.0, row_y + 46.0),
                        egui::Align2::LEFT_CENTER, "VOL", eg_mono(9.0),
                        if volume_response.hovered() { EG_COBALT } else { EG_ASH });
                    painter.text(Pos2::new(row_rect.left() + 46.0, row_y + 61.0),
                        egui::Align2::LEFT_CENTER, format!("{:.0}%", track.volume * 100.0),
                        eg_mono(11.0), EG_BONE);
                    let mut pan_normal = ((track.pan + 1.0) * 0.5).clamp(0.0, 1.0);
                    let pan_response = knob_cell(ui, 100.0, egui::Id::new(("head-pan", track.id)), &mut pan_normal, EG_COBALT, true)
                        .help("PAN", "place the track between the left and right speakers. wheel or drag; double-click centres.");
                    let pan_changed = if pan_response.double_clicked() {
                        track.pan = 0.0;
                        true
                    } else if pan_response.changed() {
                        track.pan = pan_normal * 2.0 - 1.0;
                        true
                    } else {
                        false
                    };
                    if pan_changed {
                        changed_tracks.push(track.id);
                        automation_changes.push((track.id, AutomationTarget::Pan, track.pan));
                    }
                    painter.text(Pos2::new(row_rect.left() + 138.0, row_y + 46.0),
                        egui::Align2::LEFT_CENTER, "PAN", eg_mono(9.0),
                        if pan_response.hovered() { EG_COBALT } else { EG_ASH });
                    painter.text(Pos2::new(row_rect.left() + 138.0, row_y + 61.0),
                        egui::Align2::LEFT_CENTER,
                        if track.pan.abs() < 0.02 { "C".into() } else if track.pan < 0.0 {
                            format!("L{:.0}", track.pan.abs() * 100.0)
                        } else { format!("R{:.0}", track.pan * 100.0) },
                        eg_mono(11.0), EG_BONE);
                    // Real post-fader level of this track's graph nodes.
                    let meter_rect = Rect::from_min_max(
                        Pos2::new(head_rect.right() - 10.0, row_y + 36.0),
                        Pos2::new(head_rect.right() - 6.0, row_y + row_h - 8.0));
                    eg_segment_meter(&painter, meter_rect,
                        meters.get(&track.id).copied().unwrap_or_default(), 12, true);
                    help_at(ui, meter_rect.expand2(Vec2::new(3.0, 0.0)), "TRACK METER", "level of this track after its fader.");
                    let picker = Rect::from_min_size(row_rect.min + Vec2::new(12.0, row_h - 21.0), Vec2::new(145.0, 18.0));
                    if !recording {
                        ui.scope_builder(egui::UiBuilder::new().id_salt(("automation-picker", track.id)).max_rect(picker), |ui| {
                            if let Some(target) = automation_track_picker(ui, track, &automation_returns, |index| {
                                let key = live_clap_controls.get(&(track.id, index))?;
                                let runtime = live_plugin_runtimes.get(key)?;
                                (!runtime.bridge.is_finished()).then(|| runtime.control.clone())
                            }) {
                                automation_target = Some((track.id, target));
                            }
                        });
                    }
                    let active_take = takes.iter().find(|take| take.track_id == track.id);
                    if track.kind == TrackKind::Audio {
                        let meter_rect = Rect::from_min_size(row_rect.min + Vec2::new(12.0, 77.0),
                            Vec2::new(TRACK_HEADER_W - 66.0, 17.0));
                        let monitor_rect = Rect::from_min_size(
                            Pos2::new(meter_rect.right() + 4.0, meter_rect.top()), Vec2::new(36.0, 17.0));
                        let on = self.input_monitors.live(track);
                        if ui.scope_builder(egui::UiBuilder::new().max_rect(monitor_rect), |ui| {
                            input_monitor_key(ui, "arrange-monitor", track, on, monitor_rect.size())
                        }).inner {
                            monitor_toggle = Some(track.id);
                        }
                        paint_input_meter(
                            ui,
                            meter_rect,
                            track.id,
                            lane_input_meter(&input_meters, track.id),
                            active_take.map(|take| take.elapsed.as_str()),
                        );
                    }

                    note_file_drop_zone(ui, row_seen, Some(track.id), None);
                    if let Some(item) = library_drop_on(ui, row_rect, Some(track.kind)) {
                        library_drop = Some((Some(track.id), item));
                    }
                    for clip in &track.clips {
                        let start = clip.start.ticks() as f32 / PPQ as f32;
                        let duration = clip.duration.ticks() as f32 / PPQ as f32;
                        let start_x = canvas.left() + TRACK_HEADER_W + start * self.zoom;
                        let full_width = (duration * self.zoom).max(14.0);
                        let is_selected = is_clip_selected(clip.id);
                        let preview_delta = if is_selected { move_preview } else { 0.0 };
                        let trim_preview = self.clip_resize_preview
                            .filter(|(id,_)| *id == clip.id)
                            .zip(self.clip_resize_drag)
                            .map(|((_, delta), edge)| (edge, delta));
                        let (preview_left, shown_width) = clip_preview_bounds(
                            start_x, full_width, preview_delta, trim_preview, 14.0);
                        let x = preview_left.max(canvas.left() + TRACK_HEADER_W);
                        let clip_rect = Rect::from_min_size(
                            Pos2::new(x, row_y + 6.0),
                            Vec2::new(shown_width, row_h - 12.0));
                        clip_rects.push((track.id, clip.id, clip_rect));
                        // Off-screen clips are neither painted nor given
                        // widgets: 4,000 clips cost what the visible ones cost.
                        // A selected or dragged clip keeps its widget so a
                        // drag that leaves the view still ends normally.
                        if !is_selected
                            && !ui.is_rect_visible(clip_rect)
                            && !ui.ctx().is_being_dragged(egui::Id::new(("slate-clip", clip.id)))
                        {
                            continue;
                        }
                        // Content is anchored to the timeline: a move drags it
                        // along, an edge drag only changes the visible window.
                        let content_x = if trim_preview.is_some() { start_x }
                            else { start_x + preview_delta };
                        // Ember/Grid clip: dark body tinted by the track colour
                        // (or the clip's own override), a solid header band,
                        // black mono name, hairline edge.
                        let clip_color = clip.color.map(eg_timeline_color).unwrap_or(color);
                        let tone = if track.muted { EG_SMOKE }
                            else if is_selected { EG_EMBER } else { clip_color };
                        let ink = if track.muted { EG_ASH } else { tone };
                        painter.rect_filled(clip_rect, 2.0, eg_shade(tone, 0.13));
                        painter.rect_stroke(clip_rect, 2.0, Stroke::new(1.0_f32, tone.gamma_multiply(if is_selected { 0.9 } else { 0.45 })),
                            egui::StrokeKind::Inside);
                        let band = Rect::from_min_size(clip_rect.min,
                            Vec2::new(clip_rect.width(), 14.0));
                        painter.rect_filled(band, egui::CornerRadius { nw: 2, ne: 2, sw: 0, se: 0 },
                            if is_selected { tone } else { tone.gamma_multiply(0.9) });
                        if track.muted {
                            eg_hatch(&painter, Rect::from_min_max(
                                band.left_bottom(), clip_rect.max), 7.0,
                                Color32::from_white_alpha(14));
                        }
                        let clip_title = match &clip.kind {
                            ClipKind::Audio(a) => a.source.file_name()
                                .unwrap_or_default().to_string_lossy().to_string(),
                            ClipKind::Midi(_) => track.name.clone(),
                        };
                        painter.with_clip_rect(band.intersect(painter.clip_rect())).text(
                            band.left_center() + Vec2::new(6.0, 0.5),
                            egui::Align2::LEFT_CENTER,
                            clip_title.to_uppercase(), eg_mono(9.5), EG_VOID);
                        let warp_note = match &clip.kind {
                            ClipKind::Audio(a) if warp_unavailable(&self.media, a) => {
                                Some("warp not available for this clip".to_string())
                            }
                            _ => None,
                        };
                        let clip_tag = match &clip.kind {
                            ClipKind::Audio(a) => audio_clip_tag(a),
                            ClipKind::Midi(_) => None,
                        };
                        let tag = [clip_tag, warp_note]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join("  ");
                        if !tag.is_empty() {
                            painter.with_clip_rect(band.intersect(painter.clip_rect())).text(
                                band.right_center() - Vec2::new(6.0, -0.5),
                                egui::Align2::RIGHT_CENTER, tag, eg_mono(9.0), EG_VOID);
                        }
                        match &clip.kind {
                            ClipKind::Audio(a) => {
                                if let Some(audio) = self.media.get(&a.source) {
                                    let middle_y = clip_rect.center().y + 9.0;
                                    let usable_h = clip_rect.height() * 0.28;
                                    let frames_per_pixel = frames_per_tick * PPQ as f64
                                        / f64::from(self.zoom.max(f32::EPSILON));
                                    let length_frames = (clip.duration.ticks() as f64 * frames_per_tick)
                                        .round().max(1.0) as u64;
                                    let f_in = u64::from(a.fade_in_ms) * u64::from(self.sample_rate) / 1000;
                                    let f_out = u64::from(a.fade_out_ms) * u64::from(self.sample_rate) / 1000;
                                    let columns = arrangement_waveform_columns(
                                        audio, clip, a, &self.project.tempo_map, self.sample_rate, frames_per_tick,
                                        clip_rect.left()..clip_rect.right(),
                                        painter.clip_rect().left()..painter.clip_rect().right(),
                                        WaveformViewport { visible: 0.0..0.0, clip_x: content_x, frames_per_pixel, length_frames },
                                    );
                                    for (sample_x, source_peak) in columns
                                    {
                                        // Fades follow the committed clip until the trim is released.
                                        let relative = (f64::from(sample_x - content_x) * frames_per_pixel).floor() as i64;
                                        let fade = if (0..length_frames as i64).contains(&relative) {
                                            let relative = relative as u64;
                                            let fade_in = if f_in==0 {1.0} else {(relative as f32 / f_in as f32).min(1.0)};
                                            let fade_out = if f_out==0 {1.0} else {(length_frames.saturating_sub(relative) as f32 / f_out as f32).min(1.0)};
                                            fade_in.min(fade_out)
                                        } else { 1.0 };
                                        let amp = (source_peak.min(1.0) * a.gain * fade).min(1.0);
                                        painter.line_segment([
                                            Pos2::new(sample_x, middle_y - amp * usable_h),
                                            Pos2::new(sample_x, middle_y + amp * usable_h),
                                        ], Stroke::new(1.25_f32, ink));
                                    }
                                } else {
                                    missing_media_body(&painter, clip_rect, band.bottom());
                                }
                            }
                            ClipKind::Midi(midi) => {
                                // The window the (possibly previewed) clip shows,
                                // so notes appear and vanish live during a trim.
                                let (window_lo, window_hi) = clip_preview_tick_window(
                                    clip.duration.ticks(), trim_preview.is_some(), content_x,
                                    preview_left, shown_width, self.zoom);
                                let clip_painter = painter.with_clip_rect(clip_rect);
                                for note in &midi.notes {
                                    if note.muted { continue; }
                                    // Like playback: a note shows when it starts
                                    // inside the window, cut at the window end.
                                    let begin = note.start.ticks();
                                    if !(window_lo..window_hi).contains(&begin) { continue; }
                                    let end = begin.saturating_add(note.duration.ticks()).min(window_hi);
                                    let rel_x = begin as f32 / PPQ as f32 * self.zoom;
                                    let note_w = ((end - begin) as f32 / PPQ as f32 * self.zoom).max(2.0);
                                    let note_y = (88.0 - note.pitch as f32).clamp(0.0, 38.0) * 0.55;
                                    let note_rect = Rect::from_min_size(
                                        Pos2::new(content_x + rel_x, row_y + 26.0 + note_y),
                                        Vec2::new(note_w.min(clip_rect.width()), 3.0));
                                    clip_painter.rect_filled(note_rect, 0.0, ink);
                                }
                            }
                        }
                        painter.rect_stroke(clip_rect, 2.0, Stroke::new(1.0_f32, EG_LINE2),
                            egui::StrokeKind::Inside);
                        if is_selected {
                            eg_crop_marks(&painter, clip_rect, EG_EMBER);
                        }
                        let response = ui.interact(clip_rect,
                            egui::Id::new(("slate-clip", clip.id)), Sense::click_and_drag())
                            .help(if matches!(clip.kind, ClipKind::Midi(_)) { "MIDI CLIP" } else { "AUDIO CLIP" },
                                if recording {
                                    "click selects, drag moves. no seeking while recording."
                                } else {
                                    "click selects and seeks. drag moves. right-click: actions."
                                });
                        let pointer = response.interact_pointer_pos();
                        let edge_width = (clip_rect.width() / 3.0).min(12.0);
                        for edge in [
                            Rect::from_min_max(clip_rect.min, Pos2::new(clip_rect.left() + edge_width, clip_rect.bottom())),
                            Rect::from_min_max(Pos2::new(clip_rect.right() - edge_width, clip_rect.top()), clip_rect.max),
                        ] {
                            help_at(ui, edge, "CLIP EDGE", "drag to trim or extend. content stays in place; trimmed parts come back when you drag out again.");
                        }
                        if response.hover_pos().is_some_and(|pos| {
                            (pos.x - clip_rect.left()).abs().min(
                                (pos.x - clip_rect.right()).abs()) <= edge_width
                        }) {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                        }
                        if response.clicked() {
                            clip_click = Some((track.id, clip.id, ui.input(|input| input.modifiers.shift)));
                            // egui resolves clicked on release and rejects a drag.
                            // Trim edges remain selection-only, even without movement.
                            if plain_click && let Some(pos) = pointer
                                && pos.x > clip_rect.left() + edge_width
                                && pos.x < clip_rect.right() - edge_width
                                && ui.input(|input| input.pointer.press_origin()).is_none_or(|press|
                                    press.x > clip_rect.left() + edge_width
                                    && press.x < clip_rect.right() - edge_width)
                            {
                                seek_to = Some(timeline_seek_frame(pos.x, canvas.left(), self.zoom,
                                    tempo_map, self.sample_rate));
                            }
                        }
                        if response.drag_started_by(egui::PointerButton::Primary) {
                            // `interact_pointer_pos` is the current drag position.
                            // Reconstruct the press position, not an intermediate position.
                            if let Some(pos) = pointer {
                                let delta = response.total_drag_delta().map_or(0.0, |d| d.x);
                                let press_x = pos.x - delta;
                                self.clip_drag_origin_x = Some(press_x);
                                self.clip_gesture_snap = Some(EditGestureSnap {
                                    grid: effective_grid, enabled: self.snap, px_per_quarter: self.zoom,
                                    scroll_x: viewport.min.x, time_origin_x: canvas.left() + TRACK_HEADER_W,
                                });
                                let dl = (press_x - clip_rect.left()).abs();
                                let dr = (press_x - clip_rect.right()).abs();
                                self.clip_resize_drag = (dl.min(dr) <= edge_width).then_some({
                                    if dl <= dr { ClipTrimEdge::Left }
                                    else { ClipTrimEdge::Right }
                                });
                            }
                            drag_selection = Some((track.id, clip.id,
                                self.clip_resize_drag.is_none() && is_selected));
                        }
                        if response.dragged_by(egui::PointerButton::Primary) {
                            let delta = response.total_drag_delta().map_or(0.0, |d| d.x);
                            if self.clip_resize_drag.is_some() {
                                self.clip_resize_preview = Some((clip.id, delta));
                            } else {
                                self.clip_drag_preview = Some((clip.id, delta));
                            }
                        }
                        if response.drag_stopped_by(egui::PointerButton::Primary) {
                            let released_delta = pointer.zip(self.clip_drag_origin_x.take())
                                .map(|(pos, origin)| pos.x - origin);
                            let resize_preview_for_clip = self.clip_resize_preview
                                .is_some_and(|(id, _)| id == clip.id);
                            if let Some(edge) = self.clip_resize_drag
                                .filter(|_| resize_preview_for_clip)
                            {
                                drop_trim = self.clip_resize_preview.take()
                                    .map(|(id, delta)| (id, edge, released_delta.unwrap_or(delta)));
                                self.clip_resize_drag = None;
                            } else {
                                drop_move = self.clip_drag_preview.take()
                                    .map(|(id, delta)| (id, released_delta.unwrap_or(delta)));
                            }
                        }
                        // The clip itself covers most of the lane. Give it
                        // the same track menu without swallowing left drags.
                        response.context_menu(|ui| { eg_menu_body(ui);
                            clip_context_menu(
                                ui, ClipMenuTarget { track: id, clip: clip.id, kind,
                                    parent, can_split: true, can_paste_channel: can_paste,
                                    audio_reversed: audio_reversed(&clip.kind),
                                    color: clip.color,
                                    crossfade_curve: match &clip.kind {
                                        ClipKind::Audio(audio) => Some(audio.crossfade_curve),
                                        ClipKind::Midi(_) => None,
                                    } }, &groups,
                                &mut track_action, &mut clip_action);
                            grid_menu(ui, grid_now, snap_now, &mut grid_choice);
                        });
                    }
                    if kind == TrackKind::Midi
                        && track.clips.is_empty()
                        && !recording
                    {
                        let lane_clip = Rect::from_min_max(
                            Pos2::new(canvas.left() + TRACK_HEADER_W, row_y),
                            Pos2::new(canvas.right(), row_y + row_h),
                        )
                        .intersect(painter.clip_rect());
                        if lane_clip.width() > 220.0 {
                            painter.with_clip_rect(lane_clip).text(
                                Pos2::new(lane_clip.left() + 10.0, row_y + row_h * 0.5),
                                egui::Align2::LEFT_CENTER,
                                "double-click, drag or right-click to add a midi clip",
                                eg_mono(9.0),
                                EG_ASH,
                            );
                        }
                    }
                    if let Some(take) = active_take {
                        let pixels_per_frame = self.zoom / (seconds_per_beat * f64::from(self.sample_rate)) as f32;
                        let x = lane.left() + take.start_frame as f32 * pixels_per_frame;
                        let preview = Rect::from_min_size(Pos2::new(x, row_y + 6.0),
                            Vec2::new((take.frames as f32 * pixels_per_frame).max(2.0), row_h - 12.0));
                        if painter.clip_rect().intersects(preview) {
                            painter.rect_filled(preview, 6.0, RECORDING_FILL);
                            painter.rect_stroke(preview, 6.0, Stroke::new(1.0_f32, RECORDING_RED),
                                egui::StrokeKind::Inside);
                            paint_recording_waveform(&painter, preview, take, pixels_per_frame);
                        }
                    }
                }

                // Crossfades between overlapping audio clips on each track.
                let mut crossfades: Vec<CrossfadeDraw> = Vec::new();
                for &(track_idx, _) in &visible_tracks {
                    let track = &self.project.tracks[track_idx];
                    let Some((_, row_top, _)) = row_spans.iter()
                        .find(|(id, _, _)| *id == track.id).copied() else { continue };
                    let top = row_top + 9.0;
                    let bottom = row_top + arrangement_track_height(track) - 9.0;
                    let mut audio: Vec<_> = track.clips.iter().filter(|clip| {
                        matches!(clip.kind, ClipKind::Audio(_))
                    }).collect();
                    audio.sort_by_key(|clip| clip.start.ticks());
                    for pair in audio.windows(2) {
                        let (first, second) = (pair[0], pair[1]);
                        let first_end = first.start.ticks() + first.duration.ticks();
                        let second_end = second.start.ticks() + second.duration.ticks();
                        let overlap_end = first_end.min(second_end);
                        let overlap = overlap_end - second.start.ticks();
                        if overlap <= 0 {
                            continue;
                        }
                        let ClipKind::Audio(audio) = &second.kind else { continue };
                        let fade_ms = audio.crossfade_in_ms;
                        let fade_ticks = match fade_ms {
                            None | Some(0) => overlap,
                            Some(ms) => ((f64::from(ms) / 1000.0
                                * f64::from(self.sample_rate) / frames_per_tick).round() as i64)
                                .clamp(1, overlap),
                        };
                        let lanes_x = canvas.left() + TRACK_HEADER_W;
                        let x0 = lanes_x + second.start.ticks() as f32 / PPQ as f32 * self.zoom;
                        let x1 = lanes_x + overlap_end as f32 / PPQ as f32 * self.zoom;
                        let handle = x1 - fade_ticks as f32 / PPQ as f32 * self.zoom;
                        crossfades.push((second.id, x0, x1, handle, top, bottom, overlap, fade_ms));
                    }
                }
                for (clip_id, x0, x1, handle, top, bottom, overlap, fade_ms) in &crossfades {
                    let enabled = fade_ms.is_some();
                    let stroke = Stroke::new(1.0_f32,
                        Color32::from_rgba_unmultiplied(255, 143, 82, if enabled { 150 } else { 55 }));
                    painter.line_segment([Pos2::new(*x0, *top), Pos2::new(*x1, *bottom)], stroke);
                    painter.line_segment([Pos2::new(*x0, *bottom), Pos2::new(*x1, *top)], stroke);
                    painter.line_segment([Pos2::new(*handle, *top), Pos2::new(*handle, *bottom)],
                        Stroke::new(1.5_f32, if enabled { EG_EMBER } else { EG_SMOKE }));
                    painter.circle_filled(Pos2::new(*handle, (*top + *bottom) / 2.0), 3.5,
                        if enabled { EG_EMBER } else { EG_SMOKE });
                    let handle_rect = Rect::from_center_size(
                        Pos2::new(*handle, (*top + *bottom) / 2.0), Vec2::new(14.0, 22.0));
                    let response = ui.interact(handle_rect,
                        egui::Id::new(("arrangement_crossfade", *clip_id)), Sense::drag())
                        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
                        .help("CROSSFADE", "drag to set or change the crossfade length. it ends at the overlap's end.");
                    if response.drag_started_by(egui::PointerButton::Primary) {
                        self.crossfade_drag = Some(*clip_id);
                    }
                    if response.dragged_by(egui::PointerButton::Primary)
                        && let Some(pos) = response.interact_pointer_pos() {
                        let ticks = ((*x1 - pos.x) / self.zoom * PPQ as f32)
                            .round().clamp(0.0, *overlap as f32) as i64;
                        let ms = if ticks >= *overlap { Some(0) } else {
                            Some((ticks as f64 * frames_per_tick
                                / f64::from(self.sample_rate) * 1000.0)
                                .round().max(1.0) as u32)
                        };
                        if let Some(clip) = self.project.tracks.iter_mut()
                            .flat_map(|track| &mut track.clips)
                            .find(|clip| clip.id == *clip_id)
                            && let ClipKind::Audio(audio) = &mut clip.kind {
                            audio.crossfade_in_ms = ms;
                            self.dirty = true;
                        }
                    }
                    if response.drag_stopped_by(egui::PointerButton::Primary) {
                        self.crossfade_drag = None;
                        crossfade_commit = true;
                    }
                }
                // Track lanes sit under their clip rows, master lanes below all tracks.
                let mut lane_y = canvas.top() + timeline_height;
                let master_index = self.project.tracks.len();
                let owners = visible_tracks.iter().map(|&(index, _)| {
                    let track = &self.project.tracks[index];
                    (track.id, arrangement_track_height(track), track.automation.as_slice(), index)
                }).chain(std::iter::once((
                    MASTER_CHANNEL_KEY,
                    TRACK_ROW_H + (track_height.max(TRACK_ROW_H) - track_height),
                    self.project.master.automation.as_slice(), master_index,
                )));
                for (owner, row_height, lanes, index) in owners {
                    lane_y += row_height;
                    for (lane_index, (lane, (label, parameter))) in lanes.iter().zip(&lane_labels[index]).enumerate() {
                        let rect = Rect::from_min_size(Pos2::new(canvas.left(), lane_y),
                            Vec2::new(canvas.width(), AUTOMATION_LANE_H));
                        lane_y += AUTOMATION_LANE_H;
                        if reveal_lane == Some((owner, lane.target)) {
                            let x = ui.clip_rect().center().x;
                            ui.scroll_to_rect(Rect::from_min_max(
                                Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom()),
                            ), None);
                        }
                        if !ui.is_rect_visible(rect) {
                            continue;
                        }
                        let selected_points: Vec<usize> = automation_selected_snapshot.iter()
                            .filter(|(owner_id, lane_id, _)| *owner_id == owner && *lane_id == lane_index)
                            .map(|(_, _, point)| *point)
                            .collect();
                        if let Some(edit) = automation_lane_ui(ui, &painter, owner, lane,
                            label, lane_index, rect,
                            canvas.left() + TRACK_HEADER_W, self.zoom, self.snap,
                            &mut self.automation_drag, *parameter, &selected_points,
                            play_tick)
                        {
                            automation_edit = Some(edit);
                        }
                    }
                    // Loop-recorded take lanes follow the automation lanes.
                    if index < master_index {
                        let (tempo_map, rate) = (&self.project.tempo_map, self.sample_rate);
                        let tick_to_frame = |tick: i64| tempo_map
                            .sample_frame_at(MusicalTime::from_ticks(tick.max(0)), rate).unwrap_or(0);
                        let (signature, meters, grid, snap) = (self.project.time_signature,
                            &self.project.meter_changes, effective_grid, self.snap);
                        let snap = |tick| snap_timeline_tick(signature, meters, grid, snap, tick);
                        let geometry = TakeLaneGeometry {
                            left: canvas.left(), right: canvas.right(), zoom: self.zoom,
                            tick_to_frame: &tick_to_frame, snap: &snap,
                        };
                        if let Some((take, start, end)) = take_lanes_ui(ui, &painter,
                            &self.project.tracks[index], &self.media, &geometry, &mut lane_y)
                        {
                            take_comp = Some((owner, take, start, end));
                        }
                    }
                }
                // Time selection: a faint ember wash over the lanes it edits.
                if let Some((start, end)) = self.time_selection.filter(|(a, b)| b > a) {
                    let x0 = canvas.left() + TRACK_HEADER_W
                        + start as f32 / PPQ as f32 * self.zoom;
                    let x1 = canvas.left() + TRACK_HEADER_W
                        + end as f32 / PPQ as f32 * self.zoom;
                    painter.rect_filled(Rect::from_min_max(
                        Pos2::new(x0, canvas.top() + timeline_height), Pos2::new(x1, canvas.bottom())),
                        0.0, EG_EMBER.gamma_multiply(0.07));
                }
                // Loop region: a faint amber wash over the lanes (FX loop tint).
                if let Some(range) = self.project.arrangement_loop.filter(|r| r.active()) {
                    let x0 = canvas.left() + TRACK_HEADER_W
                        + range.start.ticks() as f32 / PPQ as f32 * self.zoom;
                    let x1 = canvas.left() + TRACK_HEADER_W
                        + range.end.ticks() as f32 / PPQ as f32 * self.zoom;
                    painter.rect_filled(Rect::from_min_max(
                        Pos2::new(x0, canvas.top() + timeline_height), Pos2::new(x1, canvas.bottom())),
                        0.0, Color32::from_rgba_unmultiplied(255, 176, 31, 7));
                    for x in [x0, x1] {
                        painter.line_segment([Pos2::new(x, canvas.top() + timeline_height),
                            Pos2::new(x, canvas.bottom())],
                            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 176, 31, 40)));
                    }
                }

                if visible_tracks.is_empty() {
                    painter.text(Pos2::new(canvas.left() + TRACK_HEADER_W + 50.0,
                        canvas.top() + timeline_height + 42.0),
                        egui::Align2::LEFT_CENTER,
                        "no tracks yet. add a midi instrument or import an audio file.",
                        FontId::proportional(15.0), Color32::from_gray(151));
                }
                // Track move: an ember rule marks where the tracks will land.
                // Rubber band: a faint box selects the tracks and clips it touches.
                let pointer = ui.input(|input| input.pointer.latest_pos());
                let released = ui.input(|input| input.pointer.primary_released());
                match (&gesture, pointer) {
                    (Some(ArrangeGesture::MoveTracks(ids)), Some(pos)) if !row_spans.is_empty() => {
                        let index = track_insertion_index(&row_spans, pos.y);
                        let y = if index == 0 { row_spans[0].1 } else { row_spans[index - 1].2 };
                        painter.line_segment([Pos2::new(canvas.left(), y), Pos2::new(canvas.right(), y)],
                            Stroke::new(2.0_f32, EG_EMBER));
                        if released {
                            let insert_before = visible_tracks.get(index)
                                .map_or(self.project.tracks.len(), |&(track_index, _)| track_index);
                            gesture_done = Some(GestureDone::Move(ids.clone(), insert_before));
                        }
                    }
                    (Some(ArrangeGesture::Band(origin)), Some(pos)) => {
                        let band = Rect::from_two_pos(*origin, pos);
                        painter.rect_filled(band, 0.0, EG_EMBER.gamma_multiply(0.08));
                        painter.rect_stroke(band, 0.0, Stroke::new(1.0_f32, EG_EMBER),
                            egui::StrokeKind::Inside);
                        if released {
                            let clips = clip_rects.iter().filter(|(_, _, rect)| rect.intersects(band))
                                .map(|(track, clip, _)| (*track, *clip)).collect();
                            gesture_done = Some(GestureDone::Band(
                                tracks_in_band(&row_spans, band.top(), band.bottom()), clips));
                        }
                    }
                    _ => {}
                }
                // Empty MIDI lane drag: create a custom-length clip, or fall
                // back to the marquee once the pointer leaves the origin row.
                if let Some(mut drag) = midi_lane_drag_state(ui.ctx()) {
                    let pointer_now = ui.input(|input| input.pointer.latest_pos());
                    let primary_down = ui.input(|input| input.pointer.primary_down());
                    let escape_now = ui.input(|input| input.key_pressed(egui::Key::Escape));
                    let stale = midi_lane_drag_token(
                        midi_drag_identity,
                        &self.project.name,
                        self.project.time_signature,
                        meter_changes,
                        self.next_id,
                        self.history.revision(),
                        &self.project.tracks,
                        drag.track,
                    ) != drag.project_token;
                    if stale
                        || escape_now
                        || pointer_now.is_none()
                        || (!primary_down && !released)
                    {
                        clear_midi_lane_drag_state(ui.ctx());
                        if escape_now {
                            ui.ctx().stop_dragging();
                            self.status = "clip creation canceled".into();
                        }
                    } else if let Some(pointer_now) = pointer_now {
                        let stored_h = (drag.lane_bottom - drag.lane_top).max(1.0);
                        let (row_top, row_h) = row_spans
                            .iter()
                            .find(|(id, _, _)| *id == drag.track)
                            .map(|(_, top, _)| (*top, stored_h))
                            .unwrap_or((drag.lane_top, stored_h));
                        if drag.band_fallback
                            || pointer_now.y < row_top
                            || pointer_now.y > row_top + row_h
                        {
                            drag.band_fallback = true;
                            let band = Rect::from_two_pos(drag.origin, pointer_now);
                            painter.rect_filled(band, 0.0, EG_EMBER.gamma_multiply(0.08));
                            painter.rect_stroke(
                                band,
                                0.0,
                                Stroke::new(1.0_f32, EG_EMBER),
                                egui::StrokeKind::Inside,
                            );
                            if released {
                                let clips = clip_rects
                                    .iter()
                                    .filter(|(_, _, rect)| rect.intersects(band))
                                    .map(|(track, clip, _)| (*track, *clip))
                                    .collect();
                                gesture_done = Some(GestureDone::Band(
                                    tracks_in_band(&row_spans, band.top(), band.bottom()),
                                    clips,
                                ));
                                clear_midi_lane_drag_state(ui.ctx());
                            } else {
                                store_midi_lane_drag_state(ui.ctx(), drag);
                            }
                        } else {
                            let (start, end) = midi_lane_drag_range(&drag, pointer_now.x);
                            let problem = midi_lane_span_problem_for(
                                &self.project.tracks,
                                self.project.time_signature,
                                meter_changes,
                                self.read_only.is_some(),
                                recording,
                                self.next_id,
                                drag.track,
                                start,
                                end,
                            );
                            let label = midi_clip_range_label(
                                &drag.meters,
                                drag.signature,
                                start,
                                end,
                            );
                            let lanes_left = canvas.left() + TRACK_HEADER_W;
                            let lane_clip = Rect::from_min_max(
                                Pos2::new(lanes_left, canvas.top() + timeline_height),
                                Pos2::new(canvas.right(), canvas.bottom()),
                            )
                            .intersect(ui.clip_rect());
                            paint_midi_lane_drag_preview(
                                &painter,
                                lanes_left,
                                row_top,
                                row_h,
                                drag.snap.px_per_quarter,
                                lane_clip,
                                start,
                                end,
                                &label,
                                problem.is_none(),
                            );
                            if released {
                                midi_clip_span_request = Some((drag.track, start, end));
                                clear_midi_lane_drag_state(ui.ctx());
                            } else {
                                store_midi_lane_drag_state(ui.ctx(), drag);
                            }
                        }
                    }
                }
                // Empty space below the tracks: an instrument or sample dropped
                // here gets a new track of the right kind.
                let master_y = canvas.top() + timeline_height + track_height.max(TRACK_ROW_H);
                let empty_top = if master_lane_height > 0.0 {
                    master_y + TRACK_ROW_H + master_lane_height
                } else {
                    next_row_y
                };
                let empty_space = Rect::from_min_max(
                    Pos2::new(canvas.left(), empty_top), canvas.max);
                help_at(ui, Rect::from_min_max(Pos2::new(canvas.left() + TRACK_HEADER_W, empty_top), canvas.max),
                    "EMPTY SPACE", "drop an instrument or sample here for a new track.");
                note_file_drop_zone(ui, empty_space, None, None);
                if empty_space.height() > 4.0
                    && let Some(item) = library_drop_on(ui, empty_space, None) {
                    library_drop = Some((None, item));
                }
                let master = Rect::from_min_size(Pos2::new(canvas.left(), master_y),
                    Vec2::new(TRACK_HEADER_W, TRACK_ROW_H));
                painter.rect_filled(master, 0.0, EG_CARBON);
                help_at(ui, master, "MASTER", "the stereo mix of all tracks.");
                painter.line_segment([master.left_top(), master.right_top()],
                    Stroke::new(1.0_f32, EG_LINE2));
                painter.rect_filled(Rect::from_min_size(master.min,
                    Vec2::new(3.0, master.height())), 0.0, EG_EMBER);
                painter.text(master.min + Vec2::new(14.0, 18.0),
                    egui::Align2::LEFT_TOP, "MASTER", eg_display(14.0), EG_PHOSPHOR);
                painter.text(master.min + Vec2::new(14.0, 42.0),
                    egui::Align2::LEFT_TOP, "STEREO OUT · 0 dB", eg_mono(9.0), EG_ASH);
                eg_segment_meter(&painter, Rect::from_min_size(
                    master.min + Vec2::new(14.0, 58.0), Vec2::new(TRACK_HEADER_W - 28.0, 6.0)),
                    master_meter, 24, false);

                if !recording {
                    let picker = Rect::from_min_size(master.min + Vec2::new(98.0, 8.0), Vec2::new(123.0, 18.0));
                    ui.scope_builder(egui::UiBuilder::new().id_salt("master-automation-picker").max_rect(picker), |ui| {
                        ui.menu_button(eg_legend("+ AUTOMATION"), |ui| { eg_menu_body(ui);
                            if ui.button("master volume").clicked() {
                                automation_target = Some((MASTER_CHANNEL_KEY, AutomationTarget::MasterVolume));
                                ui.close();
                            }
                            if let Some(target) = automation_effect_picker(ui, &self.project.master.effects, true) {
                                automation_target = Some((MASTER_CHANNEL_KEY, target));
                            }
                        });
                    });
                }

                let play_x = canvas.left() + TRACK_HEADER_W +
                    play_tick as f32 / PPQ as f32 * self.zoom;
                if play_x >= canvas.left() + TRACK_HEADER_W {
                    let reduce_motion = ui.ctx().style().animation_time <= 0.0;
                    eg_playhead(&painter, play_x, canvas.top() + timeline_height,
                        canvas.bottom(), self.playing, reduce_motion);
                }
                if self.follow_playhead && self.playing {
                    let play_content = TRACK_HEADER_W
                        + play_tick as f32 / PPQ as f32 * self.zoom;
                    let view_left = viewport.min.x + TRACK_HEADER_W;
                    let view_right = viewport.min.x + viewport.width() - 48.0;
                    if play_content < view_left || play_content > view_right {
                        follow_scroll = Some(
                            (play_content - TRACK_HEADER_W - viewport.width() * 0.15).max(0.0));
                    }
                }

                canvas_response.context_menu(|ui| { eg_menu_body(ui);
                    empty_track_context_menu(ui, &mut track_action);
                    grid_menu(ui, grid_now, snap_now, &mut grid_choice);
                });
                ui.set_clip_rect(viewport_clip);
                let ruler_painter = ui.painter_at(ruler_band);
                ruler_painter.rect_filled(ruler_band, 0.0, EG_CARBON);
                ruler_painter.line_segment([ruler_band.left_bottom() - Vec2::new(0.0, 0.5),
                    ruler_band.right_bottom() - Vec2::new(0.0, 0.5)], Stroke::new(1.0_f32, EG_LINE2));
                let lanes_left = canvas.left() + TRACK_HEADER_W;
                for &(bar, start, signature) in &bars {
                    let x = lanes_left + start as f32 / PPQ as f32 * self.zoom;
                    let major = bar % 4 == 0;
                    let tick_top = ruler_y + if major { 14.0 } else { 22.0 };
                    ruler_painter.line_segment([Pos2::new(x + 0.5, tick_top),
                        Pos2::new(x + 0.5, ruler_y + TIMELINE_TOP - 1.0)],
                        Stroke::new(1.0_f32, if major { EG_BONE } else { EG_ASH }));
                    let label = if u32::try_from(bar).is_ok_and(|bar| {
                        meter_changes.binary_search_by_key(&bar, |&(bar, _)| bar).is_ok()
                    }) {
                        format!("{:02}  {}/{}", bar + 1, signature.numerator, signature.denominator)
                    } else { format!("{:02}", bar + 1) };
                    ruler_painter.text(Pos2::new(x + 5.0, ruler_y + 18.0),
                        egui::Align2::LEFT_CENTER, label,
                        eg_mono(10.0), if major { EG_BONE } else { EG_ASH });
                    if self.zoom > 20.0 {
                        let spacing = 4.0 * self.zoom / f32::from(signature.denominator.max(1));
                        for beat in 1..signature.numerator {
                            let bx = x + f32::from(beat) * spacing + 0.5;
                            ruler_painter.line_segment([Pos2::new(bx, ruler_y + TIMELINE_TOP - 6.0),
                                Pos2::new(bx, ruler_y + TIMELINE_TOP - 1.0)],
                                Stroke::new(1.0_f32, EG_SMOKE));
                        }
                    }
                }
                // Song markers row: named locations under the ruler. A flag
                // and tick anchor carry the marker colour; labels truncate
                // before the next flag and show their full name on hover or
                // focus. Hidden rows reclaim their height and register no
                // pointer region, so nothing behind them is intercepted.
                let marker_strip = marker_strip_rect(canvas, ruler_y, markers_visible);
                let marker_editing = self.marker_rename.is_some();
                let marker_lane = marker_strip.map(|strip| Rect::from_min_size(
                    Pos2::new(lanes_left, strip.top()),
                    Vec2::new((strip.right() - lanes_left).max(1.0), MARKER_STRIP_H),
                ));
                marker_lane_rect = marker_lane;
                let ruler_selection_bottom = ruler_y + TIMELINE_TOP
                    + if markers_visible { MARKER_STRIP_H } else { 0.0 };
                if let Some(strip) = marker_strip {
                    ruler_painter.rect_filled(strip, 0.0, EG_CARBON);
                    ruler_painter.rect_filled(Rect::from_min_size(strip.min,
                        Vec2::new(TRACK_HEADER_W, MARKER_STRIP_H)), 0.0, EG_VOID);
                    eg_label(&ruler_painter, strip.min + Vec2::new(14.0, MARKER_STRIP_H / 2.0),
                        egui::Align2::LEFT_CENTER, "LOCATIONS", EG_ASH);
                    ruler_painter.line_segment([strip.left_bottom() - Vec2::new(0.0, 0.5),
                        strip.right_bottom() - Vec2::new(0.0, 0.5)],
                        Stroke::new(1.0_f32, EG_LINE));
                    help_at(ui, Rect::from_min_size(strip.min, Vec2::new(88.0, MARKER_STRIP_H)),
                        "LOCATIONS",
                        "song markers are named locations in the song. add one at the playhead, drag to move, double-click to rename, or open the list for crowded songs.");
                    let (add_rect, list_rect) = marker_row_key_rects(canvas, ruler_y);
                    let add_response = ui.scope_builder(egui::UiBuilder::new()
                        .id_salt("marker-add-key").max_rect(add_rect), |ui| {
                        ui.add_enabled_ui(marker_editable, |ui| {
                            eg_key(ui, "marker_add_key", add_rect.size(), "+ ADD", false, EgKeyStyle::Toggle)
                        }).inner
                    }).inner.help("ADD MARKER (M)", if marker_editable {
                        "add a marker at the playhead as a named song location. key: m."
                    } else {
                        "this project is open read-only; markers can be viewed and jumped to, not edited."
                    });
                    if add_response.clicked() {
                        run_add_marker = true;
                    }
                    let list_response = ui.scope_builder(egui::UiBuilder::new()
                        .id_salt("marker-list-key").max_rect(list_rect), |ui| {
                        eg_key(ui, "marker_list_key", list_rect.size(), "LIST", marker_ui.list_open, EgKeyStyle::Toggle)
                    }).inner.help("MARKER LIST (F4)", "show every marker location in order, including crowded or overlapping ones.");
                    if list_response.clicked() {
                        open_markers_list = true;
                    }
                }
                if let Some(lane) = marker_lane {
                    let markers = &self.project.markers;
                    let measure = |text: &str| ruler_painter
                        .layout_no_wrap(text.to_owned(), eg_mono(9.5), EG_BONE).size().x;
                    let preview = marker_ui.drag.as_ref().map(|drag| (drag.id, drag.preview_tick));
                    let entries = layout_marker_strip(
                        markers, lane, lanes_left, self.zoom, preview, &measure,
                    );
                    if markers.is_empty() {
                        ruler_painter.with_clip_rect(lane.intersect(ruler_painter.clip_rect())).text(
                            Pos2::new(lane.left() + 12.0, lane.center().y),
                            egui::Align2::LEFT_CENTER,
                            "no markers yet. press + add or M to add one at the playhead.",
                            eg_mono(9.5), EG_ASH);
                    }
                    let marker_response = if marker_editing { None } else {
                        let response = ui.interact(lane,
                            egui::Id::new("arrangement_markers"), Sense::click_and_drag());
                        let hover = response.hover_pos()
                            .and_then(|pos| hit_marker_entry(&entries, pos, lane));
                        let help_text = hover
                            .and_then(|id| entries.iter().find(|entry| entry.id == id))
                            .map(|entry| format!(
                                "{} · {}. click jumps, drag moves, double-click renames, right-click: actions.",
                                entry.full_label,
                                marker_position_label(entry.tick, initial_meter, meter_changes)))
                            .unwrap_or_else(|| "named locations in the song. click a flag or label to jump. drag to move. double-click to rename. right-click: add, rename, move, delete or loop between markers.".to_owned());
                        let response = response.help("SONG MARKERS", help_text);
                        Some((response, hover))
                    };
                    let hovered_id = marker_response.as_ref().and_then(|(_, hover)| *hover);
                    let marker_response = marker_response.map(|(response, _)| response);
                    let lane_clip = lane.intersect(ruler_painter.clip_rect());
                    for entry in &entries {
                        if entry.x > lane.right() || entry.hit_rect.right() < lane.left() {
                            continue;
                        }
                        let color = eg_timeline_color(entry.color);
                        let selected = marker_ui.selected == Some(entry.id);
                        if entry.x >= lane.left() && entry.x <= lane.right() {
                            ruler_painter.line_segment([
                                Pos2::new(entry.x + 0.5, lane.top()),
                                Pos2::new(entry.x + 0.5, lane.bottom()),
                            ], Stroke::new(1.0_f32, color.gamma_multiply(if selected { 0.95 } else { 0.55 })));
                        }
                        let flag = entry.flag_rect.intersect(lane);
                        if flag.width() > 0.0 {
                            ruler_painter.rect_filled(flag, 0.0, color);
                            if selected || hovered_id == Some(entry.id) {
                                ruler_painter.rect_stroke(flag.expand(1.5), 1.0,
                                    Stroke::new(1.0_f32, EG_COBALT), egui::StrokeKind::Inside);
                            }
                        }
                        if !entry.label.is_empty() {
                            ruler_painter.with_clip_rect(lane_clip).text(
                                Pos2::new(entry.x + MARKER_ANCHOR_W, lane.center().y),
                                egui::Align2::LEFT_CENTER, &entry.label, eg_mono(9.5), color);
                            if selected && entry.x + MARKER_ANCHOR_W >= lane.left() {
                                let underline = Rect::from_min_max(
                                    Pos2::new(entry.x + MARKER_ANCHOR_W, lane.bottom() - 2.0),
                                    Pos2::new(entry.x + MARKER_ANCHOR_W + entry.label_width, lane.bottom() - 1.0));
                                ruler_painter.rect_filled(underline.intersect(lane), 0.0, EG_COBALT);
                            }
                        }
                    }
                    if let Some(drag) = &marker_ui.drag {
                        if let Some(entry) = entries.iter().find(|entry| entry.id == drag.id) {
                            let text = format!(
                                "{}  {}",
                                entry.full_label,
                                marker_readout(drag.preview_tick, initial_meter, meter_changes,
                                    tempo_map, self.sample_rate));
                            paint_marker_callout(&ruler_painter, lane, entry.x, &text,
                                eg_timeline_color(entry.color));
                        }
                    } else if let Some(id) = hovered_id.or(marker_ui.selected)
                        && let Some(entry) = entries.iter().find(|entry| entry.id == id)
                        && entry.label != entry.full_label
                    {
                        let text = format!(
                            "{}  {}",
                            entry.full_label,
                            marker_position_label(entry.tick, initial_meter, meter_changes));
                        paint_marker_callout(&ruler_painter, lane, entry.x, &text,
                            eg_timeline_color(entry.color));
                    }
                    if let Some(response) = &marker_response {
                        if response.secondary_clicked() {
                            let target = response.interact_pointer_pos()
                                .and_then(|pos| hit_marker_entry(&entries, pos, lane));
                            marker_ui.context_target = target;
                            if let Some(id) = target {
                                marker_ui.focus_marker(id);
                            }
                        }
                        if response.is_pointer_button_down_on()
                            && ui.input(|input| input.pointer.primary_pressed())
                        {
                            match response.interact_pointer_pos()
                                .and_then(|pos| hit_marker_entry(&entries, pos, lane))
                            {
                                Some(id) => {
                                    marker_ui.focus_marker(id);
                                    marker_ui.pending_jump = None;
                                }
                                None => marker_ui.clear_marker_context(),
                            }
                        }
                        let context_target = marker_ui.context_target;
                        response.context_menu(|ui| { eg_menu_body(ui);
                            if let Some(id) = context_target
                                && let Some(marker) = markers.iter().find(|marker| marker.id == id)
                            {
                                let name = marker_display_name(marker);
                                let pos = marker_position_label(marker.at.ticks(), initial_meter, meter_changes);
                                ui.label(egui::RichText::new(format!("{name} · {pos}"))
                                    .font(eg_mono(10.0)).color(EG_ASH));
                                if ui.add_enabled(marker_editable,
                                        egui::Button::new(format!("rename “{name}”")))
                                    .help("RENAME MARKER", "change this marker's name. key: F2 for the selected marker.")
                                    .clicked() {
                                    pending_marker_rename = Some(id);
                                    ui.close();
                                }
                                if ui.add_enabled(marker_editable,
                                        egui::Button::new(format!("move “{name}” to playhead")))
                                    .help("MOVE MARKER", "move this marker to the playhead position, snapped to the grid when snap is on. key: ctrl+left / ctrl+right moves the selected marker one grid step.")
                                    .clicked() {
                                    pending_marker_move_to_playhead = Some(id);
                                    ui.close();
                                }
                                if ui.add_enabled(marker_editable,
                                        egui::Button::new(format!("delete “{name}”")))
                                    .help("DELETE MARKER", "remove this marker. undo brings it back with the same ID, name and position. key: ctrl+delete removes the selected marker.")
                                    .clicked() {
                                    pending_marker_delete = Some(id);
                                    ui.close();
                                }
                                ui.separator();
                            }
                            if ui.add_enabled(marker_editable, egui::Button::new("add marker at playhead"))
                                .help("ADD MARKER", "add a marker at the playhead. key: m.")
                                .clicked() {
                                run_add_marker = true;
                                ui.close();
                            }
                            if ui.button("loop between markers")
                                .help("LOOP BETWEEN MARKERS", "set the loop bracket between the two markers surrounding the playhead. rejected before the first or after the last marker.")
                                .clicked() {
                                run_loop_markers = true;
                                ui.close();
                            }
                            if ui.button("marker list")
                                .help("MARKER LIST", "show every marker location in order. key: F4.")
                                .clicked() {
                                open_markers_list = true;
                                ui.close();
                            }
                        });
                        if response.double_clicked() {
                            marker_ui.pending_jump = None;
                            if let Some(pos) = response.interact_pointer_pos()
                                && let Some(id) = hit_marker_entry(&entries, pos, lane)
                            {
                                marker_ui.focus_marker(id);
                                if marker_editable {
                                    pending_marker_rename = Some(id);
                                } else {
                                    self.error = Some("this project is open read-only".into());
                                }
                            }
                        } else if response.clicked()
                            && let Some(pos) = response.interact_pointer_pos()
                            && let Some(id) = hit_marker_entry(&entries, pos, lane)
                        {
                            marker_ui.focus_marker(id);
                            let now = ui.ctx().input(|input| input.time);
                            marker_ui.pending_jump = Some(PendingMarkerJump {
                                id,
                                deadline: now + MIDI_LANE_DOUBLE_CLICK_DELAY,
                            });
                            ui.ctx().request_repaint_after(Duration::from_secs_f64(
                                MIDI_LANE_DOUBLE_CLICK_DELAY,
                            ));
                        }
                        if response.drag_started_by(egui::PointerButton::Primary) {
                            let press = ui.input(|input| input.pointer.press_origin())
                                .or(response.interact_pointer_pos());
                            if let Some(press) = press
                                && let Some(id) = hit_marker_entry(&entries, press, lane)
                                && let Some(marker) = markers.iter().find(|marker| marker.id == id)
                            {
                                marker_ui.focus_marker(id);
                                marker_ui.pending_jump = None;
                                if marker_editable {
                                    let origin_x = marker_x(marker.at.ticks(), lanes_left, self.zoom);
                                    marker_ui.drag = Some(MarkerDragState {
                                        id,
                                        grab_offset_px: press.x - origin_x,
                                        lane_left: lanes_left,
                                        zoom: self.zoom,
                                        grid: grid_now,
                                        snap: snap_now,
                                        signature: initial_meter,
                                        meter_changes: meter_changes.clone(),
                                        preview_tick: marker.at.ticks(),
                                    });
                                    ui.ctx().request_repaint();
                                } else if self.error.is_none() {
                                    self.error = Some("this project is open read-only".into());
                                }
                            }
                        }
                        if response.dragged_by(egui::PointerButton::Primary)
                            && let (Some(drag), Some(pos)) = (marker_ui.drag.as_mut(), response.interact_pointer_pos())
                        {
                            let raw = marker_tick_from_x(pos.x - drag.grab_offset_px, drag.lane_left, drag.zoom);
                            let snapped = snap_marker_drag_tick(raw, drag);
                            if snapped != drag.preview_tick {
                                drag.preview_tick = snapped;
                                ui.ctx().request_repaint();
                            }
                        }
                        if response.drag_stopped_by(egui::PointerButton::Primary)
                            && let Some(drag) = marker_ui.drag.take()
                        {
                            marker_ui.focus_marker(drag.id);
                            pending_marker_move = Some((drag.id, drag.preview_tick));
                        }
                    }
                }
                if let Some((start, end)) = self.time_selection.filter(|(a, b)| b > a) {
                    let x0 = lanes_left + start as f32 / PPQ as f32 * self.zoom;
                    let x1 = lanes_left + end as f32 / PPQ as f32 * self.zoom;
                    ruler_painter.rect_filled(Rect::from_min_max(
                        Pos2::new(x0, ruler_y), Pos2::new(x1, ruler_selection_bottom)),
                        0.0, EG_EMBER.gamma_multiply(0.14));
                    for x in [x0, x1] {
                        ruler_painter.line_segment([Pos2::new(x, ruler_y),
                            Pos2::new(x, ruler_selection_bottom)],
                            Stroke::new(1.0_f32, EG_EMBER));
                    }
                }
                ruler_painter.rect_filled(Rect::from_min_size(ruler_band.min,
                    Vec2::new(TRACK_HEADER_W, TIMELINE_TOP)), 0.0, EG_VOID);
                ruler_painter.line_segment([Pos2::new(lanes_left - 0.5, ruler_y),
                    Pos2::new(lanes_left - 0.5, ruler_y + TIMELINE_TOP)], Stroke::new(1.0_f32, EG_LINE2));
                eg_label(&ruler_painter, ruler_band.min + Vec2::new(14.0, TIMELINE_TOP / 2.0),
                    egui::Align2::LEFT_CENTER, "TRACKS", EG_ASH);
                if play_x >= lanes_left {
                    eg_playhead_cap(&ruler_painter, play_x, ruler_y + 6.0);
                    eg_glow_line(&ruler_painter, [Pos2::new(play_x, ruler_y + 16.0),
                        Pos2::new(play_x, ruler_y + TIMELINE_TOP)], 1.5, EG_EMBER);
                }
                let ruler_rect = Rect::from_min_size(
                    Pos2::new(canvas.left() + TRACK_HEADER_W, ruler_y),
                    Vec2::new((canvas.width() - TRACK_HEADER_W).max(1.0), TIMELINE_TOP));
                let ruler_response = ui.interact(ruler_rect,
                    egui::Id::new("arrangement_seek_ruler"), Sense::click_and_drag())
                    .help("RULER", if recording { "seeking waits until recording stops." }
                        else { "click to seek. drag the top edge to draw the loop." });
                if ruler_response.clicked() && plain_click && !marker_editing
                    && let Some(pos) = ruler_response.interact_pointer_pos() {
                    seek_to = Some(timeline_seek_frame(
                        pos.x, canvas.left(), self.zoom, tempo_map, self.sample_rate,
                    ));
                }
                // Shift-drag the ruler selects a time range for insert/delete.
                let shift_now = ui.input(|input| input.modifiers.shift);
                if !marker_editing && shift_now && (ruler_response.drag_started_by(egui::PointerButton::Primary)
                    || ruler_response.dragged_by(egui::PointerButton::Primary))
                    && let Some(pos) = ruler_response.interact_pointer_pos() {
                    let frame = timeline_seek_frame(
                        pos.x, canvas.left(), self.zoom, tempo_map, self.sample_rate);
                    let tick = tempo_map.tick_at_frame(frame, self.sample_rate).unwrap_or(0);
                    if ruler_response.drag_started_by(egui::PointerButton::Primary)
                        || self.time_selection.is_none() {
                        self.time_selection = Some((tick, tick));
                    } else if let Some((anchor, _)) = self.time_selection {
                        self.time_selection = Some((anchor.min(tick), anchor.max(tick)));
                    }
                }
                ruler_response.context_menu(|ui| { eg_menu_body(ui);
                    let has_selection = self.time_selection.is_some_and(|(start, end)| end > start);
                    if ui.add_enabled(has_selection, egui::Button::new("insert silence"))
                        .help("INSERT SILENCE", "shift the selected range to the right across clips, automation, tempo and markers.")
                        .clicked() {
                        run_insert_time = true;
                        ui.close();
                    }
                    if ui.add_enabled(has_selection, egui::Button::new("delete time"))
                        .help("DELETE TIME", "remove the selected range from clips, automation, tempo and markers.")
                        .clicked() {
                        run_delete_time = true;
                        ui.close();
                    }
                    if ui.add_enabled(has_selection, egui::Button::new("clear time selection")).clicked() {
                        clear_time_selection = true;
                        ui.close();
                    }
                    ui.separator();
                    if ui.add_enabled(marker_editable, egui::Button::new("add marker at playhead"))
                        .help("ADD MARKER", "add a marker at the playhead. key: m.")
                        .clicked() {
                        run_add_marker = true;
                        ui.close();
                    }
                    if ui.button("loop between markers")
                        .help("LOOP BETWEEN MARKERS", "set the loop bracket between the two markers surrounding the playhead.")
                        .clicked() {
                        run_loop_markers = true;
                        ui.close();
                    }
                    if ui.button("marker list")
                        .help("MARKER LIST", "show every marker location in order. key: F4.")
                        .clicked() {
                        open_markers_list = true;
                        ui.close();
                    }
                });
                let beat_grid = if ruler_snap.enabled {
                    ruler_snap.grid.ticks(ruler_bar_ticks) as f32 / PPQ as f32
                } else { 0.25 / 8.0 };
                let snap_beat = |beat: f32| {
                    if !ruler_snap.enabled {
                        (beat / beat_grid).round() * beat_grid
                    } else {
                        snap_timeline_tick(initial_meter, meter_changes, ruler_snap.grid, true, (beat * PPQ as f32).round() as i64)
                            as f32 / PPQ as f32
                    }
                };
                let adjacent_beat = |beat: f32, direction: i64| {
                    if !ruler_snap.enabled {
                        return beat + direction as f32 * beat_grid.max(0.25);
                    }
                    let tick = (beat * PPQ as f32).round() as i64;
                    let query = if direction < 0 { tick.saturating_sub(1).max(0) } else { tick };
                    let (left, right) = arrangement_grid_bounds(initial_meter, meter_changes, ruler_snap.grid, query);
                    let adjacent = if direction < 0 { left } else { right };
                    adjacent as f32 / PPQ as f32
                };
                let (next_loop, finished) = loop_bracket_ui(ui, &ruler_painter,
                    self.project.arrangement_loop, ruler_rect, lanes_left, ruler_snap.px_per_quarter,
                    snap_beat, adjacent_beat, &mut self.loop_drag, false, !recording);
                loop_edit = next_loop;
                loop_finished = finished;
                let punch_ruler = ruler_rect.translate(Vec2::new(0.0, TIMELINE_TOP - LOOP_ZONE_H));
                (punch_edit, _) = loop_bracket_ui(ui, &ruler_painter,
                    self.project.punch_range, punch_ruler, lanes_left, ruler_snap.px_per_quarter,
                    snap_beat, adjacent_beat, &mut self.punch_drag, true, !recording);
                // Freeze the snap from the frame a bracket drag begins until it ends.
                if self.loop_drag.is_some() || self.punch_drag.is_some() {
                    self.ruler_gesture.get_or_insert(RulerGesture { snap: ruler_snap, before: ruler_before });
                } else {
                    self.ruler_gesture = None;
                }
                if show_tempo {
                    let lane = Rect::from_min_size(
                        Pos2::new(canvas.left(), ruler_selection_bottom),
                        Vec2::new(canvas.width(), TEMPO_LANE_HEIGHT),
                    );
                    tempo_edit = tempo_lane_ui(ui, lane, self.zoom, tempo_map, (initial_meter, meter_changes),
                        (grid_now, snap_now), !recording && self.read_only.is_none());
                }
            });
        if pending_seek_transport_change && self.note_explicit_transport_change() {
            self.status = "queued recording canceled • resolving lane click".into();
        }
        if crossfade_commit {
            self.restart_for_edit();
        }
        if let Some(viewport) = last_viewport {
            self.arrangement_viewport = Some(viewport);
        }
        if let Some(scroll) = follow_scroll {
            self.pending_arrange_scroll = Some(scroll);
            ui.ctx().request_repaint();
        }
        if clear_time_selection {
            self.time_selection = None;
        }
        // Focus lifecycle after layout: a press outside the marker lane,
        // another keyboard/modal owner or a hidden row clears marker context.
        marker_ui.last_lane = marker_lane_rect;
        if let Some(pos) = marker_press
            && self.marker_rename.is_none()
            && marker_lane_rect.is_none_or(|lane| !lane.contains(pos))
        {
            marker_ui.clear_marker_context();
        }
        if marker_external_keyboard_owner(self, ui.ctx())
            && !marker_ui.rename_closed_this_frame(ui.ctx())
        {
            marker_ui.clear_marker_context();
        }
        if !marker_ui.show {
            marker_ui.clear_marker_context();
        }
        if run_add_marker {
            let before: Vec<u64> = self.project.markers.iter().map(|marker| marker.id).collect();
            self.add_marker_at_playhead();
            if let Some(id) = self.project.markers.iter()
                .find(|marker| !before.contains(&marker.id))
                .map(|marker| marker.id)
            {
                marker_ui.focus_marker(id);
                marker_ui.drag = None;
                marker_ui.pending_jump = None;
            }
        }
        if run_loop_markers {
            self.loop_between_markers();
        }
        if toggle_markers_visibility {
            marker_ui.show = !marker_ui.show;
            marker_ui.clear_marker_context();
            self.status = if marker_ui.show { "markers shown".into() } else { "markers hidden".into() };
            ui.ctx().request_repaint();
        }
        if open_markers_list {
            marker_ui.list_open = true;
        }
        if let Some(id) = pending_marker_rename {
            self.begin_marker_rename(id, &mut marker_ui);
        }
        if let Some((id, tick)) = pending_marker_move {
            self.move_marker(id, tick);
        }
        if let Some(id) = pending_marker_move_to_playhead {
            let tick = self.tick_at_frame(self.playhead_frame);
            let snapped = snap_timeline_tick(
                self.project.time_signature, &self.project.meter_changes,
                grid_now, snap_now, tick,
            );
            self.move_marker(id, snapped);
        }
        if let Some(id) = pending_marker_delete
            && self.delete_marker(id)
        {
            if marker_ui.selected == Some(id) {
                marker_ui.clear_marker_context();
            } else if marker_ui.context_target == Some(id) {
                marker_ui.context_target = None;
            }
        }
        if marker_ui.list_open {
            let mut open = marker_ui.list_open;
            let jumped = marker_list_window(ui.ctx(), &self.project, marker_ui.selected, &mut open);
            marker_ui.list_open = open;
            if let Some(id) = jumped {
                let tick = self.project.markers.iter()
                    .find(|marker| marker.id == id)
                    .map(|marker| marker.at.ticks());
                if let Some(tick) = tick {
                    marker_ui.focus_marker(id);
                    marker_ui.drag = None;
                    marker_ui.pending_jump = None;
                    self.jump_to_marker_tick(tick);
                    if !self.audio_take_active()
                        && let Some(name) = self.project.markers.iter()
                            .find(|marker| marker.id == id)
                            .map(|marker| marker_display_name(marker).to_string())
                    {
                        let readout = marker_readout(tick, self.project.time_signature,
                            &self.project.meter_changes, &self.project.tempo_map, self.sample_rate);
                        self.status = format!("marker {name} · {readout}");
                    }
                    ui.ctx().request_repaint();
                }
            }
        }
        marker_ui.last_lane = marker_ui.show.then_some(marker_lane_rect).flatten();
        if !marker_ui.show {
            marker_ui.focused = None;
        }
        marker_ui.save(ui.ctx());
        if run_insert_time {
            self.insert_time_selection();
        }
        if run_delete_time {
            self.delete_time_selection();
        }
        if self.ruler_gesture.is_some() && ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            if let Some(gesture) = self.ruler_gesture.take() {
                let before = (self.project.arrangement_loop, self.project.punch_range);
                (self.project.arrangement_loop, self.project.punch_range) = gesture.before;
                if before != (self.project.arrangement_loop, self.project.punch_range) {
                    self.note_recording_plan_changed();
                }
            }
            self.loop_drag = None;
            self.punch_drag = None;
            loop_edit = None;
            punch_edit = None;
            loop_finished = false;
            self.refresh_arrangement_schedule();
        }
        if let Some(edit) = tempo_edit {
            self.apply_tempo_lane_edit(edit);
        }
        if let Some(range) = punch_edit
            && self.project.punch_range != range
        {
            self.project.punch_range = range;
            self.dirty = true;
            self.note_recording_plan_changed();
        }
        if let Some(range) = loop_edit {
            self.set_arrangement_loop(range, loop_finished);
        } else if loop_finished {
            self.refresh_arrangement_schedule();
        }
        if let Some(edit) = automation_edit {
            self.apply_automation_edit(edit);
        }
        if let Some((owner, target)) = automation_target {
            self.show_automation_target(ui.ctx(), owner, target);
        }

        if let Some(id) = selected_track {
            self.master_focus = None;
            self.selected_track = Some(id);
            self.selected_tracks.retain(|track| *track == id);
            self.edit_focus = EditFocus::Clips;
        }
        // Moving onto a lane selects that channel, but never while a gesture,
        // take, menu, text field or floating window owns the pointer. The row
        // (not each control) is the target, so crossing its widgets cannot
        // flicker the selection.
        if let Some(pointer) = ui.ctx().input(|input| input.pointer.hover_pos())
            && ui.max_rect().contains(pointer)
            && hover_channel_selection_allowed(self, ui.ctx())
            && ui.ctx().layer_id_at(pointer)
                .is_none_or(|layer| layer.order == egui::Order::Background)
            && let Some((track_id, _, _)) = row_spans
                .iter()
                .find(|(_, top, bottom)| pointer.y >= *top && pointer.y < *bottom)
                .copied()
            && self.selected_track != Some(track_id)
        {
            self.select_hovered_arrangement_track(ui.ctx(), track_id);
            ui.ctx().request_repaint();
        }
        if let Some((track, start, end)) = midi_clip_span_request {
            self.pending_empty_lane_seek = None;
            self.create_midi_clip_span(track, start, end);
        } else if let Some((track, x)) = keyboard_clip_request {
            self.create_midi_clip_from_lane(track, x);
        } else if let Some((track, x)) = midi_clip_request {
            self.pending_empty_lane_seek = None;
            self.create_midi_clip_from_lane(track, x);
        } else if let Some((track, clip, toggle)) = clip_click {
            self.pending_empty_lane_seek = None;
            self.select_arrangement_clip(track, clip, toggle, false);
        } else if let Some((track, clip, keep_group)) = drag_selection {
            self.pending_empty_lane_seek = None;
            self.select_arrangement_clip(track, clip, false, keep_group);
        } else if clicked_empty_lane {
            self.clear_arrangement_selection();
        }
        if let Some(choice) = grid_choice {
            self.apply_grid_choice(choice);
        }
        // A zoom that arrives during a clip drag waits until the drag ends.
        let tempo_dragging = ui.ctx().data(|data| data.get_temp::<EditGestureSnap<ArrangeGrid>>(egui::Id::new(TEMPO_DRAG_FROZEN)).is_some());
        let zoom_result = if self.clip_gesture_snap.is_some()
            || self.ruler_gesture.is_some()
            || tempo_dragging
            || midi_lane_drag_active(ui.ctx())
        {
            if zoom_result.is_some() {
                self.queued_arrange_zoom = zoom_result;
            }
            None
        } else {
            zoom_result.or(self.queued_arrange_zoom.take())
        };
        if let Some((zoom, scroll_x)) = zoom_result
            && (zoom - self.zoom).abs() > f32::EPSILON {
            self.zoom = zoom;
            self.pending_arrange_scroll = Some(scroll_x);
            ui.ctx().request_repaint();
        }
        if let Some((target, item)) = library_drop {
            self.apply_library_drop(target, item);
        }
        if let Some(id) = fold_toggle {
            if !self.folded_arrangement_groups.remove(&id) {
                self.folded_arrangement_groups.insert(id);
            }
            ui.ctx().request_repaint();
        }
        if let Some((id, add)) = header_click {
            self.pending_empty_lane_seek = None;
            self.click_track_header(id, add);
        }
        if let Some(id) = open_channel {
            self.open_channel(id);
        }
        match gesture_done {
            Some(GestureDone::Move(ids, index)) => {
                self.arrange_gesture = None;
                self.finish_track_move(&ids, index);
            }
            Some(GestureDone::Band(tracks, clips)) => {
                self.arrange_gesture = None;
                let add = ui.input(|input| input.modifiers.shift || input.modifiers.command);
                self.finish_band_selection(tracks, clips, add);
            }
            None => {}
        }
        if let Some(id) = header_drag {
            let mut moving = if self.selected_tracks.contains(&id) {
                self.project.tracks.iter().map(|track| track.id)
                    .filter(|track| self.selected_tracks.contains(track)).collect()
            } else {
                self.click_track_header(id, false);
                vec![id]
            };
            moving.dedup();
            self.arrange_gesture = Some(ArrangeGesture::MoveTracks(moving));
        } else if let Some(origin) = band_start
            && self.clip_drag_preview.is_none() && self.clip_resize_drag.is_none() {
            self.arrange_gesture = Some(ArrangeGesture::Band(origin));
        }
        if self.arrange_gesture.is_some()
            && !ui.input(|input| input.pointer.primary_down() || input.pointer.primary_released()) {
            self.arrange_gesture = None; // released outside, or Escape
        }
        if arm_toggle.is_some() && (self.recorder.is_some() || self.midi_take.is_some()) {
            self.status = "stop to change input".into();
        } else if let Some(track) = arm_toggle {
            self.toggle_arm(track);
            let armed = self.project.tracks.iter().find(|t| t.id == track)
                .filter(|t| t.armed).map(|t| t.name.clone());
            self.status = armed.map_or_else(|| "record arm off".into(),
                |name| format!("{name} armed • press rec to record"));
        }
        if let Some((track, choice)) = input_pick {
            self.apply_track_input(track, choice);
        }
        if let Some(track) = monitor_toggle {
            self.toggle_input_monitor(track);
        }
        if let Some((id, additive)) = solo_click {
            if self.session_performance.is_some() && !self.live_pad_routes.is_empty() {
                self.status = "end arrangement recording before changing solo on a routed drum mix".into();
            } else {
                self.project.toggle_track_solo(id, additive);
            }
        }
        // Knob reports feed the automation gesture recorder before the mixer
        // reacts, so a touch can bypass or write into the lane it concerns.
        for (track, target, value) in automation_changes.drain(..) {
            self.automation_knob_change(track, target, value);
        }
        if !changed_tracks.is_empty() { self.volume_changed(changed_tracks[0]); }
        let gesture_done = drop_trim.is_some() || drop_move.is_some();
        if let Some((id, edge, delta)) = drop_trim {
            let frozen = self.current_gesture_snap();
            let raw_ticks = frozen.raw_ticks(delta);
            let tick_delta = if raw_ticks == 0 {
                0
            } else if self.project.meter_changes.is_empty() {
                snapped_tick_delta(raw_ticks, frozen.enabled, frozen.grid.ticks(self.bar_ticks()))
            } else if let Some(clip) = self.project.tracks.iter().flat_map(|t| &t.clips).find(|clip| clip.id == id) {
                let start = clip.start.ticks();
                let anchor = match edge {
                    ClipTrimEdge::Left => start,
                    ClipTrimEdge::Right => start.saturating_add(clip.duration.ticks()),
                };
                snap_timeline_tick(self.project.time_signature, &self.project.meter_changes, frozen.grid, frozen.enabled, anchor.saturating_add(raw_ticks)) - anchor
            } else { raw_ticks };
            self.apply_clip_trim(id, edge, tick_delta);
        }
        if let Some((id, delta)) = drop_move
            && self.arrangement_clip_selected(id)
        {
            self.move_arrangement_selection(self.arrangement_move_delta(delta));
        }
        if gesture_done {
            self.clip_gesture_snap = None;
        }
        if let Some(frame) = seek_to {
            self.seek_to_frame(frame);
            ui.ctx().request_repaint();
        }
        if let Some(action) = track_action { self.apply_track_action(action); }
        if let Some((track, take, start, end)) = take_comp
            && let Err(error) = self.comp_select(track, take, start, end)
        {
            self.error = Some(error);
        }
        if let Some(action) = clip_action { self.apply_clip_action(action); }
        // Resolve an expired click only after this frame's other gestures
        // have had a chance to cancel it. A held press may still become a
        // competing click or drag on a later frame.
        if self.transport_take_active()
            || self.session_performance.is_some()
            || (!clicked_empty_lane && ui.input(|input| input.pointer.primary_released()))
            || egui::Popup::is_any_open(ui.ctx())
            || ui.input(|input| input.pointer.secondary_pressed() || input.pointer.secondary_released())
        {
            self.pending_empty_lane_seek = None;
        }
        if egui::Popup::is_any_open(ui.ctx())
            || ui.input(|input| input.pointer.secondary_pressed() || input.pointer.secondary_released())
        {
            clear_midi_lane_drag_state(ui.ctx());
        }
        if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.pending_empty_lane_seek = None;
            clear_midi_lane_drag_state(ui.ctx());
        }
        if let Some(PendingEmptyLaneSeek { frame, deadline, .. }) = self.pending_empty_lane_seek {
            let (now, primary_down) = ui.input(|input| (input.time, input.pointer.primary_down()));
            if now < deadline {
                ui.ctx().request_repaint_after(Duration::from_secs_f64(deadline - now));
            } else if !primary_down {
                self.seek_to_frame(frame);
                ui.ctx().request_repaint();
            }
        }
    }
}

impl Studio {
    /// Rightmost musical tick the overview and "Zoom to fit" should show.
    fn arrangement_end_tick(&self) -> i64 {
        let mut end = 8 * 4 * PPQ;
        for clip in self.project.tracks.iter().flat_map(|track| &track.clips) {
            end = end.max(clip.start.ticks().saturating_add(clip.duration.ticks()));
        }
        for marker in &self.project.markers {
            end = end.max(marker.at.ticks());
        }
        if let Some(range) = self.project.arrangement_loop {
            end = end.max(range.end.ticks());
        }
        if let Some(range) = self.project.punch_range {
            end = end.max(range.end.ticks());
        }
        if let Some((at, _)) = self.project.tempo_map.changes().next_back() {
            end = end.max(at.ticks());
        }
        end.max(PPQ)
    }

    fn marker_edit_blocked(&mut self) -> bool {
        if self.read_only.is_some() {
            self.error = Some("this project is open read-only".into());
            true
        } else {
            false
        }
    }

    fn add_marker_at_playhead(&mut self) {
        if self.marker_edit_blocked() {
            return;
        }
        let tick = self.tick_at_frame(self.playhead_frame);
        let marker_next = self.project.markers.iter()
            .map(|marker| marker.id)
            .max()
            .map_or(Some(0), |max| max.checked_add(1));
        let Some(marker_next) = marker_next else {
            self.error = Some("no marker ids remain".into());
            return;
        };
        let id = self.next_id.max(marker_next);
        if self.project.markers.iter().any(|marker| marker.id == id) {
            self.error = Some("no marker ids remain".into());
            return;
        }
        self.next_id = id.checked_add(1).unwrap_or(id);
        let color = self
            .project
            .markers
            .last()
            .map_or(daw_core::TimelineColor::Ember, |marker| marker.color.next());
        let name = format!("marker {}", self.project.markers.len() + 1);
        self.project.markers.push(daw_core::Marker {
            id,
            at: MusicalTime::from_ticks(tick),
            name: name.clone(),
            color,
        });
        self.dirty = true;
        self.status = format!(
            "marker {name} added. drag to move; F2 renames; list shows every location."
        );
    }

    fn begin_marker_rename(&mut self, id: u64, marker_ui: &mut MarkerUiState) {
        if self.marker_edit_blocked() {
            return;
        }
        let Some(name) = self.project.markers.iter()
            .find(|marker| marker.id == id)
            .map(|marker| marker.name.clone())
        else {
            return;
        };
        self.marker_rename = Some((id, name));
        marker_ui.focus_marker(id);
        marker_ui.rename_needs_focus = true;
        marker_ui.drag = None;
        marker_ui.list_open = false;
    }

    fn rename_marker(&mut self, id: u64, name: &str) -> bool {
        if self.marker_edit_blocked() {
            return false;
        }
        let name = name.trim();
        if name.is_empty() {
            self.error = Some("marker name can't be empty".into());
            return false;
        }
        let Some(marker) = self.project.markers.iter_mut().find(|marker| marker.id == id) else {
            return false;
        };
        if marker.name == name {
            return false;
        }
        marker.name = name.to_string();
        self.dirty = true;
        self.status = format!("renamed marker to {name}");
        true
    }

    fn move_marker(&mut self, id: u64, tick: i64) -> bool {
        if self.marker_edit_blocked() {
            return false;
        }
        let tick = tick.max(0);
        let name = {
            let Some(marker) = self.project.markers.iter_mut().find(|marker| marker.id == id) else {
                return false;
            };
            if marker.at.ticks() == tick {
                return false;
            }
            marker.at = MusicalTime::from_ticks(tick);
            marker_display_name(marker).to_string()
        };
        self.dirty = true;
        let readout = marker_readout(tick, self.project.time_signature,
            &self.project.meter_changes, &self.project.tempo_map, self.sample_rate);
        self.status = format!("moved marker {name} to {readout}");
        true
    }

    fn delete_marker(&mut self, id: u64) -> bool {
        if self.marker_edit_blocked() {
            return false;
        }
        let Some(index) = self.project.markers.iter().position(|marker| marker.id == id) else {
            return false;
        };
        let removed = self.project.markers.remove(index);
        let name = marker_display_name(&removed).to_string();
        self.dirty = true;
        let readout = marker_readout(removed.at.ticks(), self.project.time_signature,
            &self.project.meter_changes, &self.project.tempo_map, self.sample_rate);
        self.status = format!("removed marker {name} at {readout}. undo restores it.");
        true
    }

    fn jump_to_marker_tick(&mut self, tick: i64) {
        let frame = self.tick_to_frame(tick);
        self.seek_to_frame(frame);
    }

    fn step_marker(&mut self, direction: i64) {
        let tick = self.tick_at_frame(self.playhead_frame);
        let target = if direction < 0 {
            self.project.previous_marker_tick(tick)
        } else {
            self.project.next_marker_tick(tick)
        };
        match target {
            Some(tick) => self.jump_to_marker_tick(tick),
            None => {
                self.status = if direction < 0 {
                    "no marker before the playhead".into()
                } else {
                    "no marker after the playhead".into()
                };
            }
        }
    }

    fn loop_between_markers(&mut self) {
        let tick = self.tick_at_frame(self.playhead_frame);
        let Some((start, end)) = self.project.marker_loop_around(tick) else {
            // A rejected pair must not touch the current transport loop.
            self.error = Some("place the playhead between two markers to loop between them".into());
            return;
        };
        self.set_arrangement_loop(
            Some(daw_core::ArrangementLoop {
                start: MusicalTime::from_ticks(start),
                end: MusicalTime::from_ticks(end),
                enabled: true,
            }),
            true,
        );
        self.status = "looping between the surrounding markers".into();
    }

    fn draw_marker_rename_window(&mut self, ctx: &egui::Context) {
        let Some((id, text)) = self.marker_rename.as_mut() else { return };
        let id = *id;
        let field_id = egui::Id::new("slate_marker_rename_field");
        let mut marker_ui = MarkerUiState::load(ctx);
        let mut confirm = false;
        let mut cancel = false;
        eg_window("rename marker")
            .id(egui::Id::new("slate_marker_rename"))
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label("marker name");
                let mut edit_output = egui::TextEdit::singleline(text)
                    .id(field_id).text_color(EG_BONE).desired_width(260.0).show(ui);
                if edit_output.response.lost_focus()
                    && ui.input(|input| input.key_pressed(egui::Key::Enter))
                {
                    confirm = true;
                }
                ui.horizontal(|ui| {
                    if ui.button("save name")
                        .help("SAVE NAME", "keep this marker name. enter also saves.")
                        .clicked() {
                        confirm = true;
                    }
                    if ui.button("cancel")
                        .help("CANCEL RENAME", "keep the previous name. escape also cancels.")
                        .clicked() {
                        cancel = true;
                    }
                });
                ui.label(egui::RichText::new("enter saves · escape cancels")
                    .font(eg_mono(9.0)).color(EG_ASH));
                if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
                    cancel = true;
                }
                // Keep keyboard ownership in the name field while this window
                // is open so M, comma, period and other shortcuts cannot edit
                // or seek the arrangement behind the text entry.
                if !confirm && !cancel {
                    edit_output.response.request_focus();
                    if marker_ui.rename_needs_focus {
                        let chars = text.chars().count();
                        edit_output.state.cursor.set_char_range(Some(
                            egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                egui::text::CCursor::new(chars),
                            ),
                        ));
                        edit_output.state.store(ui.ctx(), field_id);
                        marker_ui.rename_needs_focus = false;
                    }
                }
            });
        if cancel || confirm {
            marker_ui.rename_closed_frame = Some(ctx.cumulative_frame_nr());
        }
        marker_ui.save(ctx);
        if cancel {
            self.marker_rename = None;
            self.status = "rename canceled".into();
        } else if confirm {
            let name = self.marker_rename.as_ref()
                .map(|(_, name)| name.clone())
                .unwrap_or_default();
            self.marker_rename = None;
            self.rename_marker(id, &name);
        }
    }

    /// Compact horizontal overview: the song extent, the loop bracket and the
    /// visible window. Click or drag it to scroll the Arrangement.
    fn arrangement_overview(&mut self, ui: &mut egui::Ui, end_tick: i64) {
        let width = ui.available_width().max(120.0);
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(width, 12.0), Sense::click_and_drag());
        if !ui.is_rect_visible(rect) {
            return;
        }
        let content_width = (TRACK_HEADER_W + end_tick as f32 / PPQ as f32 * self.zoom).max(1.0);
        let (scroll, visible) = self.arrangement_viewport.unwrap_or((0.0, width));
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, EG_VOID);
        let map = |x: f32| rect.left() + (x / content_width).clamp(0.0, 1.0) * rect.width();
        painter.rect_filled(Rect::from_min_max(
            Pos2::new(map(0.0), rect.center().y - 1.0),
            Pos2::new(map(content_width), rect.center().y + 1.0)),
            0.0, EG_SMOKE);
        if let Some(range) = self.project.arrangement_loop.filter(|range| range.active()) {
            let x0 = TRACK_HEADER_W + range.start.ticks() as f32 / PPQ as f32 * self.zoom;
            let x1 = TRACK_HEADER_W + range.end.ticks() as f32 / PPQ as f32 * self.zoom;
            painter.rect_filled(Rect::from_min_max(
                Pos2::new(map(x0), rect.top() + 2.0), Pos2::new(map(x1), rect.bottom() - 2.0)),
                0.0, EG_AMBER.gamma_multiply(0.25));
        }
        let viewport = Rect::from_min_max(
            Pos2::new(map(scroll), rect.top() + 1.0),
            Pos2::new(map(scroll + visible).max(map(scroll) + 2.0), rect.bottom() - 1.0));
        painter.rect_filled(viewport, 1.0, EG_EMBER.gamma_multiply(0.3));
        painter.rect_stroke(viewport, 1.0, Stroke::new(1.0_f32, EG_EMBER),
            egui::StrokeKind::Inside);
        painter.rect_stroke(rect, 0.0, Stroke::new(1.0_f32, EG_LINE2),
            egui::StrokeKind::Inside);
        if (response.clicked() || response.dragged())
            && let Some(pos) = response.interact_pointer_pos() {
            let fraction = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            self.pending_arrange_scroll = Some(
                (fraction * content_width - visible * 0.5).max(0.0));
        }
        response.on_hover_text("overview · click or drag to scroll the song");
    }

    fn zoom_to_fit_arrangement(&mut self) {
        let width = self
            .arrangement_viewport
            .map_or(900.0, |(_, width)| width)
            .max(TRACK_HEADER_W + 40.0);
        let beats = self.arrangement_end_tick() as f32 / PPQ as f32;
        self.zoom = ((width - TRACK_HEADER_W - 12.0) / beats.max(1.0))
            .clamp(ARRANGE_ZOOM.0, ARRANGE_ZOOM.1);
        self.pending_arrange_scroll = Some(0.0);
        self.status = "zoomed to fit the song".into();
    }

    fn zoom_to_arrangement_selection(&mut self) {
        let mut range: Option<(i64, i64)> = None;
        for (_, clip) in self.selected_arrangement_clips() {
            let start = clip.start.ticks();
            let end = start.saturating_add(clip.duration.ticks());
            range = Some(range.map_or((start, end), |(lo, hi)| (lo.min(start), hi.max(end))));
        }
        let Some((start, end)) = range else {
            self.status = "select clips to zoom to them".into();
            return;
        };
        let width = self
            .arrangement_viewport
            .map_or(900.0, |(_, width)| width)
            .max(TRACK_HEADER_W + 40.0);
        let beats = (end.saturating_sub(start)) as f32 / PPQ as f32;
        self.zoom = ((width - TRACK_HEADER_W - 24.0) / beats.max(0.25))
            .clamp(ARRANGE_ZOOM.0, ARRANGE_ZOOM.1);
        let start_px = start as f32 / PPQ as f32 * self.zoom;
        self.pending_arrange_scroll = Some((start_px - 8.0).max(0.0));
        self.status = "zoomed to the selected clips".into();
    }
}

#[cfg(test)]
mod track_lane_context_tests {
    use super::*;

    fn top_bar_frame(ctx: &egui::Context, studio: &mut Studio, events: Vec<egui::Event>) {
        let _ = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 900.0))),
            events,
            ..Default::default()
        }, |ctx| studio.studio_transport(ctx));
    }

    #[test]
    fn clock_and_position_fit_at_each_transport_width() {
        for width in [980.0, 1280.0, 1459.0, 1460.0, 1499.0, 1500.0, 1639.0, 1640.0, 1920.0] {
            let metrics = TopBarMetrics::for_width(width);
            let lcd = Rect::from_min_size(Pos2::ZERO, Vec2::new(metrics.position_lcd, metrics.position_lcd_height));
            let [position_column, time_column] = TopBarMetrics::readout_columns(lcd);
            let clock_pitch = metrics.readouts(lcd, "001.1.1", "00:00.00")[1].1;
            for (position, clock) in [
                ("001.1.1", "00:00.00"),
                ("030.4.4", "00:59.99"),
                ("031.1.1", "01:00.00"),
                ("3000.16.4", "99:59.99"),
                ("3001.1.1", "100:00.00"),
                ("1024.16.4", "125:59.99"),
                ("-04", "125:59.99"),
                ("18446744073709551615.16.4", "6405119470038:02.32"),
            ] {
                let [(p, pp), (c, cp)] = metrics.readouts(lcd, position, clock);
                let dots = |origin, text, pitch| Rect::from_min_size(origin,
                    Vec2::new(eg_dot_matrix_width(text, pitch), 7.0 * pitch));
                let bars = dots(p, position, pp);
                let elapsed = dots(c, clock, cp);
                assert!(lcd.shrink(2.0).contains_rect(bars) && lcd.shrink(2.0).contains_rect(elapsed));
                assert!(bars.right() + 5.0 < elapsed.left());
                assert!((bars.center().x - position_column.center().x).abs() < 0.001);
                assert!((elapsed.center().x - time_column.center().x).abs() < 0.001);
                assert!((bars.bottom() - elapsed.bottom()).abs() < 0.001);
                if clock.len() <= 9 {
                    assert_eq!(cp, clock_pitch, "{width}: {position} / {clock}");
                }
            }
        }
    }

    #[test]
    fn session_playback_keeps_output_clear_of_grid_controls() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Session;
        studio.playback_view = View::Session;
        studio.playing = true;
        studio.dirty = true;
        studio.project.name = "Long MiXeD project name for the Session toolbar".into();
        studio.project.tracks = vec![Track::new(73, "Keys", TrackKind::Midi)];
        studio.selected_track = Some(73);
        for width in [1280.0, 1499.0, 1500.0, 1526.0, 1540.0, 1920.0] {
            let input = || egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 800.0))),
                ..Default::default()
            };
            // TopBottomPanel learns the toolbar height on the first frame.
            let _ = ctx.run(input(), |ctx| studio.studio_transport(ctx));
            let output = ctx.run(input(), |ctx| studio.studio_transport(ctx));
            let labels: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) =>
                    Some((text.galley.text(), text.visual_bounding_rect())),
                _ => None,
            }).collect();
            let label = |name| labels.iter().find(|(text, _)| text.trim() == name)
                .unwrap_or_else(|| panic!("{width}: missing {name}: {labels:?}")).1;
            let adapt = label("ADAPT");
            let output = label("OUTPUT");
            assert!(adapt.right() + EG_GRID < output.left(),
                "{width}: ADAPT {adapt:?} runs into OUTPUT {output:?}");
            if width <= 1500.0 {
                assert!(label("back to arrangement").bottom() < adapt.top());
            }
        }
    }

    #[test]
    fn overdub_key_toggles_for_the_selected_midi_track() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks = vec![Track::new(73, "Keys", TrackKind::Midi)];
        studio.selected_track = Some(73);
        top_bar_frame(&ctx, &mut studio, vec![]);
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 900.0))),
            ..Default::default()
        }, |ctx| studio.studio_transport(ctx));
        let key = output.shapes.iter().find_map(|s| match &s.shape {
            egui::epaint::Shape::Text(t) if t.galley.text() == "OVR" => Some(t.visual_bounding_rect().center()),
            _ => None,
        }).expect("OVR must be visible on a MIDI track");
        assert!(!studio.midi_overdub);
        top_bar_click(&ctx, &mut studio, key);
        assert!(studio.midi_overdub);
        top_bar_click(&ctx, &mut studio, key);
        assert!(!studio.midi_overdub);
    }

    #[test]
    fn count_in_cycles_four_states_and_punch_creates_its_own_bracket() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        let run = |studio: &mut Studio, events: Vec<egui::Event>| ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 900.0))),
            events,
            ..Default::default()
        }, |ctx| studio.studio_transport(ctx));
        let click = |studio: &mut Studio, at: Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
            };
            run(studio, vec![egui::Event::PointerMoved(at), button(true)]);
            run(studio, vec![button(false)]);
            // A key paints its label before its click handler runs, so one
            // more frame shows the new state.
            run(studio, vec![])
        };
        let center = |output: &egui::FullOutput, find: &dyn Fn(&str) -> bool| output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if find(text.galley.text()) => Some(text.visual_bounding_rect().center()),
            _ => None,
        }).unwrap_or_else(|| panic!("no label matched. labels: {:?}", output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        }).collect::<Vec<_>>()));
        let count = |output: &egui::FullOutput| center(output, &|label| label.starts_with("COUNT"));
        let first = run(&mut studio, vec![]);
        // The count key always spells COUNT in full: no abbreviation.
        let count_label = |output: &egui::FullOutput| output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text().starts_with("COUNT") => Some(text.galley.text().to_owned()),
            _ => None,
        }).unwrap();
        assert_eq!(count_label(&first), "COUNT");
        assert!(!first.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::epaint::Shape::Text(text) if text.galley.text().starts_with("CNT"))));
        let mut output = first;
        for bars in [1, 2, 4, 0] {
            output = click(&mut studio, count(&output));
            assert_eq!(studio.project.count_in_bars, bars);
            let expected = if bars == 0 { "COUNT".to_owned() } else { format!("COUNT {bars}") };
            assert_eq!(count_label(&output), expected);
        }
        let punch = center(&output, &|label| label == "PUNCH");
        let punch_output = click(&mut studio, punch);
        let range = studio.project.punch_range.unwrap();
        assert!(range.active());
        assert_eq!(range.end.ticks() - range.start.ticks(), studio.bar_ticks());
        assert!(studio.project.arrangement_loop.is_none());
        assert!(punch_output.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::epaint::Shape::Text(text) if text.galley.text() == "PUNCH")));
        click(&mut studio, punch);
        assert!(!studio.project.punch_range.unwrap().enabled);
    }

    #[test]
    fn count_and_auto_are_adjacent_with_full_labels_at_every_width() {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        for width in [980.0_f32, 1280.0, 1459.0, 1460.0, 1499.0, 1500.0, 1639.0, 1640.0, 1920.0] {
            let mut studio = Studio::with_sample_rate(48_000);
            studio.project.count_in_bars = 4;
            let input = || egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
                ..Default::default()
            };
            // TopBottomPanel learns the toolbar height on the first frame.
            let _ = ctx.run(input(), |ctx| studio.studio_transport(ctx));
            let output = ctx.run(input(), |ctx| studio.studio_transport(ctx));
            let labels: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some((text.galley.text().to_owned(), text.visual_bounding_rect())),
                _ => None,
            }).collect();
            let label = |name: &str| labels.iter().find(|(text, _)| text == name)
                .unwrap_or_else(|| panic!("{width}: missing {name}: {labels:?}")).1;
            let count = label("COUNT 4");
            let auto = label("AUTO");
            let metrics = TopBarMetrics::for_width(width);
            // The full label sits inside its key, clear of the LED corner,
            // and AUTO starts after it on the same row.
            assert!(count.width() + 12.0 <= metrics.count_key,
                "{width}: COUNT 4 {count:?} does not fit a {} px key", metrics.count_key);
            assert!(count.right() < auto.left(), "{width}: COUNT runs into AUTO");
            assert!((count.center().y - auto.center().y).abs() < 0.5, "{width}: AUTO is not beside COUNT");
            let punch = label("PUNCH");
            let click = label("CLICK");
            assert!(punch.top() > count.bottom(), "{width}: PUNCH is not below COUNT");
            assert!((punch.center().y - click.center().y).abs() < 0.5, "{width}: PUNCH and CLICK rows differ");
            assert!(punch.right() < click.left(), "{width}: PUNCH runs into CLICK");
            // Session keeps the Loop key on the same row, after AUTO.
            studio.view = View::Session;
            let _ = ctx.run(input(), |ctx| studio.studio_transport(ctx));
            let session = ctx.run(input(), |ctx| studio.studio_transport(ctx));
            let names: Vec<_> = session.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some((text.galley.text().to_owned(), text.visual_bounding_rect())),
                _ => None,
            }).collect();
            let find = |name: &str| names.iter().find(|(text, _)| text == name)
                .unwrap_or_else(|| panic!("{width}: Session missing {name}: {names:?}")).1;
            let (session_count, session_auto, session_loop) = (find("COUNT 4"), find("AUTO"), find("⟲"));
            assert!(session_count.right() < session_auto.left()
                && session_auto.right() < session_loop.left(),
                "{width}: Session COUNT/AUTO/Loop overlap");
            // The loop glyph uses the interface face, so compare the rows by
            // vertical overlap rather than an identical text-box center.
            assert!(session_count.top() < session_loop.bottom() && session_loop.top() < session_count.bottom(),
                "{width}: Session Loop left the COUNT row: count {session_count:?} loop {session_loop:?}");
        }
    }

    #[test]
    fn toolbar_neighbours_keep_their_hit_regions() {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = Studio::with_sample_rate(48_000);
        let run = |studio: &mut Studio, events: Vec<egui::Event>| ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 900.0))),
            events,
            ..Default::default()
        }, |ctx| studio.studio_transport(ctx));
        let click = |studio: &mut Studio, at: Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
            };
            run(studio, vec![egui::Event::PointerMoved(at), button(true)]);
            run(studio, vec![button(false)]);
            run(studio, vec![])
        };
        let center = |output: &egui::FullOutput, name: &str| output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == name => Some(text.visual_bounding_rect().center()),
            _ => None,
        }).unwrap_or_else(|| panic!("missing {name}"));
        // The first frame only sizes the toolbar panel.
        let _ = run(&mut studio, vec![]);
        let output = run(&mut studio, vec![]);
        // Transport keys keep their own hit regions to the left of COUNT.
        let play = center(&output, "▶");
        let stop = center(&output, "■");
        let count = center(&output, "COUNT");
        assert!(stop.x < play.x && play.x < count.x);
        assert!((play.y - stop.y).abs() < 0.5);
        // Metronome and automation keys still toggle.
        let metronome = studio.project.metronome_enabled;
        let output = click(&mut studio, center(&output, "CLICK"));
        assert_ne!(studio.project.metronome_enabled, metronome);
        let armed = studio.automation_armed;
        let _ = click(&mut studio, center(&output, "AUTO"));
        assert_ne!(studio.automation_armed, armed);
        // The Session Loop key still sets and clears the bracket.
        studio.view = View::Session;
        let _ = run(&mut studio, vec![]);
        let output = run(&mut studio, vec![]);
        let output = click(&mut studio, center(&output, "⟲"));
        assert!(studio.project.arrangement_loop.is_some_and(|range| range.active()));
        let _ = click(&mut studio, center(&output, "⟲"));
        assert!(!studio.project.arrangement_loop.unwrap().active());
    }

    #[test]
    fn count_stays_full_at_high_dpi_and_auto_works_while_recording() {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.count_in_bars = 4;
        ctx.set_pixels_per_point(2.0);
        let run = |studio: &mut Studio, events: Vec<egui::Event>| ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(980.0, 900.0))),
            events,
            ..Default::default()
        }, |ctx| studio.studio_transport(ctx));
        let click = |studio: &mut Studio, at: Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
            };
            run(studio, vec![egui::Event::PointerMoved(at), button(true)]);
            run(studio, vec![button(false)]);
            // A key paints its label before its click handler runs, so one
            // more frame shows the new state.
            run(studio, vec![])
        };
        let _ = run(&mut studio, vec![]);
        let output = run(&mut studio, vec![]);
        let labels: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some((text.galley.text().to_owned(), text.visual_bounding_rect())),
            _ => None,
        }).collect();
        let label = |name: &str| labels.iter().find(|(text, _)| text == name)
            .unwrap_or_else(|| panic!("2x: missing {name}: {labels:?}")).1;
        let count = label("COUNT 4");
        assert!(count.width() + 12.0 <= TopBarMetrics::for_width(980.0).count_key);
        // While a take records COUNT is disabled but AUTO stays usable.
        studio.midi_take = Some(MidiTake::new(1, 0, 48_000, daw_core::TempoMap::default()));
        studio.automation_armed = false;
        let output = run(&mut studio, vec![]);
        let find = |output: &egui::FullOutput, find: &dyn Fn(&str) -> bool| output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if find(text.galley.text()) => Some(text.visual_bounding_rect().center()),
            _ => None,
        });
        let auto = find(&output, &|label| label == "AUTO").expect("AUTO stays visible during a take");
        let count_before = studio.project.count_in_bars;
        click(&mut studio, auto);
        assert!(studio.automation_armed, "AUTO is still actionable during a take");
        let output = run(&mut studio, vec![]);
        let count = find(&output, &|label| label.starts_with("COUNT")).unwrap();
        click(&mut studio, count);
        assert_eq!(studio.project.count_in_bars, count_before, "COUNT is disabled during a take");
    }

    #[test]
    fn midi_capture_button_inserts_an_editable_clip() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tracks = vec![Track::new(73, "Keys", TrackKind::Midi)];
        studio.selected_track = Some(73);
        studio.sync_live_midi();
        let mut router = LiveMidiRouter::new(studio.midi_live.clone());
        let time = live_clock_ns();
        router.route(MidiInputEvent::NoteOn { channel: 0, note: 69, velocity: 100 }, time);
        router.route(MidiInputEvent::NoteOff { channel: 0, note: 69 }, time);
        top_bar_frame(&ctx, &mut studio, vec![]);
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 900.0))),
            ..Default::default()
        }, |ctx| studio.studio_transport(ctx));
        let key = output.shapes.iter().find_map(|s| match &s.shape {
            egui::epaint::Shape::Text(t) if t.galley.text() == "CAPTURE" => Some(t.visual_bounding_rect().center()),
            _ => None,
        }).expect("Capture must be visible on a MIDI track");
        top_bar_click(&ctx, &mut studio, key);
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
    }

    fn top_bar_click(ctx: &egui::Context, studio: &mut Studio, at: Pos2) {
        let button = |pressed| egui::Event::PointerButton {
            pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        };
        top_bar_frame(ctx, studio, vec![egui::Event::PointerMoved(at), button(true)]);
        top_bar_frame(ctx, studio, vec![button(false)]);
    }

    #[test]
    fn top_bar_keeps_settings_without_a_help_button() {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = Studio::with_sample_rate(44_100);
        top_bar_frame(&ctx, &mut studio, vec![]);
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 900.0))),
            ..Default::default()
        }, |ctx| studio.studio_transport(ctx));
        let labels: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        }).collect();
        for key in ["FILE", "EDIT", "VIEW", "PLUGINS", "SETTINGS", "+ AUDIO", "+ MIDI", "+ GROUP"] {
            assert!(labels.contains(&key), "{key} missing: {labels:?}");
        }
        assert!(!labels.iter().any(|label| label.eq_ignore_ascii_case("Help")));
    }

    #[test]
    fn arrangement_header_places_the_only_loop_after_fit_and_follow() {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = Studio::with_sample_rate(44_100);
        let frame = |studio: &mut Studio, events| ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            events,
            ..Default::default()
        }, |ctx| {
            studio.studio_transport(ctx);
            egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
        });
        frame(&mut studio, vec![]);
        let output = frame(&mut studio, vec![]);
        let labels = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some((text.galley.text(), text.visual_bounding_rect().center())),
            _ => None,
        }).collect::<Vec<_>>();
        let positions = |name| labels.iter().filter_map(|(label, center)| (*label == name).then_some(*center))
            .collect::<Vec<_>>();
        assert_eq!(positions("ZOOM").len(), 1);
        assert!(positions("SNAP").len() <= 1);
        assert!(positions("⟲").is_empty());
        assert!(positions("CLICK RULER OR LANE TO SEEK").is_empty());
        let [loop_key]: [Pos2; 1] = positions("LOOP").try_into().expect("one Arrangement Loop key");
        let follow = positions("FOLLOW")[0];
        assert!(positions("FIT")[0].x < follow.x && follow.x < loop_key.x);
        assert!((follow.y - loop_key.y).abs() < 1.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: loop_key, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        };
        frame(&mut studio, vec![egui::Event::PointerMoved(loop_key), button(true)]);
        frame(&mut studio, vec![button(false)]);
        let before = studio.project.arrangement_loop.expect("the pointer creates the bracket");
        assert!(before.active());
        let _ = ctx.run(egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::L, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        }, |ctx| studio.editor_shortcuts(ctx));
        let after = studio.project.arrangement_loop.expect("L preserves the bracket");
        assert!(!after.enabled);
        assert_eq!((after.start, after.end), (before.start, before.end));
        studio.view = View::Session;
        let session = ctx.run(egui::RawInput::default(), |ctx| studio.studio_transport(ctx));
        assert!(session.shapes.iter().any(|shape| matches!(
            &shape.shape, egui::epaint::Shape::Text(text) if text.galley.text() == "⟲"
        )), "the Session transport keeps the Loop key");
    }

    #[test]
    fn time_signature_controls_change_numerator_and_denominator_independently() {
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut studio = Studio::new(&creation, None);
        let nothing = EditorSelection::default();
        studio.history.observe(&mut studio.project, nothing.clone(), false);
        top_bar_frame(&ctx, &mut studio, vec![]);
        let lcd = |row: &str| ctx.read_response(egui::Id::new(("time_signature_lcd", row))).unwrap().rect;
        let (beats, value) = (lcd("beats_per_bar"), lcd("beat_value"));
        assert!(beats.bottom() <= value.top(), "BEATS/BAR sits above BEAT VALUE");
        // Up key of the BEATS/BAR row: 4/4 -> 5/4, beat value untouched.
        let up = |lcd: Rect| Pos2::new(lcd.right() + 3.0 + 16.0 + 2.0 + 8.0, lcd.center().y);
        let down = |lcd: Rect| Pos2::new(lcd.right() + 3.0 + 8.0, lcd.center().y);
        top_bar_click(&ctx, &mut studio, up(beats));
        assert_eq!(studio.project.time_signature, TimeSignature::new(5, 4).unwrap());
        studio.history.observe(&mut studio.project, nothing.clone(), false);
        // Drag up on the BEAT VALUE readout by two steps: 1/4 -> 1/16.
        let press = |pressed| egui::Event::PointerButton {
            pos: value.center(), button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        };
        top_bar_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(value.center()), press(true)]);
        for step in 1..=4 {
            top_bar_frame(&ctx, &mut studio,
                vec![egui::Event::PointerMoved(value.center() - Vec2::new(0.0, 8.5 * step as f32))]);
        }
        top_bar_frame(&ctx, &mut studio, vec![press(false)]);
        assert_eq!(studio.project.time_signature, TimeSignature::new(5, 16).unwrap());
        studio.history.observe(&mut studio.project, nothing.clone(), false);
        // Down key of BEAT VALUE: 1/16 -> 1/8; numerator stays 5.
        top_bar_click(&ctx, &mut studio, down(value));
        assert_eq!(studio.project.time_signature, TimeSignature::new(5, 8).unwrap());
        studio.history.observe(&mut studio.project, nothing.clone(), false);
        // Each change is one undo step.
        studio.history.undo(&mut studio.project, nothing.clone());
        assert_eq!(studio.project.time_signature, TimeSignature::new(5, 16).unwrap());
        studio.history.undo(&mut studio.project, nothing.clone());
        assert_eq!(studio.project.time_signature, TimeSignature::new(5, 4).unwrap());
        studio.history.undo(&mut studio.project, nothing);
        assert_eq!(studio.project.time_signature, TimeSignature::new(4, 4).unwrap());
        // Ranges: 1..=16 beats, beat values from the list.
        assert_eq!(step_beats_per_bar(16, 1), 16);
        assert_eq!(step_beats_per_bar(1, -1), 1);
        assert_eq!(step_beats_per_bar(20, 1), 20, "an imported 20/8 never jumps down on up");
        assert_eq!(step_beats_per_bar(20, -1), 19);
        assert_eq!(step_beat_value(16, 1), 16);
        assert_eq!(step_beat_value(1, -1), 1);
        assert_eq!(step_beat_value(4, 1), 8);
        assert_eq!(step_beat_value(32, -1), 16);
        assert_eq!(step_beat_value(32, 1), 32);
    }

    #[test]
    fn tempo_lcd_shows_only_the_bpm() {
        // The tempo LCD no longer carries the meter: it shows only BPM.
        let metrics = TopBarMetrics::for_width(1540.0);
        let bpm = eg_dot_matrix_width("120.0", metrics.tempo_pitch) + 10.0;
        assert!(metrics.tempo_lcd >= bpm && metrics.tempo_lcd < bpm + 16.0, "{metrics:?}");
        let compact = TopBarMetrics::for_width(1280.0);
        assert!(compact.tempo_lcd >= eg_dot_matrix_width("120.0", compact.tempo_pitch) + 10.0);
    }

    #[test]
    fn arrangement_shows_the_selected_tracks_input_failure_with_devices_closed() {
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut studio = Studio::with_sample_rate(44_100);
        studio.project.tracks.clear();
        studio.add_audio_track();
        studio.add_audio_track();
        studio.capture_devices = Some((Instant::now(), Err("pulseaudio unavailable".to_owned())));
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 480.0))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
        });
        let labels = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(&text.galley),
            _ => None,
        }).collect::<Vec<_>>();
        assert!(!studio.show_devices);
        assert!(labels.iter().any(|label| label.text() == "input unavailable"));
        assert!(labels.iter().any(|label| label.text() == "select track to meter"));
        // Maturity 6: each audio header shows its input drop-down (Auto here)
        // instead of an IN button that opened the Devices window.
        assert_eq!(labels.iter().filter(|label| label.text() == "AUTO" && label.rows.len() == 1).count(), 2);
    }

    #[test]
    fn arrangement_shift_click_and_drag_outside_moves_selection_without_seeking() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(44_100);
        // A real clock keeps separate clicks from reading as one double
        // click (egui counts clicks under 300 ms apart as a double click).
        let frame_time = std::cell::Cell::new(0.0_f64);
        let render = |studio: &mut Studio, events, modifiers| {
            frame_time.set(frame_time.get() + 0.5);
            let _ = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
                time: Some(frame_time.get()),
                modifiers,
                events,
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    studio.studio_arrangement(ui);
                });
            });
        };
        render(&mut studio, vec![], egui::Modifiers::NONE);
        let position = |id| {
            ctx.read_response(egui::Id::new(("slate-clip", id)))
                .unwrap().rect.center()
        };
        let click = |pos, pressed, modifiers| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers,
        };
        let other = position(4_u64);
        let shift = egui::Modifiers::SHIFT;
        render(&mut studio, vec![egui::Event::PointerMoved(other)], shift);
        render(&mut studio, vec![click(other, true, shift)], shift);
        render(&mut studio, vec![click(other, false, shift)], shift);
        assert_eq!(studio.editor_selection().clips, vec![2, 4]);
        assert_eq!(studio.playhead_frame, 0);

        let first = position(2_u64);
        let plain = egui::Modifiers::NONE;
        render(&mut studio, vec![egui::Event::PointerMoved(first)], plain);
        render(&mut studio, vec![click(first, true, plain)], plain);
        let outside = Pos2::new(first.x + 2.0 * studio.zoom, 550.0);
        render(&mut studio, vec![egui::Event::PointerMoved(outside)], plain);
        render(&mut studio, vec![click(outside, false, plain)], plain);
        assert_eq!(studio.project.tracks[0].clips[0].start.ticks(), 2 * PPQ);
        assert_eq!(studio.project.tracks[1].clips[0].start.ticks(), 2 * PPQ);
        assert_eq!(studio.project.tracks[2].clips[0].start.ticks(), 0);
        assert_eq!(studio.playhead_frame, 0);

        let empty = Pos2::new(first.x + 8.0 * studio.zoom, first.y);
        render(&mut studio, vec![egui::Event::PointerMoved(empty)], plain);
        render(&mut studio, vec![click(empty, true, plain)], plain);
        render(&mut studio, vec![click(empty, false, plain)], plain);
        // Empty MIDI lanes wait through egui's double-click window before
        // committing their single-click seek.
        render(&mut studio, vec![], plain);
        assert!(studio.selected_clip.is_none());
        assert!(studio.playhead_frame > 0);
    }

    fn arrangement_frame(ctx: &egui::Context, studio: &mut Studio, events: Vec<egui::Event>, modifiers: egui::Modifiers) {
        let _ = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
            events, modifiers, ..Default::default()
        }, |ctx| { egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui)); });
    }

    fn pointer_button(pos: Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers }
    }

    /// Brief 210: dragging across a take lane comps exactly that range as
    /// one undo step; clicking a take's header comps the whole take.
    #[test]
    fn dragging_across_a_take_lane_comps_that_range_in_one_undo_step() {
        let dir = std::env::temp_dir().join(format!("rusty-take-drag-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Comp drag", Tempo::from_bpm(120.0).unwrap());
        studio.view = View::Arrangement;
        studio.zoom = 80.0;
        studio.snap = false;
        let mut track = Track::new(1, "Vox", TrackKind::Audio);
        for take in 1..=3_u64 {
            let path = dir.join(format!("take{take}.wav"));
            write_export_wav(&path, 48_000, None, DitherMode::Truncation,
                std::iter::once(Ok(vec![0.1 * take as f32; 2 * 96_000]))).unwrap();
            track.take_lanes.push(daw_core::TakeLane {
                id: 10 + take,
                take: Clip {
                    id: 20 + take, start: MusicalTime::ZERO, duration: MusicalTime::from_ticks(4 * PPQ),
                    kind: ClipKind::Audio(AudioClip::new(path)),
                    scale_override: None, envelopes: Vec::new(), session_capture: None, take_id: None, groove: None, color: None,
                },
                partial: false,
            });
        }
        studio.project.tracks = vec![track];
        studio.next_id = 100;
        let ctx = eg_test_context();
        let plain = egui::Modifiers::NONE;
        for _ in 0..2 { arrangement_frame(&ctx, &mut studio, vec![], plain); }
        // Commit the test's own setup edits before counting.
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        let undo_before = studio.history.undo_len();

        let lane = ctx.read_response(egui::Id::new(("take_lane", 1_u64, 11_u64))).unwrap().rect;
        let start = Pos2::new(lane.left() + studio.zoom, lane.center().y);
        let end = Pos2::new(lane.left() + 2.0 * studio.zoom, lane.center().y);
        arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(start), pointer_button(start, true, plain)], plain);
        arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(end)], plain);
        arrangement_frame(&ctx, &mut studio, vec![pointer_button(end, false, plain)], plain);
        assert!(studio.error.is_none(), "{:?}", studio.error);
        let comp: Vec<_> = studio.project.tracks[0].clips.iter()
            .map(|clip| (clip.start.ticks(), clip.duration.ticks(), clip.take_id)).collect();
        assert_eq!(comp, [(PPQ, PPQ, Some(11))]);
        assert_eq!(studio.history.undo_len(), undo_before + 1);

        let head = ctx.read_response(egui::Id::new(("take_lane_head", 1_u64, 13_u64))).unwrap().rect;
        arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(head.center()), pointer_button(head.center(), true, plain)], plain);
        arrangement_frame(&ctx, &mut studio, vec![pointer_button(head.center(), false, plain)], plain);
        let comp: Vec<_> = studio.project.tracks[0].clips.iter().map(|clip| clip.take_id).collect();
        assert_eq!(comp, [Some(13)], "the whole take replaces the comp");
        assert_eq!(studio.history.undo_len(), undo_before + 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn transport_ranges_and_arrow_seeks_follow_the_active_meter() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.meter_changes = vec![(1, TimeSignature::new(7, 8).unwrap())];
        studio.project.arrangement_loop = None;
        studio.playhead_frame = studio.tick_to_frame(7200);
        studio.toggle_arrangement_loop();
        let range = studio.project.arrangement_loop.unwrap();
        assert_eq!((range.start.ticks(), range.end.ticks()), (7200, 20640));
        assert_eq!(studio.loop_label(), "03 → 07");
        let punch = studio.playhead_bar_range(1);
        assert_eq!((punch.start.ticks(), punch.end.ticks()), (7200, 10560));
        assert_eq!(studio.playhead_step_tick(1, false), 10560);
        assert_eq!(studio.playhead_step_tick(-1, false), 3840);
        assert_eq!(studio.playhead_step_tick(1, true), 7680);
    }

    #[test]
    fn short_loop_and_punch_drags_span_one_actual_bar_with_bar_snap() {
        let plain = egui::Modifiers::NONE;
        for (zone, punch) in [("arrangement_loop_zone", false), ("arrangement_punch_zone", true)] {
            let ctx = eg_test_context();
            let mut studio = Studio::with_sample_rate(48_000);
            studio.zoom = 80.0;
            studio.grid = ArrangeGrid::Bar;
            studio.snap = true;
            studio.project.meter_changes = vec![(1, TimeSignature::new(7, 8).unwrap())];
            studio.project.arrangement_loop = None;
            studio.project.punch_range = None;
            for _ in 0..2 { arrangement_frame(&ctx, &mut studio, vec![], plain); }
            let zone = ctx.read_response(egui::Id::new(zone)).unwrap().rect;
            let start = Pos2::new(zone.left() + 4.0 * studio.zoom, zone.center().y);
            let end = start + Vec2::new(12.0, 0.0);
            arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(start), pointer_button(start, true, plain)], plain);
            arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(end)], plain);
            arrangement_frame(&ctx, &mut studio, vec![pointer_button(end, false, plain)], plain);
            let range = if punch { studio.project.punch_range } else { studio.project.arrangement_loop }.unwrap();
            assert_eq!(range.start.ticks(), 4 * PPQ);
            assert_eq!(range.end.ticks(), 4 * PPQ + 7 * PPQ / 2);
        }
    }

    #[test]
    fn tempo_lane_and_transport_share_the_opening_meter() {
        let mut studio = Studio::with_sample_rate(48_000);
        let seven_eight = TimeSignature::new(7, 8).unwrap();
        let later_meter = TimeSignature::new(5, 4).unwrap();
        studio.apply_tempo_lane_edit(TempoLaneEdit::Meter(3, later_meter));
        studio.apply_tempo_lane_edit(TempoLaneEdit::Meter(0, seven_eight));
        assert_eq!(studio.project.time_signature, seven_eight);
        assert_eq!(studio.project.meter_changes, vec![(3, later_meter)]);
        assert_eq!(studio.bar_ticks(), 7 * PPQ / 2);

        studio.project.meter_changes.insert(0, (0, TimeSignature::default()));
        assert_eq!(studio.opening_time_signature(), TimeSignature::default());
        assert!(studio.set_time_signature(7, 8));
        assert_eq!(studio.project.meter_changes, vec![(3, later_meter)]);
        assert_eq!(studio.opening_time_signature(), seven_eight);
    }

    #[test]
    fn tempo_lane_context_menu_can_author_seven_eight_at_bar_two() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.zoom = 80.0;
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("show_arrangement_tempo"), true));
        let plain = egui::Modifiers::NONE;
        for _ in 0..2 { arrangement_frame(&ctx, &mut studio, vec![], plain); }
        let lane = ctx.read_response(egui::Id::new("arrangement_tempo_lane")).unwrap().rect;
        let point = Pos2::new(lane.left() + 4.5 * studio.zoom, lane.bottom() - 10.0);
        for pressed in [true, false] {
            let click = egui::Event::PointerButton { pos: point, button: egui::PointerButton::Secondary, pressed, modifiers: plain };
            arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(point), click], plain);
        }
        let label_pos = |studio: &mut Studio, label: &str| {
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui));
            });
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text().starts_with(label) => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            }).unwrap_or_else(|| panic!("missing menu label {label}"))
        };
        let click_label = |studio: &mut Studio, label| {
            let pos = label_pos(studio, label);
            for pressed in [true, false] {
                arrangement_frame(&ctx, studio, vec![egui::Event::PointerMoved(pos), pointer_button(pos, pressed, plain)], plain);
            }
        };
        label_pos(&mut studio, "time signature at bar 2");
        click_label(&mut studio, "beats");
        arrangement_frame(&ctx, &mut studio, vec![egui::Event::Text("7".into())], plain);
        let enter = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: plain };
        arrangement_frame(&ctx, &mut studio, vec![enter], plain);
        click_label(&mut studio, "1/8");
        click_label(&mut studio, "apply");
        assert_eq!(studio.project.meter_changes, vec![(1, TimeSignature::new(7, 8).unwrap())]);
    }

    #[test]
    fn double_click_tempo_point_accepts_typed_bpm() {
        for bpm in [50.0_f64, 137.5, 220.0, 240.0] {
            let ctx = eg_test_context();
            let mut studio = Studio::with_sample_rate(48_000);
            studio.zoom = 80.0;
            let at = MusicalTime::from_ticks(PPQ);
            studio.project.tempo_map.insert(at, Tempo::from_bpm(120.0).unwrap()).unwrap();
            ctx.data_mut(|data| data.insert_temp(egui::Id::new("show_arrangement_tempo"), true));
            let plain = egui::Modifiers::NONE;
            for _ in 0..2 { arrangement_frame(&ctx, &mut studio, vec![], plain); }
            let point_id = egui::Id::new(("arrangement_tempo_point", at.ticks()));
            let point = ctx.read_response(point_id).unwrap().rect.center();
            for pressed in [true, false, true, false] {
                arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(point), pointer_button(point, pressed, plain)], plain);
            }
            for _ in 0..2 { arrangement_frame(&ctx, &mut studio, vec![], plain); }
            let editor = point_id.with("value");
            let field = ctx.read_response(editor).unwrap().rect.center();
            for pressed in [true, false] {
                arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(field), pointer_button(field, pressed, plain)], plain);
            }
            assert!(egui::Popup::is_id_open(&ctx, editor));
            arrangement_frame(&ctx, &mut studio, vec![egui::Event::Text(bpm.to_string())], plain);
            let enter = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: plain };
            arrangement_frame(&ctx, &mut studio, vec![enter], plain);
            assert_eq!(studio.project.tempo_map.tempo_at(at).unwrap().bpm(), bpm);
        }
    }

    #[test]
    fn tempo_lane_pointer_adds_and_moves_a_point_without_losing_its_ramp() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.zoom = 80.0;
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("show_arrangement_tempo"), true));
        let plain = egui::Modifiers::NONE;
        for _ in 0..2 { arrangement_frame(&ctx, &mut studio, vec![], plain); }
        let lane = ctx.read_response(egui::Id::new("arrangement_tempo_lane")).unwrap().rect;
        let at = Pos2::new(lane.left() + 4.0 * studio.zoom, lane.center().y);
        for pressed in [true, false, true, false] {
            arrangement_frame(&ctx, &mut studio,
                vec![egui::Event::PointerMoved(at), pointer_button(at, pressed, plain)], plain);
        }
        let start = MusicalTime::from_ticks(4 * PPQ);
        assert_eq!(studio.project.tempo_map.changes().count(), 2);
        assert_eq!(studio.project.tempo_map.tempo_at(start).unwrap().bpm(), 160.0);
        studio.apply_tempo_lane_edit(TempoLaneEdit::Ramp(start, true));
        arrangement_frame(&ctx, &mut studio, vec![], plain);
        let point = ctx.read_response(egui::Id::new(("arrangement_tempo_point", start.ticks()))).unwrap().rect.center();
        let target = point + Vec2::new(studio.zoom, 0.0);
        arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(point), pointer_button(point, true, plain)], plain);
        arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(target)], plain);
        arrangement_frame(&ctx, &mut studio, vec![pointer_button(target, false, plain)], plain);
        let moved = MusicalTime::from_ticks(5 * PPQ);
        assert_eq!(studio.project.tempo_map.changes().map(|(at, _)| at).collect::<Vec<_>>(), vec![MusicalTime::ZERO, moved]);
        assert!(studio.project.tempo_map.is_ramp_start(moved));
        assert_eq!(studio.playhead_frame, 0);
    }

    #[test]
    fn clip_body_seeks_on_release_but_edges_modifiers_and_drags_do_not() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(44_100);
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(90.0).unwrap());
        studio.project.tempo_map.insert(MusicalTime::from_ticks(PPQ * 2), Tempo::from_bpm(60.0).unwrap()).unwrap();
        studio.project.time_signature = TimeSignature::new(7, 8).unwrap();
        for zoom in [28.0, 100.0] {
            studio.zoom = zoom;
            for _ in 0..2 { arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE); }
            let rect = ctx.read_response(egui::Id::new(("slate-clip", 2_u64))).unwrap().rect;
            let pos = rect.center();
            let expected = studio.tick_to_frame(4 * PPQ);
            studio.playhead_frame = 0;
            arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(pos), pointer_button(pos, true, egui::Modifiers::NONE)], egui::Modifiers::NONE);
            assert_eq!(studio.playhead_frame, 0, "must wait for release");
            arrangement_frame(&ctx, &mut studio, vec![pointer_button(pos, false, egui::Modifiers::NONE)], egui::Modifiers::NONE);
            assert_eq!(studio.playhead_frame, expected);
            assert_eq!(studio.selected_clip, Some(2));
            // An edge click selects but does not seek.
            let edge = Pos2::new(rect.right() - 2.0, pos.y);
            for pressed in [true, false] {
                arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(edge), pointer_button(edge, pressed, egui::Modifiers::NONE)], egui::Modifiers::NONE);
            }
            assert_eq!(studio.playhead_frame, expected);
            // Even releasing Shift before the mouse must not turn selection into a seek.
            let target = Pos2::new(pos.x - zoom, pos.y);
            arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(target), pointer_button(target, true, egui::Modifiers::SHIFT)], egui::Modifiers::SHIFT);
            arrangement_frame(&ctx, &mut studio, vec![pointer_button(target, false, egui::Modifiers::NONE)], egui::Modifiers::NONE);
            assert_eq!(studio.playhead_frame, expected);
        }
    }

    fn drag(ctx: &egui::Context, studio: &mut Studio, from: Pos2, to: Pos2) {
        arrangement_frame(ctx, studio, vec![egui::Event::PointerMoved(from),
            pointer_button(from, true, egui::Modifiers::NONE)], egui::Modifiers::NONE);
        for step in 1..=4 {
            let at = from + (to - from) * (step as f32 / 4.0);
            arrangement_frame(ctx, studio, vec![egui::Event::PointerMoved(at)], egui::Modifiers::NONE);
        }
        arrangement_frame(ctx, studio, vec![pointer_button(to, false, egui::Modifiers::NONE)],
            egui::Modifiers::NONE);
    }

    #[test]
    fn dragging_the_top_of_the_ruler_draws_moves_and_resizes_the_loop_without_seeking() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.zoom = 40.0;
        for _ in 0..2 { arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE); }
        let zone = ctx.read_response(egui::Id::new("arrangement_loop_zone")).unwrap().rect;
        let y = zone.center().y;
        let zoom = studio.zoom;
        let beat_x = |beat: f32| zone.left() + beat * zoom;
        drag(&ctx, &mut studio, Pos2::new(beat_x(4.1), y), Pos2::new(beat_x(11.9), y));
        let range = studio.project.arrangement_loop.expect("loop drawn");
        assert!(range.enabled);
        assert_eq!((range.start.ticks(), range.end.ticks()), (4 * PPQ, 12 * PPQ));
        assert_eq!(studio.playhead_frame, 0, "loop gestures never seek");
        // Drag the end edge out by two beats.
        drag(&ctx, &mut studio, Pos2::new(beat_x(12.0), y), Pos2::new(beat_x(14.0), y));
        let range = studio.project.arrangement_loop.unwrap();
        assert_eq!((range.start.ticks(), range.end.ticks()), (4 * PPQ, 14 * PPQ));
        // Drag the body: length is kept.
        drag(&ctx, &mut studio, Pos2::new(beat_x(8.0), y), Pos2::new(beat_x(6.0), y));
        let range = studio.project.arrangement_loop.unwrap();
        assert_eq!((range.start.ticks(), range.end.ticks()), (2 * PPQ, 12 * PPQ));
        // Double-click switches it off and on.
        let at = Pos2::new(beat_x(5.0), y);
        for _ in 0..2 {
            for pressed in [true, false] {
                arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(at),
                    pointer_button(at, pressed, egui::Modifiers::NONE)], egui::Modifiers::NONE);
            }
        }
        assert!(!studio.project.arrangement_loop.unwrap().enabled);
        assert_eq!(studio.playhead_frame, 0);
    }

    #[test]
    fn automation_lane_adds_drags_and_removes_points() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.zoom = 40.0;
        studio.snap = true;
        let id = studio.project.tracks[0].id;
        studio.add_automation_lane(id, AutomationTarget::Volume);
        // The lane starts flat at the fader, at the playhead.
        assert_eq!(studio.project.tracks[0].automation[0].points.len(), 1);
        for _ in 0..2 { arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE); }
        let lane = ctx.read_response(egui::Id::new(("automation-lane", id, 0_usize))).unwrap().rect;
        let zoom = studio.zoom;
        let beat_x = |beat: f32| lane.left() + beat * zoom;
        let rows_before = arrangement_track_height(&studio.project.tracks[0]);
        assert!(lane.top() >= rows_before, "lane sits under the clip row");
        // Click near the bottom at beat 8: a point close to silence.
        let click = Pos2::new(beat_x(8.05), lane.bottom() - 7.0);
        for pressed in [true, false] {
            arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(click),
                pointer_button(click, pressed, egui::Modifiers::NONE)], egui::Modifiers::NONE);
        }
        let points = studio.project.tracks[0].automation[0].points.clone();
        assert_eq!(points.len(), 2);
        assert_eq!(points[1].time.ticks(), 8 * PPQ, "snapped to the sixteenth grid");
        assert!(points[1].value < 0.1);
        // Drag that point to the top at beat 10.
        let top = Pos2::new(beat_x(10.0), lane.top() + 6.0);
        drag(&ctx, &mut studio, click, top);
        let points = studio.project.tracks[0].automation[0].points.clone();
        assert_eq!(points.len(), 2);
        assert_eq!(points[1].time.ticks(), 10 * PPQ);
        assert!((points[1].value - 2.0).abs() < 0.05, "top of the lane is +6 dB");
        assert!(studio.automation_drag.is_none());
        // Right-click removes it.
        arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(top),
            egui::Event::PointerButton { pos: top, button: egui::PointerButton::Secondary,
                pressed: true, modifiers: egui::Modifiers::NONE }], egui::Modifiers::NONE);
        arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerButton { pos: top,
            button: egui::PointerButton::Secondary, pressed: false,
            modifiers: egui::Modifiers::NONE }], egui::Modifiers::NONE);
        assert_eq!(studio.project.tracks[0].automation[0].points.len(), 1);
    }

    #[test]
    fn alt_drag_bends_the_outgoing_segment_without_moving_points() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.zoom = 40.0;
        let id = studio.project.tracks[0].id;
        studio.add_automation_lane(id, AutomationTarget::Volume);
        studio.project.tracks[0].automation[0].set_point(MusicalTime::from_ticks(8 * PPQ), 0.25);
        let before = studio.project.tracks[0].automation[0].points.clone();
        for _ in 0..2 { arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE); }
        let lane = ctx.read_response(egui::Id::new(("automation-lane", id, 0_usize))).unwrap().rect;
        let start = Pos2::new(lane.left() + 4.0 * studio.zoom, lane.bottom() - 10.0);
        let end = start - Vec2::new(0.0, 30.0);
        let alt = egui::Modifiers { alt: true, ..egui::Modifiers::NONE };
        arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(start), pointer_button(start, true, alt)], alt);
        arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(end)], alt);
        arrangement_frame(&ctx, &mut studio, vec![pointer_button(end, false, alt)], alt);
        let points = &studio.project.tracks[0].automation[0].points;
        assert!(matches!(points[0].segment, AutomationSegment::Curve { bend } if f32::from(bend) > 0.0));
        assert_eq!(points[0].time, before[0].time);
        assert_eq!(points[0].value, before[0].value);
        assert_eq!(points[1], before[1]);
        assert!(studio.automation_drag.is_none());
    }

    #[test]
    fn native_effect_cards_author_resonance_and_wet_lanes() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        let track = studio.project.tracks[0].id;
        studio.selected_track = Some(track);
        for (kind, param, label, value) in [
            (BuiltinEffectKind::Filter, daw_core::EffectParam::Resonance, "show resonance automation", 0.37),
            (BuiltinEffectKind::Bitcrusher, daw_core::EffectParam::Wet, "show wet automation", 0.63),
            (BuiltinEffectKind::Flanger, daw_core::EffectParam::Wet, "show mix automation", 0.41),
            (BuiltinEffectKind::Phaser, daw_core::EffectParam::Wet, "show mix automation", 0.29),
            (BuiltinEffectKind::AutoPan, daw_core::EffectParam::LfoDepth, "show depth automation", 0.77),
        ] {
            let mut effect = BuiltinEffect::new(kind);
            effect.beat.resonance = value;
            effect.wet = value;
            effect.beat.auto_pan.depth = value;
            let uid = effect.uid;
            studio.effect_chain_mut(track).unwrap().clear();
            studio.effect_chain_mut(track).unwrap().push(effect);
            let mut frame = |events| ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
                events, ..Default::default()
            }, |ctx| { egui::CentralPanel::default().show(ctx, |ui| studio.draw_effect_chain(ui)); });
            let output = frame(Vec::new());
            let button = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => Some(text.pos + text.galley.size() * 0.5),
                _ => None,
            }).expect("device card exposes automation action");
            for pressed in [true, false] {
                let _ = frame(vec![egui::Event::PointerMoved(button), pointer_button(button, pressed, egui::Modifiers::NONE)]);
            }
            let lane = studio.project.tracks[0].automation.iter().find(|lane| lane.target == AutomationTarget::DeviceParam { device_uid: uid, param: param as u16 }).expect("lane created");
            assert!((lane.points[0].value - value).abs() < 1e-6);
        }
    }

    #[test]
    fn filter_card_authors_and_reveals_track_and_master_cutoff_lanes() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        let track_id = studio.project.tracks[0].id;
        // The master lane begins below the viewport and must scroll into view.
        for id in 100..118 {
            studio.project.tracks.push(Track::new(id, "Empty", TrackKind::Midi));
        }
        studio.selected_track = Some(track_id);
        for owner in [track_id, MASTER_CHANNEL_KEY] {
            if owner == MASTER_CHANNEL_KEY {
                studio.select_master();
            }
            let mut effect = BuiltinEffect::new(BuiltinEffectKind::Filter);
            effect.beat.cutoff_hz = 200.0;
            let uid = effect.uid;
            studio.effect_chain_mut(owner).unwrap().push(effect);

            let mut card_frame = |events| ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| studio.draw_effect_chain(ui));
            });
            let output = card_frame(Vec::new());
            let button = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "show cutoff automation" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            }).expect("FILTER card exposes the automation action");
            for _ in 0..2 {
                for pressed in [true, false] {
                    let _ = card_frame(vec![egui::Event::PointerMoved(button),
                        pointer_button(button, pressed, egui::Modifiers::NONE)]);
                }
            }
            let lanes = studio.automation_lanes_mut(owner).unwrap();
            assert_eq!(lanes.len(), 1, "reopening the lane must not duplicate it");
            let target = lanes[0].target;
            let param = daw_core::EffectParam::Cutoff as u16;
            assert_eq!(target, if owner == MASTER_CHANNEL_KEY {
                AutomationTarget::MasterDevice { device_uid: uid, param }
            } else {
                AutomationTarget::DeviceParam { device_uid: uid, param }
            });
            assert!((lanes[0].points[0].value - 1.0 / 3.0).abs() < 1e-6);
            for _ in 0..35 {
                arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
            }
            let lane = ctx.read_response(egui::Id::new(("automation-lane", owner, 0_usize)))
                .expect("lane scrolled into the Arrangement viewport").interact_rect;
            let point = Pos2::new(lane.left() + studio.zoom * 2.0, lane.center().y);
            assert!(lane.contains(point));
            for pressed in [true, false] {
                arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(point),
                    pointer_button(point, pressed, egui::Modifiers::NONE)], egui::Modifiers::NONE);
            }
            assert_eq!(studio.automation_lanes_mut(owner).unwrap()[0].points.len(), 2);
            assert_eq!(studio.effect_chain(owner).unwrap()[0].beat.cutoff_hz, 200.0);

            let on = ctx.read_response(egui::Id::new(("automation-key", owner, 0_usize, "on")))
                .unwrap().interact_rect.center();
            for pressed in [true, false] {
                arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(on),
                    pointer_button(on, pressed, egui::Modifiers::NONE)], egui::Modifiers::NONE);
            }
            assert!(!studio.automation_lanes_mut(owner).unwrap()[0].enabled);
        }
        let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
        assert_eq!(daw_core::load_project_bytes(&bytes).unwrap().project, studio.project);
    }

    #[test]
    fn ruler_stays_pinned_and_seeks_with_both_scroll_offsets() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        for id in 10..30 {
            studio.project.tracks.push(Track::new(id, "Empty", TrackKind::Audio));
        }
        arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
        let before = ctx.read_response(egui::Id::new("arrangement_seek_ruler")).unwrap().rect;
        let mouse = Pos2::new(850.0, 300.0);
        arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(mouse), egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point, delta: Vec2::new(-300.0, -240.0), modifiers: egui::Modifiers::NONE,
        }], egui::Modifiers::NONE);
        for _ in 0..30 { arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE); }
        let after = ctx.read_response(egui::Id::new("arrangement_seek_ruler")).unwrap().rect;
        assert!((before.top() - after.top()).abs() < 0.1);
        assert!(after.left() < before.left() - 100.0);
        let pos = Pos2::new(700.0, after.center().y);
        for pressed in [true, false] {
            arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(pos), pointer_button(pos, pressed, egui::Modifiers::NONE)], egui::Modifiers::NONE);
        }
        let expected = timeline_seek_frame(pos.x, after.left() - TRACK_HEADER_W,
            studio.zoom, &studio.project.tempo_map, studio.sample_rate);
        assert_eq!(studio.playhead_frame, expected);
        // A ruler drag never becomes a click-to-seek.
        let dest = pos + Vec2::new(80.0, 0.0);
        arrangement_frame(&ctx, &mut studio, vec![pointer_button(pos, true, egui::Modifiers::NONE)], egui::Modifiers::NONE);
        arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(dest)], egui::Modifiers::NONE);
        arrangement_frame(&ctx, &mut studio, vec![pointer_button(dest, false, egui::Modifiers::NONE)], egui::Modifiers::NONE);
        assert_eq!(studio.playhead_frame, expected);
    }

    #[test]
    fn empty_lane_click_seeks_to_the_exact_frame_after_zoom_and_scroll() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(127.0).unwrap());
        studio.project.tracks.insert(0, Track::new(77, "Empty", TrackKind::Audio));
        for zoom in [24.0, 56.0, 140.0] {
            studio.zoom = zoom;
            for _ in 0..2 { arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE); }
            let mouse = Pos2::new(800.0, 300.0);
            arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(mouse), egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point, delta: Vec2::new(-120.0, 0.0), modifiers: egui::Modifiers::NONE,
            }], egui::Modifiers::NONE);
            for _ in 0..20 { arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE); }
            let ruler = ctx.read_response(egui::Id::new("arrangement_seek_ruler")).unwrap().rect;
            let lane = ctx.read_response(egui::Id::new(("arrangement_track_lane", 77_u64))).unwrap().rect;
            // An empty track, somewhere in the visible part of the scrolled lane.
            let pos = Pos2::new(900.0, lane.center().y);
            studio.selected_clip = None;
            studio.playhead_frame = 0;
            for pressed in [true, false] {
                arrangement_frame(&ctx, &mut studio, vec![egui::Event::PointerMoved(pos), pointer_button(pos, pressed, egui::Modifiers::NONE)], egui::Modifiers::NONE);
            }
            let expected = timeline_seek_frame(pos.x, ruler.left() - TRACK_HEADER_W,
                studio.zoom, &studio.project.tempo_map, studio.sample_rate);
            assert!(expected > 0);
            assert_eq!(studio.playhead_frame, expected, "zoom {zoom}");
            assert!(studio.selected_clip.is_none(), "an empty lane click must not select a clip");
        }
    }

    #[test]
    fn timeline_x_maps_to_exact_playback_seconds() {
        let origin = 20.0;
        let start = origin + TRACK_HEADER_W;
        assert_eq!(timeline_seek_frame(start, origin, 56.0, &daw_core::TempoMap::default(), 44_100), 0);
        assert_eq!(timeline_seek_frame(start + 8.0 * 56.0, origin, 56.0, &daw_core::TempoMap::default(), 44_100), 176_400);
        assert_eq!(timeline_seek_frame(start - 50.0, origin, 56.0, &daw_core::TempoMap::default(), 44_100), 0);
    }

    #[test]
    fn clicking_empty_timeline_lane_can_seek_to_four_seconds() {
        let ctx = eg_test_context();
        let click = Pos2::new(20.0 + TRACK_HEADER_W + 8.0 * 56.0, 185.0);
        let render = |events: Vec<egui::Event>| {
            let mut seek = None;
            let _ = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO, Vec2::new(1100.0, 480.0))),
                events,
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let response = ui.interact(
                        Rect::from_min_size(Pos2::new(20.0 + TRACK_HEADER_W, 135.0),
                            Vec2::new(800.0, 100.0)),
                        egui::Id::new("empty_timeline_lane"), Sense::click());
                    if response.clicked()
                        && let Some(pos) = response.interact_pointer_pos()
                    {
                        seek = Some(timeline_seek_frame(pos.x, 20.0, 56.0, &daw_core::TempoMap::default(), 44_100));
                    }
                });
            });
            seek
        };
        assert_eq!(render(vec![]), None);
        assert_eq!(render(vec![egui::Event::PointerMoved(click)]), None);
        assert_eq!(render(vec![egui::Event::PointerButton {
            pos: click, button: egui::PointerButton::Primary,
            pressed: true, modifiers: Default::default(),
        }]), None);
        assert_eq!(render(vec![egui::Event::PointerButton {
            pos: click, button: egui::PointerButton::Primary,
            pressed: false, modifiers: Default::default(),
        }]), Some(176_400));
    }

    #[test]
    fn right_click_on_a_track_lane_opens_that_tracks_menu() {
        let ctx = eg_test_context();
        let right_click_at = Pos2::new(550.0, 185.0);
        let render = |events: Vec<egui::Event>| {
            let mut menu_open = false;
            let _ = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO, Vec2::new(900.0, 480.0))),
                events,
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let response = ui.interact(
                        Rect::from_min_size(Pos2::new(180.0, 135.0),
                            Vec2::new(690.0, 100.0)),
                        egui::Id::new("test_track_content_lane"), Sense::click());
                    let mut command = None;
                    response.context_menu(|ui| { eg_menu_body(ui);
                        track_context_menu(ui, 7, TrackKind::Midi, None, &[], false, &mut command);
                    });
                    menu_open = response.context_menu_opened();
                });
            });
            menu_open
        };
        assert!(!render(vec![]));
        assert!(!render(vec![egui::Event::PointerMoved(right_click_at)]));
        let _ = render(vec![egui::Event::PointerButton {
            pos: right_click_at,
            button: egui::PointerButton::Secondary,
            pressed: true,
            modifiers: Default::default(),
        }]);
        assert!(render(vec![egui::Event::PointerButton {
            pos: right_click_at,
            button: egui::PointerButton::Secondary,
            pressed: false,
            modifiers: Default::default(),
        }]), "Right-click inside the arrangement lane failed to open its track menu");
    }

    fn head_rect(ctx: &egui::Context, id: u64) -> Rect {
        ctx.read_response(egui::Id::new(("arrangement_track_head", id))).unwrap().rect
    }

    #[test]
    fn arrangement_group_fold_hides_nested_rows_and_preserves_inner_fold() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        let outer = Track::new(1, "Beat", TrackKind::Group);
        let mut inner = Track::new(2, "Drums", TrackKind::Group);
        inner.group_id = Some(1);
        let mut kick = Track::new(3, "Kick", TrackKind::Midi);
        kick.group_id = Some(2);
        let bass = Track::new(4, "Bass", TrackKind::Midi);
        studio.project.tracks = vec![outer, inner, kick, bass];
        for _ in 0..2 {
            arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
        }
        let bass_open_y = head_rect(&ctx, 4).top() - head_rect(&ctx, 1).top();
        let inner_button = head_rect(&ctx, 2).min + Vec2::new(51.0, 18.0);
        let outer_button = head_rect(&ctx, 1).min + Vec2::new(45.0, 18.0);
        let click = |studio: &mut Studio, pos| {
            arrangement_frame(&ctx, studio, vec![egui::Event::PointerMoved(pos)], egui::Modifiers::NONE);
            for pressed in [true, false] {
                arrangement_frame(&ctx, studio, vec![egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed,
                    modifiers: egui::Modifiers::NONE,
                }], egui::Modifiers::NONE);
            }
            for _ in 0..3 {
                arrangement_frame(&ctx, studio, vec![], egui::Modifiers::NONE);
            }
        };
        let before = studio.project.clone();
        click(&mut studio, inner_button);
        assert_eq!(studio.folded_arrangement_groups, HashSet::from([2]));
        let bass_inner_folded_y = head_rect(&ctx, 4).top() - head_rect(&ctx, 1).top();
        assert!(bass_inner_folded_y < bass_open_y, "Bass row offset: {bass_open_y} → {bass_inner_folded_y}");

        click(&mut studio, outer_button);
        assert_eq!(studio.folded_arrangement_groups, HashSet::from([1, 2]));
        assert!(head_rect(&ctx, 4).top() - head_rect(&ctx, 1).top() < bass_inner_folded_y);
        click(&mut studio, outer_button);
        assert_eq!(head_rect(&ctx, 4).top() - head_rect(&ctx, 1).top(), bass_inner_folded_y);
        assert_eq!(studio.folded_arrangement_groups, HashSet::from([2]));
        assert_eq!(studio.project, before);
    }

    #[test]
    fn dragging_a_track_header_reorders_tracks() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        let order = studio.project.tracks.iter().map(|t| t.id).collect::<Vec<_>>();
        assert!(order.len() >= 3);
        for _ in 0..2 { arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE); }
        // Grab the empty lower-left of the first header (below its buttons).
        let first = head_rect(&ctx, order[0]);
        let third = head_rect(&ctx, order[2]);
        let from = Pos2::new(first.left() + 6.0, first.bottom() - 4.0);
        let to = Pos2::new(from.x, third.bottom() - 2.0);
        drag(&ctx, &mut studio, from, to);
        let now = studio.project.tracks.iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(now[..3], [order[1], order[2], order[0]], "first track moved below the third");
        assert!(studio.arrange_gesture.is_none());
    }

    #[test]
    fn rubber_band_in_the_lanes_selects_every_track_it_touches() {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.zoom = 28.0;
        let order = studio.project.tracks.iter().map(|t| t.id).collect::<Vec<_>>();
        for _ in 0..2 { arrangement_frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE); }
        let first = head_rect(&ctx, order[0]);
        let third = head_rect(&ctx, order[2]);
        // Far right of the lanes, past the demo clips.
        let from = Pos2::new(1080.0, first.top() + 8.0);
        let to = Pos2::new(1040.0, third.top() + 8.0);
        drag(&ctx, &mut studio, from, to);
        for id in &order[..3] {
            assert!(studio.selected_tracks.contains(id), "track {id} not selected: {:?}",
                studio.selected_tracks);
        }
        assert_eq!(studio.project.tracks.iter().map(|t| t.id).collect::<Vec<_>>(), order,
            "a band never moves tracks");
    }
}
// Title plus the LCD, decrement and increment explanations, in UI order.
const TIME_SIGNATURE_HELP: [(&str, [&str; 3]); 2] = [
    ("BEATS PER BAR", [
        "How many beats in each bar (1-16). Drag, scroll or click.",
        "One beat fewer in each bar.",
        "One beat more in each bar.",
    ]),
    ("BEAT VALUE", [
        "Which note gets one beat: 1/4 for 4/4, 1/8 for 6/8. Drag, scroll or click.",
        "Longer beat: 1/8 to 1/4.",
        "Shorter beat: 1/4 to 1/8.",
    ]),
];

#[cfg(test)]
mod marker_navigation_tests {
    use super::*;

    fn studio_with_markers() -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project.markers = vec![
            daw_core::Marker {
                id: 900,
                at: MusicalTime::from_ticks(PPQ),
                name: "Verse".into(),
                color: daw_core::TimelineColor::Ember,
            },
            daw_core::Marker {
                id: 901,
                at: MusicalTime::from_ticks(3 * PPQ),
                name: "Chorus".into(),
                color: daw_core::TimelineColor::Sky,
            },
        ];
        studio
    }

    #[test]
    fn marker_keys_step_strictly_and_jump_the_playhead() {
        let mut studio = studio_with_markers();
        studio.playhead_frame = 0;
        studio.step_marker(1);
        assert_eq!(studio.tick_at_frame(studio.playhead_frame), PPQ);
        studio.step_marker(1);
        assert_eq!(studio.tick_at_frame(studio.playhead_frame), 3 * PPQ);
        studio.step_marker(1);
        assert_eq!(studio.tick_at_frame(studio.playhead_frame), 3 * PPQ,
            "the transport stays at the last marker");
        studio.step_marker(-1);
        assert_eq!(studio.tick_at_frame(studio.playhead_frame), PPQ);
    }

    #[test]
    fn add_marker_at_playhead_uses_the_next_palette_colour() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.playhead_frame = studio.tick_to_frame(2 * PPQ);
        studio.add_marker_at_playhead();
        assert_eq!(studio.project.markers.len(), 1);
        let marker = &studio.project.markers[0];
        assert_eq!(marker.at.ticks(), studio.tick_at_frame(studio.playhead_frame));
        assert_eq!(marker.name, "marker 1");
        assert_eq!(marker.color, daw_core::TimelineColor::Ember);
        studio.playhead_frame = studio.tick_to_frame(4 * PPQ);
        studio.add_marker_at_playhead();
        assert_eq!(studio.project.markers[1].color, daw_core::TimelineColor::Amber);
    }

    #[test]
    fn loop_between_markers_rejects_without_touching_the_transport() {
        let mut studio = studio_with_markers();
        studio.project.arrangement_loop = None;
        studio.playhead_frame = studio.tick_to_frame(2 * PPQ);
        studio.loop_between_markers();
        let range = studio.project.arrangement_loop.expect("loop set");
        assert_eq!(range.start.ticks(), PPQ);
        assert_eq!(range.end.ticks(), 3 * PPQ);
        assert!(range.enabled);
        // Before the first marker there is no pair: the loop stays as it was.
        let before = studio.project.arrangement_loop;
        studio.playhead_frame = 0;
        studio.loop_between_markers();
        assert_eq!(studio.project.arrangement_loop, before);
        assert!(studio.error.as_deref().unwrap_or("").contains("two markers"));
    }

    #[test]
    fn zoom_to_fit_and_selection_stay_inside_the_editor_range() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.arrangement_viewport = Some((0.0, 1_000.0));
        studio.zoom = 56.0;
        studio.zoom_to_fit_arrangement();
        assert!((ARRANGE_ZOOM.0..=ARRANGE_ZOOM.1).contains(&studio.zoom));
        assert_eq!(studio.pending_arrange_scroll, Some(0.0));
        studio.arrangement_selection = vec![2];
        studio.selected_clip = Some(2);
        studio.zoom = 8.0;
        studio.zoom_to_arrangement_selection();
        assert!((ARRANGE_ZOOM.0..=ARRANGE_ZOOM.1).contains(&studio.zoom));
        assert!(studio.zoom > 8.0, "the selection fills the width");
        assert!(studio.pending_arrange_scroll.is_some());
    }
}

include!("studio_transport_layout.rs");
include!("studio_transport_tests.rs");
include!("studio_markers.rs");
include!("studio_marker_tests.rs");
include!("studio_midi_lane_clips.rs");
include!("studio_midi_lane_clip_tests.rs");
