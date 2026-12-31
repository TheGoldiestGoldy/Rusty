// SPDX-License-Identifier: GPL-3.0-or-later
// Arrangement song markers: layout, hit testing, session UI state, the row
// with its context menu, the marker keys and the list.
// All saved data stays in Project.markers (id, musical tick, name, colour);
// visibility, selection, drag preview and the marker list live only in egui
// temporary memory and never mutate or serialize with the project.

use super::*;

const MARKER_UI_STATE_ID: &str = "ux19_03_marker_ui_state";
/// Minimum width a label needs to be worth drawing on the strip.
const MARKER_LABEL_MIN_PX: f32 = 9.0;
/// Width reserved for the flag anchor and its click padding.
pub(super) const MARKER_ANCHOR_W: f32 = 10.0;
const MARKER_FLAG_W: f32 = 7.0;

#[derive(Clone, Debug)]
pub(super) struct MarkerDragState {
    pub(super) id: u64,
    pub(super) grab_offset_px: f32,
    pub(super) lane_left: f32,
    pub(super) zoom: f32,
    pub(super) grid: ArrangeGrid,
    pub(super) snap: bool,
    pub(super) signature: TimeSignature,
    pub(super) meter_changes: Vec<(u32, TimeSignature)>,
    pub(super) preview_tick: i64,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PendingMarkerJump {
    pub(super) id: u64,
    pub(super) deadline: f64,
}

/// Identity of the project the session-only marker interaction state belongs
/// to. The path, name and track IDs change when another project is opened;
/// marker edits themselves do not change this scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MarkerProjectScope {
    pub(super) path: Option<std::path::PathBuf>,
    pub(super) name: String,
    pub(super) track_ids: Vec<u64>,
}

pub(super) fn marker_project_scope(
    path: Option<&std::path::Path>,
    project: &daw_core::Project,
) -> MarkerProjectScope {
    MarkerProjectScope {
        path: path.map(std::path::Path::to_path_buf),
        name: project.name.clone(),
        track_ids: project.tracks.iter().map(|track| track.id).collect(),
    }
}

/// Modal, text-entry, detail-editor or popup ownership blocks marker keyboard
/// commands.
pub(super) fn marker_shortcuts_blocked(studio: &Studio, ctx: &egui::Context) -> bool {
    studio.marker_rename.is_some()
        || ctx.wants_keyboard_input()
        || studio.settings.open
        || studio.show_devices
        || studio.piano_tool_dialog.is_some()
        || studio.asks_about_unsaved_work()
        || studio.midi_detail_has_keys(ctx)
        || egui::Popup::is_any_open(ctx)
}

/// Another text/dialog/detail editor surface owns the keyboard and should
/// clear marker focus. The marker rename window itself is a marker-owned text
/// surface.
pub(super) fn marker_external_keyboard_owner(studio: &Studio, ctx: &egui::Context) -> bool {
    studio.marker_rename.is_none()
        && (ctx.wants_keyboard_input()
            || studio.settings.open
            || studio.show_devices
            || studio.piano_tool_dialog.is_some()
            || studio.asks_about_unsaved_work()
            || studio.midi_detail_has_keys(ctx))
}

/// A primary or secondary press this frame, at its interaction position.
pub(super) fn marker_pointer_press(ctx: &egui::Context) -> Option<Pos2> {
    ctx.input(|input| {
        (input.pointer.primary_pressed() || input.pointer.secondary_pressed())
            .then(|| input.pointer.interact_pos())
            .flatten()
    })
}

#[derive(Clone, Debug)]
pub(super) struct MarkerUiState {
    initialized: bool,
    /// Session-only visibility. Hiding reclaims the strip height; project
    /// markers, the ruler, loop, punch and playback are untouched.
    pub(super) show: bool,
    /// Visual selection/highlight. It may be set by navigation or adding a
    /// marker, but only `focused` grants marker edit shortcuts.
    pub(super) selected: Option<u64>,
    /// Explicit marker keyboard focus, bound to the selected marker ID.
    /// Clicking a marker or navigating with comma/period while the lane is
    /// visible focuses it. Hiding the lane, leaving Arrangement, another
    /// text/dialog owner or clicking another surface clears it so stale or
    /// hidden markers never consume or execute F2/Ctrl+arrow/Ctrl+Delete.
    pub(super) focused: Option<u64>,
    pub(super) list_open: bool,
    pub(super) drag: Option<MarkerDragState>,
    last_ids: Vec<u64>,
    pub(super) rename_needs_focus: bool,
    pub(super) context_target: Option<u64>,
    /// A single click waits through egui's double-click window so a
    /// double-click rename never seeks first.
    pub(super) pending_jump: Option<PendingMarkerJump>,
    /// Project identity observed on the last Arrangement frame.
    project_scope: Option<MarkerProjectScope>,
    /// Marker lane rectangle from the previous rendered frame, used to decide
    /// pointer focus transfer before painting the current frame.
    pub(super) last_lane: Option<Rect>,
    /// Frame number of the last Arrangement render; a gap means another view
    /// such as Session owned the window in between.
    last_arrangement_frame: Option<u64>,
    /// Frame on which the rename window closed, so transient egui text focus
    /// from that window does not clear the restored marker focus.
    pub(super) rename_closed_frame: Option<u64>,
}

