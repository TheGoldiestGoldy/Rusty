// SPDX-License-Identifier: GPL-3.0-or-later
// Arrangement song-marker layout, hit testing and session UI state.
// All saved data stays in Project.markers (id, musical tick, name, colour);
// visibility, selection, drag preview and the marker list live only in egui
// temporary memory and never mutate or serialize with the project.

const MARKER_UI_STATE_ID: &str = "ux19_03_marker_ui_state";
/// Minimum width a label needs to be worth drawing on the strip.
const MARKER_LABEL_MIN_PX: f32 = 9.0;
/// Width reserved for the flag anchor and its click padding.
const MARKER_ANCHOR_W: f32 = 10.0;
const MARKER_FLAG_W: f32 = 7.0;

#[derive(Clone, Debug)]
struct MarkerDragState {
    id: u64,
    grab_offset_px: f32,
    lane_left: f32,
    zoom: f32,
    grid: ArrangeGrid,
    snap: bool,
    signature: TimeSignature,
    meter_changes: Vec<(u32, TimeSignature)>,
    preview_tick: i64,
}

#[derive(Clone, Copy, Debug)]
struct PendingMarkerJump {
    id: u64,
    deadline: f64,
}

#[derive(Clone, Debug)]
struct MarkerUiState {
    initialized: bool,
    /// Session-only visibility. Hiding reclaims the strip height; project
    /// markers, the ruler, loop, punch and playback are untouched.
    show: bool,
    selected: Option<u64>,
    list_open: bool,
    drag: Option<MarkerDragState>,
    last_ids: Vec<u64>,
    rename_needs_focus: bool,
    context_target: Option<u64>,
    /// A single click waits through egui's double-click window so a
    /// double-click rename never seeks first.
    pending_jump: Option<PendingMarkerJump>,
}

impl Default for MarkerUiState {
    fn default() -> Self {
        Self {
            initialized: false,
            show: true,
            selected: None,
            list_open: false,
            drag: None,
            last_ids: Vec::new(),
            rename_needs_focus: false,
            context_target: None,
            pending_jump: None,
        }
    }
}

impl MarkerUiState {
    fn load(ctx: &egui::Context) -> Self {
        ctx.data(|data| data.get_temp::<Self>(egui::Id::new(MARKER_UI_STATE_ID)))
            .unwrap_or_default()
    }

    fn save(&self, ctx: &egui::Context) {
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new(MARKER_UI_STATE_ID), self.clone());
        });
    }

    /// Validate the selection and auto-select exactly one newly added marker
    /// (add button, M key, context menu and test paths all pass through here).
    fn observe_project(&mut self, markers: &[daw_core::Marker]) {
        let ids: Vec<u64> = markers.iter().map(|marker| marker.id).collect();
        if self.selected.is_some_and(|id| !ids.contains(&id)) {
            self.selected = None;
        }
        if self.context_target.is_some_and(|id| !ids.contains(&id)) {
            self.context_target = None;
        }
        if self.drag.as_ref().is_some_and(|drag| !ids.contains(&drag.id)) {
            self.drag = None;
        }
        if self.pending_jump.is_some_and(|pending| !ids.contains(&pending.id)) {
            self.pending_jump = None;
        }
        if !self.initialized {
            self.initialized = true;
            self.last_ids = ids;
            return;
        }
        let new_ids: Vec<u64> = ids.iter().copied()
            .filter(|id| !self.last_ids.contains(id))
            .collect();
        if new_ids.len() == 1 {
            self.selected = Some(new_ids[0]);
            let added = ids.len() == self.last_ids.len().saturating_add(1);
            if added {
                self.drag = None;
            }
        }
        self.last_ids = ids;
    }
}

/// Marker strip rectangle when visible. The row sits directly below the ruler.
fn marker_strip_rect(canvas: Rect, ruler_y: f32, visible: bool) -> Option<Rect> {
    visible.then(|| Rect::from_min_size(
        Pos2::new(canvas.left(), ruler_y + TIMELINE_TOP),
        Vec2::new(canvas.width(), MARKER_STRIP_H),
    ))
}

