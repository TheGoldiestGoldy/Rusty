// SPDX-License-Identifier: GPL-3.0-or-later
//! The Arrangement's ruler, loop and punch brackets, tempo lane and the
//! playhead and range overlays on the lanes.

use super::*;

pub(super) const TEMPO_LANE_HEIGHT: f32 = 70.0;

#[derive(Clone, Copy)]
pub(super) enum TempoLaneEdit {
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
pub(super) const TEMPO_DRAG_FROZEN: &str = "arrangement_tempo_drag_frozen";

pub(super) fn clear_tempo_drag_freeze(data: &mut egui::util::IdTypeMap) {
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
    let live = EditGestureSnap {
        grid,
        enabled: snap,
        px_per_quarter: zoom,
        scroll_x: 0.0,
        time_origin_x: left,
    };
    let frozen = ui
        .ctx()
        .data(|data| data.get_temp::<EditGestureSnap<ArrangeGrid>>(frozen_key));
    let (grid, snap, point_zoom) = frozen.map_or((grid, snap, zoom), |f| {
        (f.grid, f.enabled, f.px_per_quarter)
    });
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
    // 20-300 BPM, widened to hold every point, as on the TEMPO display. The
    // map only changes on release, so the scale holds still during a drag.
    let (low, high) = map
        .changes()
        .fold((20.0_f64, 300.0_f64), |(low, high), (_, tempo)| {
            (low.min(tempo.bpm()), high.max(tempo.bpm()))
        });
    let bpm_y = |bpm: f64| {
        let height = ((bpm - low) / (high - low)).clamp(0.0, 1.0) as f32;
        lane.bottom() - 9.0 - (lane.height() - 18.0) * height
    };
    let point_at = |pos: Pos2| {
        let raw_tick = ((pos.x - left) * PPQ as f32 / point_zoom).round() as i64;
        let tick = snap_timeline_tick(meters.0, meters.1, grid, snap, raw_tick);
        let height = f64::from((lane.bottom() - 9.0 - pos.y) / (lane.height() - 18.0));
        let bpm = low + (high - low) * height;
        // Rounded before the bounds, so a bound keeps the stored tempo exact.
        let bpm = ((bpm * 10.0).round() / 10.0).clamp(low, high);
        (MusicalTime::from_ticks(tick), bpm)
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
        eg_context_popup(
            egui::Popup::context_menu(&background)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
            "tempo",
            "",
            |ui| {
                let Some(pos) = ui.ctx().data(|data| data.get_temp::<Pos2>(origin_id)) else {
                    return;
                };
                let raw = ((pos.x - left) * PPQ as f32 / zoom).round() as i64;
                let (bar, _) = daw_core::meter::bar_and_offset_of_tick(meters.1, meters.0, raw);
                let Ok(bar_index) = u32::try_from(bar) else {
                    return;
                };
                let (at, bpm) = point_at(pos);
                if ui.add(EgMenuItem::new("add tempo point")).clicked() {
                    edit = Some(TempoLaneEdit::Point {
                        original: None,
                        at,
                        bpm,
                    });
                    ui.close();
                }
                eg_menu_rule(ui);
                eg_menu_note(ui, &format!("time signature at bar {}", bar + 1));
                let mut signature = ui
                    .ctx()
                    .data(|data| data.get_temp::<TimeSignature>(signature_id))
                    .unwrap_or_else(|| daw_core::meter::meter_at(meters.1, meters.0, bar));
                eg_menu_fields(ui, |ui| {
                    ui.add(
                        egui::DragValue::new(&mut signature.numerator)
                            .range(1..=32)
                            .prefix("beats  ")
                            .update_while_editing(false),
                    );
                });
                eg_menu_fields(ui, |ui| {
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
                if ui.add(EgMenuItem::new("apply")).clicked() {
                    edit = Some(TempoLaneEdit::Meter(bar_index, signature));
                    ui.close();
                }
            },
        );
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
            ui.ctx()
                .data_mut(|data| data.remove::<EditGestureSnap<ArrangeGrid>>(frozen_key));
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
        eg_context_menu(&response, "tempo point", "", |ui| {
            if ui
                .add(EgMenuItem::new("ramp to next point").switch(ramp))
                .clicked()
            {
                edit = Some(TempoLaneEdit::Ramp(at, !ramp));
                ui.close();
            }
            if ui
                .add_enabled(
                    at != MusicalTime::ZERO,
                    EgMenuItem::new("delete tempo point"),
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

/// One bar in view: its index, first tick and meter.
pub(super) type RulerBar = (u64, i64, TimeSignature);

/// What the ruler reads from the frame being drawn.
pub(super) struct RulerFrame<'a> {
    pub(super) canvas: Rect,
    /// The pinned band that holds the ruler, markers row and tempo lane.
    pub(super) ruler_band: Rect,
    pub(super) ruler_y: f32,
    pub(super) play_x: f32,
    pub(super) bars: &'a [RulerBar],
    pub(super) tempo_map: &'a daw_core::TempoMap,
    pub(super) initial_meter: TimeSignature,
    pub(super) meter_changes: &'a Vec<(u32, TimeSignature)>,
    pub(super) sample_rate: u32,
    pub(super) zoom: f32,
    pub(super) grid: ArrangeGrid,
    pub(super) snap: bool,
    /// The snap for the loop and punch brackets, frozen during a drag.
    pub(super) ruler_snap: EditGestureSnap<ArrangeGrid>,
    /// Loop and punch as they were before this frame.
    pub(super) ruler_before: (Option<ArrangementLoop>, Option<ArrangementLoop>),
    pub(super) bar_ticks: i64,
    pub(super) markers: &'a [daw_core::Marker],
    pub(super) marker_editable: bool,
    pub(super) marker_renaming: bool,
    pub(super) markers_visible: bool,
    pub(super) loop_range: Option<ArrangementLoop>,
    pub(super) punch_range: Option<ArrangementLoop>,
    pub(super) show_tempo: bool,
    pub(super) tempo_editable: bool,
    pub(super) recording: bool,
    pub(super) plain_click: bool,
}

/// The state the ruler changes while it draws.
pub(super) struct RulerState<'a> {
    pub(super) marker_ui: &'a mut MarkerUiState,
    pub(super) arrange_drag: &'a mut ArrangeDrag,
    pub(super) time_selection: &'a mut Option<(i64, i64)>,
    pub(super) error: &'a mut Option<String>,
}

/// Where the playhead is on the lanes.
pub(super) struct LanePlayhead {
    pub(super) canvas: Rect,
    pub(super) viewport: Rect,
    pub(super) timeline_height: f32,
    pub(super) play_x: f32,
    pub(super) play_tick: i64,
    pub(super) zoom: f32,
    pub(super) playing: bool,
    pub(super) follow: bool,
}

/// Wash the lanes under the time selection and the loop region.
pub(super) fn draw_range_washes(
    painter: &egui::Painter,
    canvas: Rect,
    timeline_height: f32,
    zoom: f32,
    time_selection: Option<(i64, i64)>,
    loop_range: Option<ArrangementLoop>,
) {
    // Time selection: a faint ember wash over the lanes it edits.
    if let Some((start, end)) = time_selection.filter(|(a, b)| b > a) {
        let x0 = canvas.left() + TRACK_HEADER_W + start as f32 / PPQ as f32 * zoom;
        let x1 = canvas.left() + TRACK_HEADER_W + end as f32 / PPQ as f32 * zoom;
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(x0, canvas.top() + timeline_height),
                Pos2::new(x1, canvas.bottom()),
            ),
            0.0,
            EG_EMBER.gamma_multiply(0.07),
        );
    }
    // Loop region: a faint amber wash over the lanes (FX loop tint).
    if let Some(range) = loop_range.filter(|r| r.active()) {
        let x0 = canvas.left() + TRACK_HEADER_W + range.start.ticks() as f32 / PPQ as f32 * zoom;
        let x1 = canvas.left() + TRACK_HEADER_W + range.end.ticks() as f32 / PPQ as f32 * zoom;
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(x0, canvas.top() + timeline_height),
                Pos2::new(x1, canvas.bottom()),
            ),
            0.0,
            Color32::from_rgba_unmultiplied(255, 176, 31, 7),
        );
        for x in [x0, x1] {
            painter.line_segment(
                [
                    Pos2::new(x, canvas.top() + timeline_height),
                    Pos2::new(x, canvas.bottom()),
                ],
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 176, 31, 40)),
            );
        }
    }
}