impl Default for MarkerUiState {
    fn default() -> Self {
        Self {
            initialized: false,
            show: true,
            selected: None,
            focused: None,
            list_open: false,
            drag: None,
            last_ids: Vec::new(),
            rename_needs_focus: false,
            context_target: None,
            pending_jump: None,
            project_scope: None,
            last_lane: None,
            last_arrangement_frame: None,
            rename_closed_frame: None,
        }
    }
}

impl MarkerUiState {
    pub(super) fn load(ctx: &egui::Context) -> Self {
        ctx.data(|data| data.get_temp::<Self>(egui::Id::new(MARKER_UI_STATE_ID)))
            .unwrap_or_default()
    }

    pub(super) fn save(&self, ctx: &egui::Context) {
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new(MARKER_UI_STATE_ID), self.clone());
        });
    }

    pub(super) fn focus_marker(&mut self, id: u64) {
        self.selected = Some(id);
        self.focused = self.show.then_some(id);
    }

    /// Clear marker interaction ownership without touching project data. The
    /// context-menu target stays until replaced or invalid so pressing a menu
    /// item (a foreground layer outside the lane) still reaches its action.
    pub(super) fn clear_marker_context(&mut self) {
        self.selected = None;
        self.focused = None;
        self.drag = None;
        self.pending_jump = None;
    }

    /// Only an explicit focused, visible, selected marker owns its edit keys.
    pub(super) fn focused_marker(&self) -> Option<u64> {
        self.show
            .then(|| self.focused.filter(|id| self.selected == Some(*id)))
            .flatten()
    }

    /// Clear stale focus when another view owned the frames since the last
    /// Arrangement paint.
    pub(super) fn begin_arrangement_frame(&mut self, ctx: &egui::Context) {
        let frame = ctx.cumulative_frame_nr();
        let resumed = self
            .last_arrangement_frame
            .is_some_and(|last| frame > last.saturating_add(1));
        self.last_arrangement_frame = Some(frame);
        if resumed {
            self.clear_marker_context();
        }
    }

    pub(super) fn rename_closed_this_frame(&self, ctx: &egui::Context) -> bool {
        self.rename_closed_frame == Some(ctx.cumulative_frame_nr())
    }

    /// Reset project-bound interaction state when the project is replaced,
    /// validate ownership, and auto-select/focus one newly added marker.
    /// `focus_new_marker` is true for the M key path; button/menu adds focus
    /// the new ID explicitly after the mutation.
    pub(super) fn observe_project(
        &mut self,
        markers: &[daw_core::Marker],
        scope: MarkerProjectScope,
        focus_new_marker: bool,
    ) {
        let ids: Vec<u64> = markers.iter().map(|marker| marker.id).collect();
        let same_project = self.project_scope.as_ref().is_none_or(|old| old == &scope);
        if !same_project {
            // Hiding/showing is a view preference; everything bound to marker
            // IDs or a rename/list gesture belongs to the replaced project.
            self.clear_marker_context();
            self.context_target = None;
            self.list_open = false;
            self.rename_needs_focus = false;
            self.last_ids = ids;
            self.project_scope = Some(scope);
            self.initialized = true;
            return;
        }
        if self.project_scope.is_none() {
            self.project_scope = Some(scope);
        }
        if self.selected.is_some_and(|id| !ids.contains(&id)) {
            self.selected = None;
            self.focused = None;
        }
        if self
            .focused
            .is_some_and(|id| self.selected != Some(id) || !ids.contains(&id))
        {
            self.focused = None;
        }
        if !self.show {
            self.focused = None;
        }
        if self.context_target.is_some_and(|id| !ids.contains(&id)) {
            self.context_target = None;
        }
        if self
            .drag
            .as_ref()
            .is_some_and(|drag| !ids.contains(&drag.id))
        {
            self.drag = None;
        }
        if self
            .pending_jump
            .is_some_and(|pending| !ids.contains(&pending.id))
        {
            self.pending_jump = None;
        }
        if !self.initialized {
            self.initialized = true;
            self.last_ids = ids;
            return;
        }
        let new_ids: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|id| !self.last_ids.contains(id))
            .collect();
        if new_ids.len() == 1 {
            let new_id = new_ids[0];
            if focus_new_marker {
                self.focus_marker(new_id);
            } else {
                self.selected = Some(new_id);
                if self.show && self.focused.is_some() {
                    self.focused = Some(new_id);
                } else {
                    self.focused = None;
                }
            }
            let added = ids.len() == self.last_ids.len().saturating_add(1);
            if added {
                self.drag = None;
            }
        }
        self.last_ids = ids;
    }
}