/// Add-at-playhead and full marker list keys inside the row's left header.
fn marker_row_key_rects(canvas: Rect, ruler_y: f32) -> (Rect, Rect) {
    let y = ruler_y + TIMELINE_TOP + (MARKER_STRIP_H - 18.0) / 2.0;
    let add = Rect::from_min_size(
        Pos2::new(canvas.left() + 92.0, y),
        Vec2::new(66.0, 18.0),
    );
    let list = Rect::from_min_size(
        Pos2::new(canvas.left() + 164.0, y),
        Vec2::new(50.0, 18.0),
    );
    (add, list)
}

fn marker_display_name(marker: &daw_core::Marker) -> &str {
    if marker.name.is_empty() {
        "marker"
    } else {
        marker.name.as_str()
    }
}

fn marker_sort_order(markers: &[daw_core::Marker]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..markers.len()).collect();
    order.sort_by(|&a, &b| {
        let (ma, mb) = (&markers[a], &markers[b]);
        (ma.at.ticks(), ma.id).cmp(&(mb.at.ticks(), mb.id))
    });
    order
}

/// Position label in the transport's bars.beats.sixteenths format.
fn marker_position_label(
    tick: i64,
    signature: TimeSignature,
    meter_changes: &[(u32, TimeSignature)],
) -> String {
    let tick = tick.max(0);
    let (bar, offset) = daw_core::meter::bar_and_offset_of_tick(
        meter_changes, signature, tick,
    );
    let meter = daw_core::meter::meter_at(meter_changes, signature, bar);
    let valid = TimeSignature::new(meter.numerator, meter.denominator).unwrap_or_default();
    let beat_ticks = (4 * PPQ / i64::from(valid.denominator.max(1))).max(1);
    let bars = bar + 1;
    let beat = offset / beat_ticks + 1;
    let sixteenth = (offset % beat_ticks) * 4 / beat_ticks + 1;
    format!("{bars:03}.{beat}.{sixteenth}")
}

/// Time of a tick as mm:ss.cc from the project tempo map.
fn marker_clock_label(tick: i64, tempo_map: &daw_core::TempoMap, sample_rate: u32) -> String {
    let frame = tempo_map
        .sample_frame_at(MusicalTime::from_ticks(tick.max(0)), sample_rate.max(1))
        .unwrap_or(0);
    let hundredths = u128::from(frame) * 100 / u128::from(sample_rate.max(1));
    format!(
        "{:02}:{:02}.{:02}",
        hundredths / 6000,
        hundredths / 100 % 60,
        hundredths % 100
    )
}

fn marker_readout(
    tick: i64,
    signature: TimeSignature,
    meter_changes: &[(u32, TimeSignature)],
    tempo_map: &daw_core::TempoMap,
    sample_rate: u32,
) -> String {
    format!(
        "{} · {}",
        marker_position_label(tick, signature, meter_changes),
        marker_clock_label(tick, tempo_map, sample_rate)
    )
}

fn marker_x(tick: i64, lane_left: f32, zoom: f32) -> f32 {
    lane_left + tick.max(0) as f32 / PPQ as f32 * zoom
}

fn marker_tick_from_x(x: f32, lane_left: f32, zoom: f32) -> i64 {
    let beats = (x - lane_left) / zoom.max(1.0);
    (f64::from(beats.max(0.0)) * PPQ as f64).round() as i64
}

fn snap_marker_drag_tick(raw_tick: i64, drag: &MarkerDragState) -> i64 {
    snap_timeline_tick(
        drag.signature,
        &drag.meter_changes,
        drag.grid,
        drag.snap,
        raw_tick.max(0),
    )
}

/// One grid step from `tick` for keyboard marker moves. Exact grid lines move
/// to the following or previous line; off-grid markers land on the nearest
/// line in that direction. Never below tick zero.
fn nudge_marker_tick(
    tick: i64,
    direction: i64,
    signature: TimeSignature,
    meter_changes: &[(u32, TimeSignature)],
    grid: ArrangeGrid,
) -> i64 {
    let tick = tick.max(0);
    let (left, right) = arrangement_grid_bounds(signature, meter_changes, grid, tick);
    if direction < 0 {
        if tick > left {
            left
        } else if left > 0 {
            arrangement_grid_bounds(signature, meter_changes, grid, left - 1).0
        } else {
            0
        }
    } else if tick < right {
        right
    } else {
        arrangement_grid_bounds(signature, meter_changes, grid, right).1
    }
}