/// Draw the playhead down the lanes and report the scroll that follows it.
pub(super) fn draw_lane_playhead(
    ui: &egui::Ui,
    painter: &egui::Painter,
    playhead: LanePlayhead,
    actions: &mut ArrangementActions,
) {
    let LanePlayhead {
        canvas,
        viewport,
        timeline_height,
        play_x,
        play_tick,
        ..
    } = playhead;
    if play_x >= canvas.left() + TRACK_HEADER_W {
        let reduce_motion = ui.ctx().style().animation_time <= 0.0;
        eg_playhead(
            painter,
            play_x,
            canvas.top() + timeline_height,
            canvas.bottom(),
            playhead.playing,
            reduce_motion,
        );
    }
    if playhead.follow && playhead.playing {
        let play_content = TRACK_HEADER_W + play_tick as f32 / PPQ as f32 * playhead.zoom;
        let view_left = viewport.min.x + TRACK_HEADER_W;
        let view_right = viewport.min.x + viewport.width() - 48.0;
        if play_content < view_left || play_content > view_right {
            actions.follow_scroll =
                Some((play_content - TRACK_HEADER_W - viewport.width() * 0.15).max(0.0));
        }
    }
}

/// Draw the pinned ruler with its markers row, loop and punch brackets and
/// tempo lane. Returns the marker lane's rectangle. Edits are reported in
/// `actions`; only the time selection and ruler drags change here.
pub(super) fn draw_ruler(
    ui: &mut egui::Ui,
    frame: &RulerFrame<'_>,
    state: RulerState<'_>,
    actions: &mut ArrangementActions,
) -> Option<Rect> {
    let &RulerFrame {
        canvas,
        ruler_band,
        ruler_y,
        play_x,
        bars,
        tempo_map,
        initial_meter,
        meter_changes,
        sample_rate,
        zoom,
        grid,
        snap,
        ruler_snap,
        ruler_before,
        bar_ticks,
        markers,
        marker_editable,
        marker_renaming,
        markers_visible,
        loop_range,
        punch_range,
        show_tempo,
        tempo_editable,
        recording,
        plain_click,
    } = frame;
    let RulerState {
        marker_ui,
        arrange_drag,
        time_selection,
        error,
    } = state;
    let ruler_painter = ui.painter_at(ruler_band);
    ruler_painter.rect_filled(ruler_band, 0.0, EG_CARBON);
    ruler_painter.line_segment(
        [
            ruler_band.left_bottom() - Vec2::new(0.0, 0.5),
            ruler_band.right_bottom() - Vec2::new(0.0, 0.5),
        ],
        Stroke::new(1.0_f32, EG_LINE2),
    );
    let lanes_left = canvas.left() + TRACK_HEADER_W;
    for &(bar, start, signature) in bars {
        let x = lanes_left + start as f32 / PPQ as f32 * zoom;
        let major = bar % 4 == 0;
        let tick_top = ruler_y + if major { 14.0 } else { 22.0 };
        ruler_painter.line_segment(
            [
                Pos2::new(x + 0.5, tick_top),
                Pos2::new(x + 0.5, ruler_y + TIMELINE_TOP - 1.0),
            ],
            Stroke::new(1.0_f32, if major { EG_BONE } else { EG_ASH }),
        );
        let label = if u32::try_from(bar).is_ok_and(|bar| {
            meter_changes
                .binary_search_by_key(&bar, |&(bar, _)| bar)
                .is_ok()
        }) {
            format!(
                "{:02}  {}/{}",
                bar + 1,
                signature.numerator,
                signature.denominator
            )
        } else {
            format!("{:02}", bar + 1)
        };
        ruler_painter.text(
            Pos2::new(x + 5.0, ruler_y + 18.0),
            egui::Align2::LEFT_CENTER,
            label,
            eg_mono(10.0),
            if major { EG_BONE } else { EG_ASH },
        );
        if zoom > 20.0 {
            let spacing = 4.0 * zoom / f32::from(signature.denominator.max(1));
            for beat in 1..signature.numerator {
                let bx = x + f32::from(beat) * spacing + 0.5;
                ruler_painter.line_segment(
                    [
                        Pos2::new(bx, ruler_y + TIMELINE_TOP - 6.0),
                        Pos2::new(bx, ruler_y + TIMELINE_TOP - 1.0),
                    ],
                    Stroke::new(1.0_f32, EG_SMOKE),
                );
            }
        }
    }
    let marker_row = MarkerRow {
        canvas,
        ruler_y,
        markers,
        tempo_map,
        initial_meter,
        meter_changes,
        sample_rate,
        zoom,
        grid,
        snap,
        editable: marker_editable,
        renaming: marker_renaming,
    };
    let marker_editing = marker_row.renaming;
    let marker_lane_rect = marker_ui.draw_row(ui, &ruler_painter, marker_row, error, actions);
    let ruler_selection_bottom =
        ruler_y + TIMELINE_TOP + if markers_visible { MARKER_STRIP_H } else { 0.0 };
    if let Some((start, end)) = time_selection.filter(|(a, b)| b > a) {
        let x0 = lanes_left + start as f32 / PPQ as f32 * zoom;
        let x1 = lanes_left + end as f32 / PPQ as f32 * zoom;
        ruler_painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(x0, ruler_y),
                Pos2::new(x1, ruler_selection_bottom),
            ),
            0.0,
            EG_EMBER.gamma_multiply(0.14),
        );
        for x in [x0, x1] {
            ruler_painter.line_segment(
                [Pos2::new(x, ruler_y), Pos2::new(x, ruler_selection_bottom)],
                Stroke::new(1.0_f32, EG_EMBER),
            );
        }
    }
    ruler_painter.rect_filled(
        Rect::from_min_size(ruler_band.min, Vec2::new(TRACK_HEADER_W, TIMELINE_TOP)),
        0.0,
        EG_VOID,
    );
    ruler_painter.line_segment(
        [
            Pos2::new(lanes_left - 0.5, ruler_y),
            Pos2::new(lanes_left - 0.5, ruler_y + TIMELINE_TOP),
        ],
        Stroke::new(1.0_f32, EG_LINE2),
    );
    eg_label(
        &ruler_painter,
        ruler_band.min + Vec2::new(14.0, TIMELINE_TOP / 2.0),
        egui::Align2::LEFT_CENTER,
        "TRACKS",
        EG_ASH,
    );
    if play_x >= lanes_left {
        eg_playhead_cap(&ruler_painter, play_x, ruler_y + 6.0);
        eg_glow_line(
            &ruler_painter,
            [
                Pos2::new(play_x, ruler_y + 16.0),
                Pos2::new(play_x, ruler_y + TIMELINE_TOP),
            ],
            1.5,
            EG_EMBER,
        );
    }
    let ruler_rect = Rect::from_min_size(
        Pos2::new(canvas.left() + TRACK_HEADER_W, ruler_y),
        Vec2::new((canvas.width() - TRACK_HEADER_W).max(1.0), TIMELINE_TOP),
    );
    let ruler_response = ui
        .interact(
            ruler_rect,
            egui::Id::new("arrangement_seek_ruler"),
            Sense::click_and_drag(),
        )
        .help(
            "RULER",
            if recording {
                "seeking waits until recording stops."
            } else {
                "click to seek. drag the top edge to draw the loop."
            },
        );
    if ruler_response.clicked()
        && plain_click
        && !marker_editing
        && let Some(pos) = ruler_response.interact_pointer_pos()
    {
        actions.seek_to = Some(timeline_seek_frame(
            pos.x,
            canvas.left(),
            zoom,
            tempo_map,
            sample_rate,
        ));
    }
    // Shift-drag the ruler selects a time range for insert/delete.
    let shift_now = ui.input(|input| input.modifiers.shift);
    if !marker_editing
        && shift_now
        && (ruler_response.drag_started_by(egui::PointerButton::Primary)
            || ruler_response.dragged_by(egui::PointerButton::Primary))
        && let Some(pos) = ruler_response.interact_pointer_pos()
    {
        let frame = timeline_seek_frame(pos.x, canvas.left(), zoom, tempo_map, sample_rate);
        let tick = tempo_map.tick_at_frame(frame, sample_rate).unwrap_or(0);
        if ruler_response.drag_started_by(egui::PointerButton::Primary) || time_selection.is_none()
        {
            *time_selection = Some((tick, tick));
        } else if let Some((anchor, _)) = *time_selection {
            *time_selection = Some((anchor.min(tick), anchor.max(tick)));
        }
    }
    eg_context_menu(&ruler_response, "ruler", "", |ui| {
        let has_selection = time_selection.is_some_and(|(start, end)| end > start);
        if ui.add_enabled(has_selection, EgMenuItem::new("insert silence"))
            .help("INSERT SILENCE", "shift the selected range to the right across clips, automation, tempo and markers.")
            .clicked() {
            actions.run_insert_time = true;
            ui.close();
        }
        if ui
            .add_enabled(has_selection, EgMenuItem::new("delete time"))
            .help(
                "DELETE TIME",
                "remove the selected range from clips, automation, tempo and markers.",
            )
            .clicked()
        {
            actions.run_delete_time = true;
            ui.close();
        }
        if ui
            .add_enabled(has_selection, EgMenuItem::new("clear time selection"))
            .clicked()
        {
            actions.clear_time_selection = true;
            ui.close();
        }
        eg_menu_rule(ui);
        if ui
            .add_enabled(
                marker_editable,
                EgMenuItem::new("add marker at playhead").keys("m"),
            )
            .help("ADD MARKER", "add a marker at the playhead. key: m.")
            .clicked()
        {
            actions.run_add_marker = true;
            ui.close();
        }
        if ui
            .add(EgMenuItem::new("loop between markers"))
            .help(
                "LOOP BETWEEN MARKERS",
                "set the loop bracket between the two markers surrounding the playhead.",
            )
            .clicked()
        {
            actions.run_loop_markers = true;
            ui.close();
        }
        if ui
            .add(EgMenuItem::new("marker list").keys("f4"))
            .help(
                "MARKER LIST",
                "show every marker location in order. key: F4.",
            )
            .clicked()
        {
            actions.open_markers_list = true;
            ui.close();
        }
    });
    let beat_grid = if ruler_snap.enabled {
        ruler_snap.grid.ticks(bar_ticks) as f32 / PPQ as f32
    } else {
        0.25 / 8.0
    };
    let snap_beat = |beat: f32| {
        if !ruler_snap.enabled {
            (beat / beat_grid).round() * beat_grid
        } else {
            snap_timeline_tick(
                initial_meter,
                meter_changes,
                ruler_snap.grid,
                true,
                (beat * PPQ as f32).round() as i64,
            ) as f32
                / PPQ as f32
        }
    };
    let adjacent_beat = |beat: f32, direction: i64| {
        if !ruler_snap.enabled {
            return beat + direction as f32 * beat_grid.max(0.25);
        }
        let tick = (beat * PPQ as f32).round() as i64;
        let query = if direction < 0 {
            tick.saturating_sub(1).max(0)
        } else {
            tick
        };
        let (left, right) =
            arrangement_grid_bounds(initial_meter, meter_changes, ruler_snap.grid, query);
        let adjacent = if direction < 0 { left } else { right };
        adjacent as f32 / PPQ as f32
    };
    let (next_loop, finished) = loop_bracket_ui(
        ui,
        &ruler_painter,
        loop_range,
        ruler_rect,
        lanes_left,
        ruler_snap.px_per_quarter,
        snap_beat,
        adjacent_beat,
        arrange_drag.loop_drag_mut(),
        false,
        !recording,
    );
    actions.loop_edit = next_loop;
    actions.loop_finished = finished;
    let punch_ruler = ruler_rect.translate(Vec2::new(0.0, TIMELINE_TOP - LOOP_ZONE_H));
    (actions.punch_edit, _) = loop_bracket_ui(
        ui,
        &ruler_painter,
        punch_range,
        punch_ruler,
        lanes_left,
        ruler_snap.px_per_quarter,
        snap_beat,
        adjacent_beat,
        arrange_drag.punch_drag_mut(),
        true,
        !recording,
    );
    arrange_drag.sync_ruler(RulerGesture {
        snap: ruler_snap,
        before: ruler_before,
    });
    if show_tempo {
        let lane = Rect::from_min_size(
            Pos2::new(canvas.left(), ruler_selection_bottom),
            Vec2::new(canvas.width(), TEMPO_LANE_HEIGHT),
        );
        actions.tempo_edit = tempo_lane_ui(
            ui,
            lane,
            zoom,
            tempo_map,
            (initial_meter, meter_changes),
            (grid, snap),
            tempo_editable,
        );
    }
    marker_lane_rect
}

#[cfg(test)]
#[path = "studio_ruler_tests.rs"]
mod tests;