/// Marker strip rectangle when visible. The row sits directly below the ruler.
pub(super) fn marker_strip_rect(canvas: Rect, ruler_y: f32, visible: bool) -> Option<Rect> {
    visible.then(|| {
        Rect::from_min_size(
            Pos2::new(canvas.left(), ruler_y + TIMELINE_TOP),
            Vec2::new(canvas.width(), MARKER_STRIP_H),
        )
    })
}

/// Add-at-playhead and full marker list keys inside the row's left header.
pub(super) fn marker_row_key_rects(canvas: Rect, ruler_y: f32) -> (Rect, Rect) {
    let y = ruler_y + TIMELINE_TOP + (MARKER_STRIP_H - 18.0) / 2.0;
    let add = Rect::from_min_size(Pos2::new(canvas.left() + 92.0, y), Vec2::new(66.0, 18.0));
    let list = Rect::from_min_size(Pos2::new(canvas.left() + 164.0, y), Vec2::new(50.0, 18.0));
    (add, list)
}

pub(super) fn marker_display_name(marker: &daw_core::Marker) -> &str {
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
pub(super) fn marker_position_label(
    tick: i64,
    signature: TimeSignature,
    meter_changes: &[(u32, TimeSignature)],
) -> String {
    let tick = tick.max(0);
    let (bar, offset) = daw_core::meter::bar_and_offset_of_tick(meter_changes, signature, tick);
    let meter = daw_core::meter::meter_at(meter_changes, signature, bar);
    let valid = TimeSignature::new(meter.numerator, meter.denominator).unwrap_or_default();
    let beat_ticks = (4 * PPQ / i64::from(valid.denominator.max(1))).max(1);
    let bars = bar + 1;
    let beat = offset / beat_ticks + 1;
    let sixteenth = (offset % beat_ticks) * 4 / beat_ticks + 1;
    format!("{bars:03}.{beat}.{sixteenth}")
}

/// Time of a tick as mm:ss.cc from the project tempo map.
pub(super) fn marker_clock_label(
    tick: i64,
    tempo_map: &daw_core::TempoMap,
    sample_rate: u32,
) -> String {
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

pub(super) fn marker_readout(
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

pub(super) fn marker_x(tick: i64, lane_left: f32, zoom: f32) -> f32 {
    lane_left + tick.max(0) as f32 / PPQ as f32 * zoom
}

pub(super) fn marker_tick_from_x(x: f32, lane_left: f32, zoom: f32) -> i64 {
    let beats = (x - lane_left) / zoom.max(1.0);
    (f64::from(beats.max(0.0)) * PPQ as f64).round() as i64
}

pub(super) fn snap_marker_drag_tick(raw_tick: i64, drag: &MarkerDragState) -> i64 {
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
pub(super) fn nudge_marker_tick(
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
pub(super) fn fit_marker_label(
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
pub(super) struct MarkerStripEntry {
    pub(super) id: u64,
    pub(super) tick: i64,
    pub(super) x: f32,
    pub(super) color: daw_core::TimelineColor,
    pub(super) full_label: String,
    pub(super) label: String,
    pub(super) label_width: f32,
    pub(super) flag_rect: Rect,
    pub(super) label_rect: Rect,
    pub(super) hit_rect: Rect,
}

/// Pure marker strip layout: sorts by (tick, id), resolves overlapping labels
/// by truncating each label before the next flag anchor, and records the
/// visible flag + label hit region. Resolved by ID even with duplicate names.
pub(super) fn layout_marker_strip(
    markers: &[daw_core::Marker],
    lane: Rect,
    lane_left: f32,
    zoom: f32,
    preview: Option<(u64, i64)>,
    measure: &impl Fn(&str) -> f32,
) -> Vec<MarkerStripEntry> {
    let mut sorted: Vec<(i64, u64, String, daw_core::TimelineColor)> = markers
        .iter()
        .map(|marker| {
            let tick = preview
                .filter(|(id, _)| *id == marker.id)
                .map_or(marker.at.ticks(), |(_, tick)| tick);
            (
                tick,
                marker.id,
                marker_display_name(marker).to_string(),
                marker.color,
            )
        })
        .collect();
    sorted.sort_by_key(|entry| (entry.0, entry.1));
    let mut entries = Vec::with_capacity(sorted.len());
    for index in 0..sorted.len() {
        let (tick, id, full_label, color) = &sorted[index];
        let x = marker_x(*tick, lane_left, zoom);
        let next_x = sorted
            .get(index + 1)
            .map_or(lane.right(), |(next_tick, _, _, _)| {
                marker_x(*next_tick, lane_left, zoom)
            });
        let label_start = x + MARKER_ANCHOR_W;
        let obstacle = next_x.min(lane.right()) - 4.0;
        let max_width = (obstacle - label_start - 2.0).max(0.0);
        let label = fit_marker_label(full_label, max_width, measure);
        let label_width = if label.is_empty() {
            0.0
        } else {
            measure(&label)
        };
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
pub(super) fn hit_marker_entry(entries: &[MarkerStripEntry], pos: Pos2, lane: Rect) -> Option<u64> {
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
    let x = (anchor_x - 4.0).clamp(
        lane.left() + 2.0,
        (lane.right() - width - 2.0).max(lane.left() + 2.0),
    );
    Rect::from_min_size(
        Pos2::new(x, lane.top() + 2.0),
        Vec2::new(width, (lane.height() - 4.0).max(4.0)),
    )
}

/// Paint a full name / drag readout over the strip, clamped inside the lane.
pub(super) fn paint_marker_callout(
    painter: &egui::Painter,
    lane: Rect,
    anchor_x: f32,
    text: &str,
    color: Color32,
) {
    let galley = painter.layout_no_wrap(text.to_owned(), eg_mono(9.5), color);
    let rect = marker_callout_rect(galley.size().x + 12.0, anchor_x, lane);
    painter.rect_filled(rect, 2.0, EG_VOID);
    painter.rect_stroke(
        rect,
        2.0,
        Stroke::new(1.0_f32, EG_COBALT),
        egui::StrokeKind::Inside,
    );
    painter
        .with_clip_rect(rect.intersect(painter.clip_rect()))
        .galley(
            Pos2::new(rect.left() + 5.0, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
}

/// The accessible marker list. Works for any zoom/density, resolves markers
/// by ID even with duplicate names and is usable in read-only projects.
pub(super) fn marker_list_window(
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

/// What the marker row reads from the frame being drawn.
pub(super) struct MarkerRow<'a> {
    pub(super) canvas: Rect,
    pub(super) ruler_y: f32,
    pub(super) markers: &'a [daw_core::Marker],
    pub(super) tempo_map: &'a daw_core::TempoMap,
    pub(super) initial_meter: TimeSignature,
    pub(super) meter_changes: &'a Vec<(u32, TimeSignature)>,
    pub(super) sample_rate: u32,
    pub(super) zoom: f32,
    pub(super) grid: ArrangeGrid,
    pub(super) snap: bool,
    pub(super) editable: bool,
    /// The rename window is open, so the row takes no pointer input.
    pub(super) renaming: bool,
}

impl MarkerUiState {
    /// Draw the markers row, its keys and context menu under the ruler and
    /// return the lane's rectangle. Edits are reported in `actions`.
    pub(super) fn draw_row(
        &mut self,
        ui: &mut egui::Ui,
        painter: &egui::Painter,
        row: MarkerRow<'_>,
        error: &mut Option<String>,
        actions: &mut ArrangementActions,
    ) -> Option<Rect> {
        let canvas = row.canvas;
        let ruler_y = row.ruler_y;
        let lanes_left = canvas.left() + TRACK_HEADER_W;
        let marker_strip = marker_strip_rect(canvas, ruler_y, self.show);
        let marker_lane = marker_strip.map(|strip| {
            Rect::from_min_size(
                Pos2::new(lanes_left, strip.top()),
                Vec2::new((strip.right() - lanes_left).max(1.0), MARKER_STRIP_H),
            )
        });
        if let Some(strip) = marker_strip {
            painter.rect_filled(strip, 0.0, EG_CARBON);
            painter.rect_filled(
                Rect::from_min_size(strip.min, Vec2::new(TRACK_HEADER_W, MARKER_STRIP_H)),
                0.0,
                EG_VOID,
            );
            eg_label(
                painter,
                strip.min + Vec2::new(14.0, MARKER_STRIP_H / 2.0),
                egui::Align2::LEFT_CENTER,
                "LOCATIONS",
                EG_ASH,
            );
            painter.line_segment(
                [
                    strip.left_bottom() - Vec2::new(0.0, 0.5),
                    strip.right_bottom() - Vec2::new(0.0, 0.5),
                ],
                Stroke::new(1.0_f32, EG_LINE),
            );
            help_at(
                ui,
                Rect::from_min_size(strip.min, Vec2::new(88.0, MARKER_STRIP_H)),
                "LOCATIONS",
                "song markers are named locations in the song. add one at the playhead, drag to move, double-click to rename, or open the list for crowded songs.",
            );
            let (add_rect, list_rect) = marker_row_key_rects(canvas, ruler_y);
            let add_response = ui.scope_builder(egui::UiBuilder::new()
                        .id_salt("marker-add-key").max_rect(add_rect), |ui| {
                        ui.add_enabled_ui(row.editable, |ui| {
                            eg_key(ui, "marker_add_key", add_rect.size(), "+ ADD", false, EgKeyStyle::Toggle)
                        }).inner
                    }).inner.help("ADD MARKER (M)", if row.editable {
                        "add a marker at the playhead as a named song location. key: m."
                    } else {
                        "this project is open read-only; markers can be viewed and jumped to, not edited."
                    });
            if add_response.clicked() {
                actions.run_add_marker = true;
            }
            let list_response = ui
                .scope_builder(
                    egui::UiBuilder::new()
                        .id_salt("marker-list-key")
                        .max_rect(list_rect),
                    |ui| {
                        eg_key(
                            ui,
                            "marker_list_key",
                            list_rect.size(),
                            "LIST",
                            self.list_open,
                            EgKeyStyle::Toggle,
                        )
                    },
                )
                .inner
                .help(
                    "MARKER LIST (F4)",
                    "show every marker location in order, including crowded or overlapping ones.",
                );
            if list_response.clicked() {
                actions.open_markers_list = true;
            }
        }
        if let Some(lane) = marker_lane {
            let markers = row.markers;
            let measure = |text: &str| {
                painter
                    .layout_no_wrap(text.to_owned(), eg_mono(9.5), EG_BONE)
                    .size()
                    .x
            };
            let preview = self.drag.as_ref().map(|drag| (drag.id, drag.preview_tick));
            let entries =
                layout_marker_strip(markers, lane, lanes_left, row.zoom, preview, &measure);
            if markers.is_empty() {
                painter
                    .with_clip_rect(lane.intersect(painter.clip_rect()))
                    .text(
                        Pos2::new(lane.left() + 12.0, lane.center().y),
                        egui::Align2::LEFT_CENTER,
                        "no markers yet. press + add or M to add one at the playhead.",
                        eg_mono(9.5),
                        EG_ASH,
                    );
            }
            let marker_response = if row.renaming {
                None
            } else {
                let response = ui.interact(
                    lane,
                    egui::Id::new("arrangement_markers"),
                    Sense::click_and_drag(),
                );
                let hover = response
                    .hover_pos()
                    .and_then(|pos| hit_marker_entry(&entries, pos, lane));
                let help_text = hover
                            .and_then(|id| entries.iter().find(|entry| entry.id == id))
                            .map(|entry| format!(
                                "{} · {}. click jumps, drag moves, double-click renames, right-click: actions.",
                                entry.full_label,
                                marker_position_label(entry.tick, row.initial_meter, row.meter_changes)))
                            .unwrap_or_else(|| "named locations in the song. click a flag or label to jump. drag to move. double-click to rename. right-click: add, rename, move, delete or loop between markers.".to_owned());
                let response = response.help("SONG MARKERS", help_text);
                Some((response, hover))
            };
            let hovered_id = marker_response.as_ref().and_then(|(_, hover)| *hover);
            let marker_response = marker_response.map(|(response, _)| response);
            let lane_clip = lane.intersect(painter.clip_rect());
            for entry in &entries {
                if entry.x > lane.right() || entry.hit_rect.right() < lane.left() {
                    continue;
                }
                let color = eg_timeline_color(entry.color);
                let selected = self.selected == Some(entry.id);
                if entry.x >= lane.left() && entry.x <= lane.right() {
                    painter.line_segment(
                        [
                            Pos2::new(entry.x + 0.5, lane.top()),
                            Pos2::new(entry.x + 0.5, lane.bottom()),
                        ],
                        Stroke::new(
                            1.0_f32,
                            color.gamma_multiply(if selected { 0.95 } else { 0.55 }),
                        ),
                    );
                }
                let flag = entry.flag_rect.intersect(lane);
                if flag.width() > 0.0 {
                    painter.rect_filled(flag, 0.0, color);
                    if selected || hovered_id == Some(entry.id) {
                        painter.rect_stroke(
                            flag.expand(1.5),
                            1.0,
                            Stroke::new(1.0_f32, EG_COBALT),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
                if !entry.label.is_empty() {
                    painter.with_clip_rect(lane_clip).text(
                        Pos2::new(entry.x + MARKER_ANCHOR_W, lane.center().y),
                        egui::Align2::LEFT_CENTER,
                        &entry.label,
                        eg_mono(9.5),
                        color,
                    );
                    if selected && entry.x + MARKER_ANCHOR_W >= lane.left() {
                        let underline = Rect::from_min_max(
                            Pos2::new(entry.x + MARKER_ANCHOR_W, lane.bottom() - 2.0),
                            Pos2::new(
                                entry.x + MARKER_ANCHOR_W + entry.label_width,
                                lane.bottom() - 1.0,
                            ),
                        );
                        painter.rect_filled(underline.intersect(lane), 0.0, EG_COBALT);
                    }
                }
            }
            if let Some(drag) = &self.drag {
                if let Some(entry) = entries.iter().find(|entry| entry.id == drag.id) {
                    let text = format!(
                        "{}  {}",
                        entry.full_label,
                        marker_readout(
                            drag.preview_tick,
                            row.initial_meter,
                            row.meter_changes,
                            row.tempo_map,
                            row.sample_rate
                        )
                    );
                    paint_marker_callout(
                        painter,
                        lane,
                        entry.x,
                        &text,
                        eg_timeline_color(entry.color),
                    );
                }
            } else if let Some(id) = hovered_id.or(self.selected)
                && let Some(entry) = entries.iter().find(|entry| entry.id == id)
                && entry.label != entry.full_label
            {
                let text = format!(
                    "{}  {}",
                    entry.full_label,
                    marker_position_label(entry.tick, row.initial_meter, row.meter_changes)
                );
                paint_marker_callout(
                    painter,
                    lane,
                    entry.x,
                    &text,
                    eg_timeline_color(entry.color),
                );
            }
            if let Some(response) = &marker_response {
                if response.secondary_clicked() {
                    let target = response
                        .interact_pointer_pos()
                        .and_then(|pos| hit_marker_entry(&entries, pos, lane));
                    self.context_target = target;
                    if let Some(id) = target {
                        self.focus_marker(id);
                    }
                }
                if response.is_pointer_button_down_on()
                    && ui.input(|input| input.pointer.primary_pressed())
                {
                    match response
                        .interact_pointer_pos()
                        .and_then(|pos| hit_marker_entry(&entries, pos, lane))
                    {
                        Some(id) => {
                            self.focus_marker(id);
                            self.pending_jump = None;
                        }
                        None => self.clear_marker_context(),
                    }
                }
                let target = self
                    .context_target
                    .and_then(|id| markers.iter().find(|marker| marker.id == id));
                let head = target.map(|marker| {
                    let pos = marker_position_label(
                        marker.at.ticks(),
                        row.initial_meter,
                        row.meter_changes,
                    );
                    format!("{} · {pos}", marker_display_name(marker))
                });
                let kind = if target.is_some() {
                    "marker"
                } else {
                    "markers"
                };
                eg_context_menu(response, kind, head.as_deref().unwrap_or_default(), |ui| {
                    if let Some(marker) = target {
                        let id = marker.id;
                        let name = marker_display_name(marker);
                        if ui
                            .add_enabled(
                                row.editable,
                                EgMenuItem::new(format!("rename “{name}”")).keys("f2"),
                            )
                            .help(
                                "RENAME MARKER",
                                "change this marker's name. key: F2 for the selected marker.",
                            )
                            .clicked()
                        {
                            actions.pending_marker_rename = Some(id);
                            ui.close();
                        }
                        if ui.add_enabled(row.editable,
                                        EgMenuItem::new(format!("move “{name}” to playhead")))
                                    .help("MOVE MARKER", "move this marker to the playhead position, snapped to the grid when snap is on. key: ctrl+left / ctrl+right moves the selected marker one grid step.")
                                    .clicked() {
                                    actions.pending_marker_move_to_playhead = Some(id);
                                    ui.close();
                                }
                        if ui.add_enabled(row.editable,
                                        EgMenuItem::new(format!("delete “{name}”")).keys("ctrl+del"))
                                    .help("DELETE MARKER", "remove this marker. undo brings it back with the same ID, name and position. key: ctrl+delete removes the selected marker.")
                                    .clicked() {
                                    actions.pending_marker_delete = Some(id);
                                    ui.close();
                                }
                        eg_menu_rule(ui);
                    }
                    if ui
                        .add_enabled(
                            row.editable,
                            EgMenuItem::new("add marker at playhead").keys("m"),
                        )
                        .help("ADD MARKER", "add a marker at the playhead. key: m.")
                        .clicked()
                    {
                        actions.run_add_marker = true;
                        ui.close();
                    }
                    if ui.add(EgMenuItem::new("loop between markers"))
                                .help("LOOP BETWEEN MARKERS", "set the loop bracket between the two markers surrounding the playhead. rejected before the first or after the last marker.")
                                .clicked() {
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
                if response.double_clicked() {
                    self.pending_jump = None;
                    if let Some(pos) = response.interact_pointer_pos()
                        && let Some(id) = hit_marker_entry(&entries, pos, lane)
                    {
                        self.focus_marker(id);
                        if row.editable {
                            actions.pending_marker_rename = Some(id);
                        } else {
                            *error = Some("this project is open read-only".into());
                        }
                    }
                } else if response.clicked()
                    && let Some(pos) = response.interact_pointer_pos()
                    && let Some(id) = hit_marker_entry(&entries, pos, lane)
                {
                    self.focus_marker(id);
                    let now = ui.ctx().input(|input| input.time);
                    self.pending_jump = Some(PendingMarkerJump {
                        id,
                        deadline: now + MIDI_LANE_DOUBLE_CLICK_DELAY,
                    });
                    repaint::after(
                        ui.ctx(),
                        Duration::from_secs_f64(MIDI_LANE_DOUBLE_CLICK_DELAY),
                    );
                }
                if response.drag_started_by(egui::PointerButton::Primary) {
                    let press = ui
                        .input(|input| input.pointer.press_origin())
                        .or(response.interact_pointer_pos());
                    if let Some(press) = press
                        && let Some(id) = hit_marker_entry(&entries, press, lane)
                        && let Some(marker) = markers.iter().find(|marker| marker.id == id)
                    {
                        self.focus_marker(id);
                        self.pending_jump = None;
                        if row.editable {
                            let origin_x = marker_x(marker.at.ticks(), lanes_left, row.zoom);
                            self.drag = Some(MarkerDragState {
                                id,
                                grab_offset_px: press.x - origin_x,
                                lane_left: lanes_left,
                                zoom: row.zoom,
                                grid: row.grid,
                                snap: row.snap,
                                signature: row.initial_meter,
                                meter_changes: row.meter_changes.clone(),
                                preview_tick: marker.at.ticks(),
                            });
                            ui.ctx().request_repaint();
                        } else if error.is_none() {
                            *error = Some("this project is open read-only".into());
                        }
                    }
                }
                if response.dragged_by(egui::PointerButton::Primary)
                    && let (Some(drag), Some(pos)) =
                        (self.drag.as_mut(), response.interact_pointer_pos())
                {
                    let raw =
                        marker_tick_from_x(pos.x - drag.grab_offset_px, drag.lane_left, drag.zoom);
                    let snapped = snap_marker_drag_tick(raw, drag);
                    if snapped != drag.preview_tick {
                        drag.preview_tick = snapped;
                        ui.ctx().request_repaint();
                    }
                }
                if response.drag_stopped_by(egui::PointerButton::Primary)
                    && let Some(drag) = self.drag.take()
                {
                    self.focus_marker(drag.id);
                    actions.pending_marker_move = Some((drag.id, drag.preview_tick));
                }
            }
        }
        marker_lane
    }
}

impl Studio {
    /// Settle marker focus before the Arrangement draws. Returns this frame's
    /// pointer press.
    pub(super) fn begin_marker_frame(
        &mut self,
        ctx: &egui::Context,
        marker_ui: &mut MarkerUiState,
    ) -> Option<Pos2> {
        marker_ui.begin_arrangement_frame(ctx);
        let marker_wants_keyboard = ctx.wants_keyboard_input();
        let marker_modal_open = self.settings.open
            || self.show_devices
            || self.piano_tool_dialog.is_some()
            || self.asks_about_unsaved_work();
        let marker_add_key = !marker_wants_keyboard
            && !marker_modal_open
            && ctx.input(|input| input.key_pressed(egui::Key::M) && !input.modifiers.command);
        let marker_scope = marker_project_scope(self.project_path.as_deref(), &self.project);
        marker_ui.observe_project(&self.project.markers, marker_scope, marker_add_key);
        let marker_press = marker_pointer_press(ctx);
        if let Some(pos) = marker_press
            && self.marker_rename.is_none()
            && (!marker_ui.show || marker_ui.last_lane.is_none_or(|lane| !lane.contains(pos)))
        {
            marker_ui.clear_marker_context();
        }
        if marker_external_keyboard_owner(self, ctx) && !marker_ui.rename_closed_this_frame(ctx) {
            marker_ui.clear_marker_context();
        }
        if !marker_ui.show {
            marker_ui.clear_marker_context();
        }
        marker_press
    }

    /// Escape, a pending click-to-jump and the marker keys.
    pub(super) fn marker_input(&mut self, ui: &mut egui::Ui, marker_ui: &mut MarkerUiState) {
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
                repaint::after(
                    ui.ctx(),
                    Duration::from_secs_f64((pending.deadline - marker_now).max(0.0)),
                );
            } else if !ui.ctx().input(|input| input.pointer.primary_down()) {
                marker_ui.pending_jump = None;
                if let Some(tick) = self
                    .project
                    .markers
                    .iter()
                    .find(|marker| marker.id == pending.id)
                    .map(|marker| marker.at.ticks())
                {
                    marker_ui.selected = Some(pending.id);
                    self.jump_to_marker_tick(tick);
                    if !self.audio_take_active()
                        && let Some(name) = self
                            .project
                            .markers
                            .iter()
                            .find(|marker| marker.id == pending.id)
                            .map(|marker| marker_display_name(marker).to_string())
                    {
                        let readout = marker_readout(
                            tick,
                            self.project.time_signature,
                            &self.project.meter_changes,
                            &self.project.tempo_map,
                            self.sample_rate,
                        );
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
            let mut on_tick: Vec<&daw_core::Marker> = self
                .project
                .markers
                .iter()
                .filter(|marker| marker.at.ticks() == tick)
                .collect();
            on_tick.sort_by_key(|marker| marker.id);
            let picked = marker_ui
                .selected
                .and_then(|id| on_tick.iter().find(|marker| marker.id == id).copied())
                .or_else(|| on_tick.first().copied());
            if let Some(marker) = picked
                && marker_ui.show
            {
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
                ui.ctx().input_mut(|input| {
                    (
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
                    )
                });
            if key_f6 {
                marker_ui.show = !marker_ui.show;
                marker_ui.clear_marker_context();
                self.status = if marker_ui.show {
                    "markers shown".into()
                } else {
                    "markers hidden".into()
                };
                ui.ctx().request_repaint();
            }
            if key_f4 {
                marker_ui.list_open = true;
            }
            if let Some(id) = marker_focus_id
                && let Some(marker) = self
                    .project
                    .markers
                    .iter()
                    .find(|marker| marker.id == id)
                    .cloned()
            {
                if key_f2 {
                    self.begin_marker_rename(id, marker_ui);
                }
                if key_left || key_right {
                    let direction = if key_left { -1 } else { 1 };
                    let target = nudge_marker_tick(
                        marker.at.ticks(),
                        direction,
                        self.project.time_signature,
                        &self.project.meter_changes,
                        self.effective_arrange_grid(),
                    );
                    self.move_marker(id, target);
                }
                if key_delete && self.delete_marker(id) {
                    marker_ui.clear_marker_context();
                }
            }
        }
    }

    /// The marker list window, when open. Clicking a row jumps to it.
    pub(super) fn marker_list(&mut self, ctx: &egui::Context, marker_ui: &mut MarkerUiState) {
        if marker_ui.list_open {
            let mut open = marker_ui.list_open;
            let jumped = marker_list_window(ctx, &self.project, marker_ui.selected, &mut open);
            marker_ui.list_open = open;
            if let Some(id) = jumped {
                let tick = self
                    .project
                    .markers
                    .iter()
                    .find(|marker| marker.id == id)
                    .map(|marker| marker.at.ticks());
                if let Some(tick) = tick {
                    marker_ui.focus_marker(id);
                    marker_ui.drag = None;
                    marker_ui.pending_jump = None;
                    self.jump_to_marker_tick(tick);
                    if !self.audio_take_active()
                        && let Some(name) = self
                            .project
                            .markers
                            .iter()
                            .find(|marker| marker.id == id)
                            .map(|marker| marker_display_name(marker).to_string())
                    {
                        let readout = marker_readout(
                            tick,
                            self.project.time_signature,
                            &self.project.meter_changes,
                            &self.project.tempo_map,
                            self.sample_rate,
                        );
                        self.status = format!("marker {name} · {readout}");
                    }
                    ctx.request_repaint();
                }
            }
        }
    }
}