/// Fit a label into `max_width`, ending in an ellipsis when cut. Handles
/// Unicode by walking chars (never byte boundaries) and never splits a
/// grapheme cluster into invalid UTF-8.
fn fit_marker_label(
    full: &str,
    max_width: f32,
    measure: &impl Fn(&str) -> f32,
) -> String {
    if full.is_empty() || max_width < MARKER_LABEL_MIN_PX {
        return String::new();
    }
    if measure(full) <= max_width {
        return full.to_string();
    }
    let ellipsis = "…";
    if measure(ellipsis) > max_width {
        return String::new();
    }
    let mut kept = String::new();
    for ch in full.chars() {
        let mut candidate = kept.clone();
        candidate.push(ch);
        candidate.push('…');
        if measure(&candidate) <= max_width {
            kept.push(ch);
        } else {
            break;
        }
    }
    kept.push('…');
    kept
}

#[derive(Clone, Debug, PartialEq)]
struct MarkerStripEntry {
    id: u64,
    tick: i64,
    x: f32,
    color: daw_core::TimelineColor,
    full_label: String,
    label: String,
    label_width: f32,
    flag_rect: Rect,
    label_rect: Rect,
    hit_rect: Rect,
}

/// Pure marker strip layout: sorts by (tick, id), resolves overlapping labels
/// by truncating each label before the next flag anchor, and records the
/// visible flag + label hit region. Resolved by ID even with duplicate names.
fn layout_marker_strip(
    markers: &[daw_core::Marker],
    lane: Rect,
    lane_left: f32,
    zoom: f32,
    preview: Option<(u64, i64)>,
    measure: &impl Fn(&str) -> f32,
) -> Vec<MarkerStripEntry> {
    let mut sorted: Vec<(i64, u64, String, daw_core::TimelineColor)> = markers.iter().map(|marker| {
        let tick = preview
            .filter(|(id, _)| *id == marker.id)
            .map_or(marker.at.ticks(), |(_, tick)| tick);
        (tick, marker.id, marker_display_name(marker).to_string(), marker.color)
    }).collect();
    sorted.sort_by_key(|entry| (entry.0, entry.1));
    let mut entries = Vec::with_capacity(sorted.len());
    for index in 0..sorted.len() {
        let (tick, id, full_label, color) = &sorted[index];
        let x = marker_x(*tick, lane_left, zoom);
        let next_x = sorted.get(index + 1)
            .map_or(lane.right(), |(next_tick, _, _, _)| marker_x(*next_tick, lane_left, zoom));
        let label_start = x + MARKER_ANCHOR_W;
        let obstacle = next_x.min(lane.right()) - 4.0;
        let max_width = (obstacle - label_start - 2.0).max(0.0);
        let label = fit_marker_label(full_label, max_width, measure);
        let label_width = if label.is_empty() { 0.0 } else { measure(&label) };
        let flag_rect = Rect::from_min_size(
            Pos2::new(x, lane.top() + 3.0),
            Vec2::new(MARKER_FLAG_W, (lane.height() - 6.0).max(4.0)),
        );
        let label_rect = Rect::from_min_size(
            Pos2::new(label_start, lane.top() + 2.0),
            Vec2::new(label_width, (lane.height() - 4.0).max(4.0)),
        );
        let hit_right = x + MARKER_ANCHOR_W + label_width;
        let hit_rect = Rect::from_min_max(
            Pos2::new(x - 4.0, lane.top()),
            Pos2::new(hit_right, lane.bottom()),
        );
        entries.push(MarkerStripEntry {
            id: *id,
            tick: *tick,
            x,
            color: *color,
            full_label: full_label.clone(),
            label,
            label_width,
            flag_rect,
            label_rect,
            hit_rect,
        });
    }
    entries
}

