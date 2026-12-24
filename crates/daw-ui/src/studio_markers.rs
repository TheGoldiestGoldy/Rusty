// SPDX-License-Identifier: GPL-3.0-or-later
// Arrangement song-marker layout, hit testing and session UI state.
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
        || studio.new_project_prompt.is_some()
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
            || studio.new_project_prompt.is_some()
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