/// Hit test the visible flag or readable label. Nearest anchor wins; ties at
/// the same x break by ID so duplicate names and shared ticks stay distinct.
fn hit_marker_entry(entries: &[MarkerStripEntry], pos: Pos2, lane: Rect) -> Option<u64> {
    if !lane.contains(pos) {
        return None;
    }
    entries
        .iter()
        .filter(|entry| entry.hit_rect.contains(pos))
        .min_by(|a, b| {
            let da = (a.x - pos.x).abs();
            let db = (b.x - pos.x).abs();
            da.total_cmp(&db).then_with(|| a.id.cmp(&b.id))
        })
        .map(|entry| entry.id)
}

/// Short gradient-free callout for a hovered/focused truncated label or the
/// drag position readout. Clamped inside the lane so long Unicode names never
/// paint off-screen.
fn marker_callout_rect(text_width: f32, anchor_x: f32, lane: Rect) -> Rect {
    let width = text_width.min((lane.width() - 4.0).max(1.0));
    let x = (anchor_x - 4.0).clamp(lane.left() + 2.0, (lane.right() - width - 2.0).max(lane.left() + 2.0));
    Rect::from_min_size(
        Pos2::new(x, lane.top() + 2.0),
        Vec2::new(width, (lane.height() - 4.0).max(4.0)),
    )
}

/// Paint a full name / drag readout over the strip, clamped inside the lane.
fn paint_marker_callout(
    painter: &egui::Painter,
    lane: Rect,
    anchor_x: f32,
    text: &str,
    color: Color32,
) {
    let galley = painter.layout_no_wrap(text.to_owned(), eg_mono(9.5), color);
    let rect = marker_callout_rect(galley.size().x + 12.0, anchor_x, lane);
    painter.rect_filled(rect, 2.0, EG_VOID);
    painter.rect_stroke(rect, 2.0, Stroke::new(1.0_f32, EG_COBALT), egui::StrokeKind::Inside);
    painter
        .with_clip_rect(rect.intersect(painter.clip_rect()))
        .galley(Pos2::new(rect.left() + 5.0, rect.center().y - galley.size().y / 2.0), galley, color);
}

/// The accessible marker list. Works for any zoom/density, resolves markers
/// by ID even with duplicate names and is usable in read-only projects.
fn marker_list_window(
    ctx: &egui::Context,
    project: &daw_core::Project,
    selected: Option<u64>,
    open: &mut bool,
) -> Option<u64> {
    let mut jumped = None;
    let order = marker_sort_order(&project.markers);
    eg_window("song markers")
        .id(egui::Id::new("studio_song_markers_window"))
        .open(open)
        .resizable(true)
        .default_width(430.0)
        .show(ctx, |ui| {
            ui.label(
                egui::RichText::new(
                    "named locations in the song. click a row to jump. duplicate names stay separate by position and ID.",
                )
                .font(eg_mono(9.5))
                .color(EG_ASH),
            );
            ui.add_space(4.0);
            if order.is_empty() {
                ui.label(
                    egui::RichText::new("no markers yet. close this list and press + add or M to add one at the playhead.")
                        .font(eg_mono(10.0))
                        .color(EG_ASH),
                );
                return;
            }
            ui.label(
                egui::RichText::new(format!("{} locations", order.len()))
                    .font(eg_mono(9.5))
                    .color(EG_ASH),
            );
            ui.add_space(2.0);
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (row, &index) in order.iter().enumerate() {
                        let marker = &project.markers[index];
                        let tick = marker.at.ticks();
                        let name = marker_display_name(marker);
                        let position = marker_position_label(
                            tick, project.time_signature, &project.meter_changes,
                        );
                        let text = format!("{:02}  {}  {}", row + 1, position, name);
                        let is_selected = selected == Some(marker.id);
                        let response = ui
                            .selectable_label(is_selected, egui::RichText::new(text).font(eg_mono(11.0)))
                            .help("MARKER", format!("{name} · {position}. click to jump."));
                        if response.clicked() {
                            jumped = Some(marker.id);
                        }
                    }
                });
        });
    jumped
}
