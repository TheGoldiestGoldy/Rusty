// SPDX-License-Identifier: GPL-3.0-or-later
// Piano-roll lane area under the note grid: one resizable lane that shows
// VELOCITY (the default) or a controller lane (pitch bend, mod wheel,
// expression, sustain, aftertouch or any CC). Original drawing and editing
// code; every gesture previews on a working copy and commits on release, so
// one gesture is one undo step.

use super::*;

pub(super) const LANE_HEIGHT_DEFAULT: f32 = 90.0;
pub(super) const LANE_HEIGHT_MIN: f32 = 48.0;
pub(super) const LANE_HEIGHT_MAX: f32 = 320.0;
pub(super) const LANE_GRIP_H: f32 = 7.0;
pub(super) const LANE_HEADER_H: f32 = 30.0;
/// Below this editor width the velocity tools move into a local `TOOLS`
/// menu so the lane selector and DRAW stay on screen at 1280 px.
const LANE_TOOLS_INLINE_MIN_WIDTH: f32 = 1200.0;
/// Horizontal spread between stems of notes that start together (chords).
const CHORD_SPREAD_PX: f32 = 4.0;
/// Pencil resolution on controller lanes: 1/64 note.
const CC_PAINT_TICKS: i64 = PPQ / 16;

/// Which lane the area shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum PianoLane {
    #[default]
    Velocity,
    Controller(ControllerTarget),
}

/// How the current controller gesture edits its working copy.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum CcGesture {
    /// Dragging the point at this index of the working copy.
    Point(usize),
    /// Pencil sweep; `last` is the previous pointer sample (tick, value).
    Paint { last: (i64, f32) },
    /// Shift-drag line from `from`, applied over `base` each frame.
    Line {
        from: (i64, f32),
        base: ControllerLane,
    },
}

/// A gesture in progress in the lane area. Velocity gestures keep a preview
/// list of (note index, velocity); nothing touches the project until release.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum LaneGesture {
    /// One stem dragged; every selected note follows (relative, or scaled
    /// with Alt). `units_per_px` converts vertical motion to velocity.
    Stems {
        anchor: PianoNoteId,
        origin_y: f32,
        scale: bool,
        base: Vec<(PianoNoteId, u8)>,
        units_per_px: f32,
        preview: Vec<(PianoNoteId, u8)>,
    },
    /// Pencil sweep: notes under the pointer take the pointer's height.
    Paint {
        last: Pos2,
        preview: BTreeMap<PianoNoteId, u8>,
    },
    /// Shift-drag ramp across the notes it spans.
    Ramp {
        from: Pos2,
        preview: Vec<(PianoNoteId, u8)>,
    },
    Controller {
        lane: ControllerLane,
        mode: CcGesture,
    },
}

impl LaneGesture {
    /// Update a stem drag for the pointer at height `y`.
    pub(super) fn drag_stems(&mut self, y: f32) {
        if let Self::Stems {
            anchor,
            origin_y,
            scale,
            base,
            units_per_px,
            preview,
        } = self
        {
            let delta = (*origin_y - y) * *units_per_px;
            *preview = if *scale {
                let start = base
                    .iter()
                    .find(|b| b.0 == *anchor)
                    .map_or(100.0, |b| f32::from(b.1))
                    .max(1.0);
                velocities_scaled(base, (start + delta).max(1.0) / start)
            } else {
                velocities_offset(base, delta)
            };
        }
    }

    pub(super) fn velocity_preview(&self) -> Option<BTreeMap<PianoNoteId, u8>> {
        match self {
            Self::Stems { preview, .. } | Self::Ramp { preview, .. } => {
                Some(preview.iter().copied().collect())
            }
            Self::Paint { preview, .. } => Some(preview.clone()),
            Self::Controller { .. } => None,
        }
    }
}

use daw_core::note_tools::{
    velocities_contrast, velocities_offset, velocities_ramp, velocities_random, velocities_scaled,
};

// --------------------------------------------------------- stem hit-testing

/// One velocity stem: the note it belongs to and its x on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Stem<Id> {
    pub(super) index: Id,
    pub(super) x: f32,
    pub(super) tick: i64,
}

/// Stems for every unmuted note. Notes that start on the same tick (a chord)
/// are spread a few pixels apart, lowest pitch on the left, so each stem
/// can be grabbed on its own.
fn velocity_stems<'a, Id: Copy + Ord>(
    notes: impl Iterator<Item = (Id, &'a MidiNote)>,
    x_of: impl Fn(i64) -> f32,
) -> Vec<Stem<Id>> {
    let mut order: Vec<_> = notes.filter(|(_, note)| !note.muted).collect();
    order.sort_by_key(|&(id, note)| (note.start, note.pitch, id));
    let mut stems = Vec::with_capacity(order.len());
    for chord in order.chunk_by(|a, b| a.1.start == b.1.start) {
        let tick = chord[0].1.start.ticks();
        for (k, &(index, _)) in chord.iter().enumerate() {
            let offset = (k as f32 - (chord.len() as f32 - 1.0) * 0.5) * CHORD_SPREAD_PX;
            stems.push(Stem {
                index,
                x: x_of(tick) + offset,
                tick,
            });
        }
    }
    stems
}

/// The stem under the pointer. Within `tolerance` px horizontally, the
/// closest stem wins, with the head height as a tie-breaker so a chord's
/// stems are told apart; a note already selected in the grid wins ties.
fn stem_at<Id: Copy + Ord>(
    stems: &[Stem<Id>],
    pos: Pos2,
    tolerance: f32,
    head_y: impl Fn(Id) -> f32,
    selection: &BTreeSet<Id>,
) -> Option<Id> {
    stems
        .iter()
        .filter(|stem| (stem.x - pos.x).abs() <= tolerance)
        .map(|stem| {
            let dx = (stem.x - pos.x).abs();
            let dy = (head_y(stem.index) - pos.y).abs();
            let bonus = if selection.contains(&stem.index) {
                tolerance * 0.75
            } else {
                0.0
            };
            (stem.index, dx + dy * 0.05 - bonus)
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(index, _)| index)
}

/// Notes whose stems lie between two pointer samples take the height of the
/// straight line joining them, so a fast sweep never skips a note.
fn sweep_velocities<Id: Copy>(
    stems: &[Stem<Id>],
    from: Pos2,
    to: Pos2,
    velocity_of_y: impl Fn(f32) -> u8,
) -> Vec<(Id, u8)> {
    let (lo, hi) = (from.x.min(to.x) - 1.5, from.x.max(to.x) + 1.5);
    stems
        .iter()
        .filter(|stem| stem.x >= lo && stem.x <= hi)
        .map(|stem| {
            let span = to.x - from.x;
            let y = if span.abs() < 0.5 {
                to.y
            } else {
                from.y + (to.y - from.y) * ((stem.x - from.x) / span).clamp(0.0, 1.0)
            };
            (stem.index, velocity_of_y(y))
        })
        .collect()
}

/// Index of the controller point within `radius` px of the pointer.
fn cc_point_at(
    lane: &ControllerLane,
    pos: Pos2,
    radius: f32,
    x_of: impl Fn(i64) -> f32,
    y_of: impl Fn(f32) -> f32,
) -> Option<usize> {
    lane.points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            (
                i,
                (x_of(p.time.ticks()) - pos.x).abs(),
                (y_of(p.value) - pos.y).abs(),
            )
        })
        .filter(|(_, dx, dy)| *dx <= radius && *dy <= radius * 1.6)
        .min_by(|a, b| (a.1 + a.2 * 0.5).total_cmp(&(b.1 + b.2 * 0.5)))
        .map(|(i, ..)| i)
}

/// The lane area's own state: which lane shows, its size, the gesture in
/// progress and the velocity tool settings.
pub(super) struct PianoLaneState {
    lane: PianoLane,
    height: f32,
    draw: bool,
    /// Keyed by the clip that owns the gesture.
    gesture: Option<(u64, LaneGesture)>,
    pub(super) preview_refused: bool,
    /// Notes the refused preview addresses, as they were when it was refused.
    pub(super) refused_notes: Vec<(u64, Vec<MidiNote>)>,
    cc_custom: u8,
    vel_set: u8,
    vel_random: (u8, u8),
    vel_seed: u64,
}

impl Default for PianoLaneState {
    fn default() -> Self {
        Self {
            lane: PianoLane::Velocity,
            height: LANE_HEIGHT_DEFAULT,
            draw: false,
            gesture: None,
            preview_refused: false,
            refused_notes: Vec::new(),
            cc_custom: 74,
            vel_set: 100,
            vel_random: (60, 120),
            vel_seed: 1,
        }
    }
}

impl PianoLaneState {
    pub(super) fn height(&self) -> f32 {
        self.height
    }

    /// A new project drops the gesture only; the lane settings stay.
    pub(super) fn reset_for_project(&mut self) {
        self.cancel_gesture();
        self.preview_refused = false;
    }

    pub(super) fn cancel_gesture(&mut self) {
        self.gesture = None;
        // Every discard passes here; do not keep a replaced project's notes.
        self.refused_notes = Vec::new();
    }

    pub(super) fn gesture_affects_clip(&self, target: u64) -> bool {
        self.gesture
            .as_ref()
            .is_some_and(|(owner, gesture)| match gesture {
                LaneGesture::Stems { preview, .. } | LaneGesture::Ramp { preview, .. } => {
                    *owner == target || preview.iter().any(|(id, _)| id.clip == target)
                }
                LaneGesture::Paint { preview, .. } => {
                    *owner == target || preview.keys().any(|id| id.clip == target)
                }
                LaneGesture::Controller { .. } => false,
            })
    }

    pub(super) fn edit_for_clip(&self, target: u64) -> Option<PianoEdit> {
        if !self.gesture_affects_clip(target) {
            return None;
        }
        let (_, gesture) = self.gesture.as_ref()?;
        match gesture {
            LaneGesture::Stems { preview, .. } | LaneGesture::Ramp { preview, .. } => {
                Some(PianoEdit::Velocities(preview.clone()))
            }
            LaneGesture::Paint { preview, .. } => Some(PianoEdit::Velocities(
                preview.iter().map(|(&id, &value)| (id, value)).collect(),
            )),
            LaneGesture::Controller { .. } => None,
        }
    }

    pub(super) fn take_edit_for_clip(&mut self, target: u64) -> Option<(u64, PianoEdit)> {
        if !self.gesture_affects_clip(target) {
            return None;
        }
        let (clip, gesture) = self.gesture.take()?;
        let edit = match gesture {
            LaneGesture::Stems { preview, .. } | LaneGesture::Ramp { preview, .. } => {
                PianoEdit::Velocities(preview)
            }
            LaneGesture::Paint { preview, .. } => {
                PianoEdit::Velocities(preview.into_iter().collect())
            }
            LaneGesture::Controller { lane, .. } => PianoEdit::Controller(lane),
        };
        Some((clip, edit))
    }

    /// Velocities the gesture on this clip is previewing.
    pub(super) fn velocity_preview(&self, clip_id: u64) -> BTreeMap<PianoNoteId, u8> {
        self.gesture
            .as_ref()
            .filter(|(id, _)| *id == clip_id)
            .and_then(|(_, gesture)| gesture.velocity_preview())
            .unwrap_or_default()
    }

    /// Starts an Alt-drag of velocities on a note in the grid.
    pub(super) fn begin_note_stems(
        &mut self,
        clip_id: u64,
        anchor: PianoNoteId,
        origin_y: f32,
        base: Vec<(PianoNoteId, u8)>,
    ) {
        self.gesture = Some((
            clip_id,
            LaneGesture::Stems {
                anchor,
                origin_y,
                scale: false,
                preview: base.clone(),
                base,
                units_per_px: 0.5,
            },
        ));
    }

    /// Whether a grid Alt-drag (not a lane stem) is anchored on this note.
    pub(super) fn drags_note_stems(&self, note: PianoNoteId) -> bool {
        matches!(self.gesture.as_ref(),
            Some((_, LaneGesture::Stems { anchor, units_per_px, .. }))
                if *anchor == note && *units_per_px == 0.5)
    }

    /// Moves the dragged velocities to the pointer and returns the preview.
    pub(super) fn drag_note_stems(&mut self, y: f32) -> BTreeMap<PianoNoteId, u8> {
        self.gesture
            .as_mut()
            .and_then(|(_, gesture)| {
                gesture.drag_stems(y);
                gesture.velocity_preview()
            })
            .unwrap_or_default()
    }

    pub(super) fn gesture(&self) -> Option<&(u64, LaneGesture)> {
        self.gesture.as_ref()
    }

    pub(super) fn set_gesture(&mut self, clip_id: u64, gesture: LaneGesture) {
        self.gesture = Some((clip_id, gesture));
    }
}

impl Studio {
    /// Notes the velocity tools act on: the selection, or every note when
    /// nothing is selected.
    pub(super) fn velocity_targets(
        &self,
        notes: &BTreeMap<PianoNoteId, MidiNote>,
    ) -> Vec<(PianoNoteId, u8)> {
        notes
            .iter()
            .filter(|(id, note)| {
                !note.muted
                    && (self.piano_selection.is_empty() || self.piano_selection.contains(id))
            })
            .map(|(&id, note)| (id, note.velocity))
            .collect()
    }

    pub(super) fn select_note(&mut self, id: PianoNoteId, additive: bool) {
        self.piano_note_owned = true;
        if !additive {
            // A plain click starts a fresh selection and derives its extent
            // from the selected notes unless a box drag records a span.
            self.piano_span = None;
            self.piano_selection.clear();
            self.piano_selection.insert(id);
            self.piano_selected = Some(id);
            return;
        }
        if self.piano_selection.remove(&id) {
            self.piano_selected = self.piano_selection.first().copied();
            if self.piano_selection.is_empty() {
                self.piano_selected = None;
                self.piano_span = None;
            }
        } else {
            self.piano_selection.insert(id);
            self.piano_selected = Some(id);
            // An edge-crossing note lies partly inside the retained area and
            // keeps its original band. A genuinely separate note outside the
            // band expands the phrase so it never falls beyond its extent.
            if let Some(existing) = self.piano_span
                && let Some(note) = self.piano_note_extent(id)
                && !(note.start < existing.end && note.end > existing.start)
            {
                self.piano_span = Some(PianoSpan {
                    start: existing.start.min(note.start),
                    end: existing.end.max(note.end),
                });
            }
        }
    }

    fn select_all_piano_notes(&mut self, notes: &BTreeMap<PianoNoteId, MidiNote>) {
        self.piano_selection = notes.keys().copied().collect();
        self.piano_selected = self.piano_selection.first().copied();
        self.piano_span = None;
        self.piano_keyboard_focus = true;
        self.piano_note_owned = true;
        self.edit_focus = EditFocus::Clips;
    }

    /// Track that owns the clip, for its pitch-bend range.
    pub(super) fn clip_track_id(&self, clip_id: u64) -> Option<u64> {
        self.project
            .tracks
            .iter()
            .find(|track| track.all_clips().any(|clip| clip.id == clip_id))
            .map(|track| track.id)
    }

    /// Lane selector, tools and the lane itself. `origin_x` is the screen x
    /// of the clip's tick 0 in the grid above (already scrolled), `view` the
    /// grid's visible rect, so the lane lines up note for note.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn piano_lane_area(
        &mut self,
        ui: &mut egui::Ui,
        clip: &Clip,
        roll: &PianoRoll,
        playhead: Option<i64>,
        origin_x: f32,
        px_beat: f32,
        view: Rect,
        finish_velocity: &mut bool,
    ) -> Option<PianoEdit> {
        let ClipKind::Midi(midi) = &clip.kind else {
            return None;
        };
        let mut edit: Option<PianoEdit> = None;
        let notes = &roll.notes;
        let lane_kind = self.piano_lanes.lane;
        // The lane can be inside a horizontally scrollable editor, so its
        // local available width may exceed the actual window. Use the content
        // viewport for the inline/menu decision or narrow windows get the
        // supposedly compact layout only after scrolling.
        let tools_inline = ui.ctx().content_rect().width() >= LANE_TOOLS_INLINE_MIN_WIDTH;

        // ---- resize grip
        let (grip, grip_response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), LANE_GRIP_H), Sense::drag());
        let grip_response = grip_response
            .on_hover_cursor(egui::CursorIcon::ResizeVertical)
            .on_hover_text("drag to make the lane taller or shorter");
        if grip_response.dragged() {
            self.piano_lanes.height = (self.piano_lanes.height - grip_response.drag_delta().y)
                .clamp(LANE_HEIGHT_MIN, LANE_HEIGHT_MAX);
        }
        let grip_color = if grip_response.hovered() || grip_response.dragged() {
            EG_EMBER
        } else {
            EG_LINE2
        };
        for dx in [-8.0, 0.0, 8.0] {
            ui.painter().circle_filled(
                Pos2::new(grip.center().x + dx, grip.center().y),
                1.4,
                grip_color,
            );
        }

        // ---- header: lane selector and tools
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().interact_size.x = 28.0;
            ui.label(egui::RichText::new("LANE").font(eg_mono(9.0)).color(EG_ASH));
            let mut lanes: Vec<PianoLane> = vec![PianoLane::Velocity];
            lanes.extend(COMMON_CONTROLLERS.iter().map(|t| PianoLane::Controller(*t)));
            for lane in &midi.controllers {
                let entry = PianoLane::Controller(lane.target);
                if !lanes.contains(&entry) { lanes.push(entry); }
            }
            if let PianoLane::Controller(target) = lane_kind
                && !lanes.contains(&lane_kind) {
                lanes.push(PianoLane::Controller(target));
            }
            for lane in lanes {
                let label = match lane {
                    PianoLane::Velocity => "VELOCITY".to_string(),
                    PianoLane::Controller(ControllerTarget::PitchBend) => "PITCH BEND".into(),
                    PianoLane::Controller(ControllerTarget::ChannelPressure) => "AFTERTOUCH".into(),
                    PianoLane::Controller(ControllerTarget::Cc(1)) => "MOD CC1".into(),
                    PianoLane::Controller(ControllerTarget::Cc(11)) => "EXPR CC11".into(),
                    PianoLane::Controller(ControllerTarget::Cc(64)) => "SUSTAIN CC64".into(),
                    PianoLane::Controller(ControllerTarget::Cc(n)) => format!("CC{n}"),
                };
                let width = label.chars().count() as f32 * 6.8 + 22.0;
                let hover = match lane {
                    PianoLane::Velocity => "show note velocities: how hard each note is struck".to_string(),
                    PianoLane::Controller(target) => format!("show the {} lane of this clip", target.label()),
                };
                let response = eg_key(ui, ("piano-lane", label.as_str()), Vec2::new(width, 22.0),
                    &label, self.piano_lanes.lane == lane, EgKeyStyle::Toggle)
                    .on_hover_text(hover);
                // A small ember mark under a key whose lane holds data.
                if let PianoLane::Controller(target) = lane
                    && midi.controller(target).is_some_and(|l| !l.points.is_empty()) {
                    ui.painter().rect_filled(Rect::from_min_size(
                        Pos2::new(response.rect.left() + 5.0, response.rect.bottom() - 4.0),
                        Vec2::new(8.0, 2.0)), 1.0, EG_EMBER);
                }
                if response.clicked() {
                    self.piano_lanes.lane = lane;
                    self.piano_lanes.gesture = None;
                }
            }
            let mut custom = self.piano_lanes.cc_custom;
            let combo = egui::ComboBox::from_id_salt("piano_lane_cc")
                .selected_text(egui::RichText::new(format!("CC {custom}")).font(eg_mono(11.0)))
                .width(62.0)
                .show_ui(ui, |ui| { eg_menu_body(ui);
                    for cc in 0..=127_u8 {
                        let name = ControllerTarget::Cc(cc).label();
                        let used = midi.controller(ControllerTarget::Cc(cc)).is_some();
                        let text = if used { format!("{name}  •") } else { name };
                        if ui.selectable_value(&mut custom, cc, text).clicked() {
                            self.piano_lanes.lane = PianoLane::Controller(ControllerTarget::Cc(cc));
                            self.piano_lanes.gesture = None;
                        }
                    }
                });
            combo.response.on_hover_text("pick any controller number 0 to 127 to show its lane");
            self.piano_lanes.cc_custom = custom;
            ui.add_space(EG_GRID);
            if eg_key(ui, "piano-lane-draw", Vec2::new(50.0, 22.0), "DRAW", self.piano_lanes.draw,
                EgKeyStyle::Toggle)
                .on_hover_text("pencil: every drag in the lane paints values, even when it starts on a stem or point")
                .clicked() {
                self.piano_lanes.draw = !self.piano_lanes.draw;
            }
            ui.add_space(EG_GRID);
            match self.piano_lanes.lane {
                PianoLane::Velocity => {
                    if tools_inline {
                        edit = self.velocity_tools(ui, notes);
                    } else {
                        ui.menu_button(eg_legend("LANE TOOLS"), |ui| { eg_menu_body(ui);
                            ui.set_min_width(250.0);
                            edit = self.velocity_tools(ui, notes);
                        }).response.help("VELOCITY TOOLS",
                            "set, scale, randomise, ramp, compress or expand every note or the selection.");
                    }
                }
                PianoLane::Controller(target) => {
                    if eg_key(ui, "piano-lane-clear", Vec2::new(58.0, 22.0), "CLEAR", false,
                        EgKeyStyle::Toggle)
                        .on_hover_text("remove every point from this lane")
                        .clicked() && midi.controller(target).is_some() {
                        edit = Some(PianoEdit::Controller(ControllerLane::new(target)));
                    }
                    if target == ControllerTarget::PitchBend
                        && let Some(track_id) = self.clip_track_id(clip.id) {
                        ui.add_space(EG_GRID);
                        ui.label(egui::RichText::new("RANGE ±").font(eg_mono(9.0)).color(EG_ASH));
                        let current = self.project.tracks.iter().find(|t| t.id == track_id)
                            .map_or(2, |t| t.pitch_bend_range);
                        let mut range = current;
                        let response = ui.add(egui::DragValue::new(&mut range).range(1..=48)
                            .suffix(" st").speed(0.1))
                            .on_hover_text("pitch-bend range of this track in semitones; full wheel bends this far");
                        if range != current && let Some(track) = self.project.track_mut(track_id) {
                            track.pitch_bend_range = range;
                            self.dirty = true;
                        }
                        if response.drag_stopped() || response.lost_focus() {
                            self.restart_for_edit();
                        }
                    }
                }
            }
        });

        // ---- the lane
        let lane_h = self
            .piano_lanes
            .height
            .clamp(LANE_HEIGHT_MIN, LANE_HEIGHT_MAX)
            .min((ui.available_height() - 4.0).max(LANE_HEIGHT_MIN));
        let (lane_rect, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width().max(240.0), lane_h),
            Sense::click_and_drag(),
        );
        let painter = ui.painter_at(lane_rect);
        painter.rect_filled(lane_rect, 0.0, EG_VOID);
        let data = Rect::from_min_max(
            Pos2::new(
                (lane_rect.left() + PIANO_KEY_W).max(view.left() + PIANO_KEY_W.min(view.width())),
                lane_rect.top(),
            ),
            Pos2::new(
                lane_rect
                    .right()
                    .min(view.right().max(lane_rect.left() + PIANO_KEY_W + 40.0)),
                lane_rect.bottom(),
            ),
        );
        let top = lane_rect.top() + 7.0;
        let bottom = lane_rect.bottom() - 5.0;
        let x_of = |tick: i64| origin_x + tick as f32 / PPQ as f32 * px_beat;
        let tick_of = |x: f32| ((x - origin_x) / px_beat * PPQ as f32).round() as i64;
        let norm_of = |y: f32| ((bottom - y) / (bottom - top).max(1.0)).clamp(0.0, 1.0);
        let y_of = |norm: f32| bottom - norm.clamp(0.0, 1.0) * (bottom - top);
        let data_painter = painter.with_clip_rect(data);

        // Grid: value guides, bar and beat lines, the clip end.
        for f in [0.25, 0.5, 0.75, 1.0] {
            data_painter.line_segment(
                [
                    Pos2::new(data.left(), y_of(f)),
                    Pos2::new(data.right(), y_of(f)),
                ],
                Stroke::new(1.0_f32, if f == 1.0 { EG_LINE2 } else { EG_LINE }),
            );
        }
        let bar_ticks = self.bar_ticks().max(1);
        let first_beat = (tick_of(data.left()).max(0) / PPQ).max(0);
        let last_beat = tick_of(data.right()) / PPQ + 1;
        for beat in first_beat..=last_beat {
            let x = x_of(beat * PPQ).round() + 0.5;
            let bar = (beat * PPQ) % bar_ticks == 0;
            data_painter.line_segment(
                [Pos2::new(x, top), Pos2::new(x, bottom)],
                Stroke::new(
                    1.0_f32,
                    if bar {
                        EG_LINE2
                    } else {
                        Color32::from_rgb(20, 20, 22)
                    },
                ),
            );
        }
        let end_x = x_of(match lane_kind {
            PianoLane::Velocity => roll.span,
            PianoLane::Controller(_) => roll.active_offset().saturating_add(clip.duration.ticks()),
        });
        if end_x < data.right() {
            data_painter.rect_filled(
                Rect::from_min_max(Pos2::new(end_x, lane_rect.top()), data.max),
                0.0,
                Color32::from_black_alpha(150),
            );
        }
        painter.line_segment(
            [
                Pos2::new(lane_rect.left(), lane_rect.top() + 0.5),
                Pos2::new(lane_rect.right(), lane_rect.top() + 0.5),
            ],
            Stroke::new(1.0_f32, EG_LINE2),
        );

        let modifiers = ui.input(|i| i.modifiers);
        let pointer = response.interact_pointer_pos().or(response.hover_pos());
        let mut readout: Option<String> = None;
        let gesture_here = self
            .piano_lanes
            .gesture
            .as_ref()
            .filter(|(id, _)| *id == clip.id)
            .map(|(_, g)| g.clone());

        match lane_kind {
            PianoLane::Velocity => {
                let stems = velocity_stems(notes.iter().map(|(&id, note)| (id, note)), x_of);
                let preview = gesture_here
                    .as_ref()
                    .and_then(LaneGesture::velocity_preview)
                    .unwrap_or_default();
                let velocity_of = |index: PianoNoteId| {
                    preview
                        .get(&index)
                        .copied()
                        .unwrap_or_else(|| notes.get(&index).map_or(100, |n| n.velocity))
                };
                let head_y = |index: PianoNoteId| y_of(f32::from(velocity_of(index)) / 127.0);
                let vel_of_y = |y: f32| velocity_from_lane_y(y, top, bottom);

                if response.drag_started()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    // egui reports the drag after the threshold; use the press.
                    let press = pos - response.total_drag_delta().unwrap_or(Vec2::ZERO);
                    let hit = stem_at(&stems, press, 6.0, head_y, &self.piano_selection);
                    let gesture = if modifiers.shift {
                        LaneGesture::Ramp {
                            from: press,
                            preview: Vec::new(),
                        }
                    } else if let (Some(anchor), false) = (hit, self.piano_lanes.draw) {
                        if !self.piano_selection.contains(&anchor) {
                            self.select_note(anchor, false);
                        } else {
                            self.piano_selected = Some(anchor);
                        }
                        let base = self.velocity_targets(notes);
                        LaneGesture::Stems {
                            anchor,
                            origin_y: press.y,
                            scale: modifiers.alt,
                            preview: base.clone(),
                            base,
                            units_per_px: 127.0 / (bottom - top).max(1.0),
                        }
                    } else {
                        let preview = sweep_velocities(&stems, press, press, vel_of_y)
                            .into_iter()
                            .collect();
                        LaneGesture::Paint {
                            last: press,
                            preview,
                        }
                    };
                    self.piano_lanes.gesture = Some((clip.id, gesture));
                }
                if response.dragged()
                    && let Some(pos) = response.interact_pointer_pos()
                    && let Some((_, gesture)) = self.piano_lanes.gesture.as_mut()
                {
                    match gesture {
                        LaneGesture::Stems { .. } => gesture.drag_stems(pos.y),
                        LaneGesture::Paint { last, preview } => {
                            for (index, value) in sweep_velocities(&stems, *last, pos, vel_of_y) {
                                preview.insert(index, value);
                            }
                            *last = pos;
                        }
                        LaneGesture::Ramp { from, preview } => {
                            *preview = sweep_velocities(&stems, *from, pos, vel_of_y);
                        }
                        LaneGesture::Controller { .. } => {}
                    }
                }
                if response.drag_stopped() && self.piano_lanes.gesture_affects_clip(clip.id) {
                    *finish_velocity = true;
                }
                if response.clicked()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    match stem_at(&stems, pos, 6.0, head_y, &self.piano_selection) {
                        // Click a stem: select its note (Ctrl/Shift adds).
                        Some(index) if !self.piano_lanes.draw => {
                            self.select_note(index, modifiers.command || modifiers.shift);
                        }
                        // Click in draw mode or between stems: set what is there.
                        _ => {
                            let values = sweep_velocities(&stems, pos, pos, vel_of_y);
                            if !values.is_empty() {
                                edit = Some(PianoEdit::Velocities(values));
                            }
                        }
                    }
                }
                eg_context_menu(&response, "velocity", "", |ui| {
                    if let Some(menu_edit) = self.velocity_menu(ui, notes) {
                        edit = Some(menu_edit);
                        ui.close();
                    }
                });

                // Stems with ember heads; the selection is bright.
                for stem in &stems {
                    if stem.x < data.left() - 6.0 || stem.x > data.right() + 6.0 {
                        continue;
                    }
                    let velocity = velocity_of(stem.index);
                    let y = head_y(stem.index);
                    let selected = self.piano_selection.contains(&stem.index);
                    let previewed = preview.contains_key(&stem.index);
                    let hovered = pointer.is_some_and(|p| {
                        response.hovered()
                            && stem_at(&stems, p, 6.0, head_y, &self.piano_selection)
                                == Some(stem.index)
                    });
                    let stem_color = if selected || previewed {
                        EG_EMBER
                    } else if hovered {
                        EG_ASH
                    } else {
                        EG_SMOKE
                    };
                    let x = stem.x.round() + 0.5;
                    data_painter.line_segment(
                        [Pos2::new(x, bottom), Pos2::new(x, y)],
                        Stroke::new(if selected { 2.0_f32 } else { 1.5 }, stem_color),
                    );
                    let strength = 0.45 + 0.55 * f32::from(velocity) / 127.0;
                    let head = if previewed {
                        EG_EMBER_HI
                    } else {
                        EG_EMBER.gamma_multiply(strength)
                    };
                    if selected || previewed {
                        eg_glow_circle(&data_painter, Pos2::new(x, y), 3.5, head);
                        data_painter.circle_stroke(
                            Pos2::new(x, y),
                            4.5,
                            Stroke::new(1.0_f32, EG_BONE),
                        );
                    } else {
                        data_painter.circle_filled(
                            Pos2::new(x, y),
                            if hovered { 3.5 } else { 3.0 },
                            head,
                        );
                    }
                    if previewed && preview.len() <= 24 {
                        data_painter.text(
                            Pos2::new(x, y - 7.0),
                            egui::Align2::CENTER_BOTTOM,
                            format!("{velocity}"),
                            eg_mono(9.0),
                            EG_BONE,
                        );
                    }
                }
                if let Some(gesture) = &gesture_here {
                    match gesture {
                        LaneGesture::Stems {
                            anchor, preview, ..
                        } => {
                            let value = preview.iter().find(|p| p.0 == *anchor).map_or(0, |p| p.1);
                            readout = Some(if preview.len() > 1 {
                                format!("{value:03} ×{}", preview.len())
                            } else {
                                format!("{value:03}")
                            });
                        }
                        LaneGesture::Ramp { from, .. } => {
                            if let Some(pos) = response.interact_pointer_pos() {
                                eg_glow_line(&data_painter, [*from, pos], 1.0, EG_BONE);
                                readout =
                                    Some(format!("{:03}→{:03}", vel_of_y(from.y), vel_of_y(pos.y)));
                            }
                        }
                        LaneGesture::Paint { .. } => {
                            if let Some(pos) = response.interact_pointer_pos() {
                                readout = Some(format!("{:03}", vel_of_y(pos.y)));
                            }
                        }
                        LaneGesture::Controller { .. } => {}
                    }
                } else if let Some(pos) = response.hover_pos()
                    && let Some(index) = stem_at(&stems, pos, 6.0, head_y, &self.piano_selection)
                {
                    readout = Some(format!("{:03}", velocity_of(index)));
                }
                let text = if self.piano_lanes.draw {
                    "drag to paint velocities, shift-drag for a straight ramp. right-click for set, randomize, ramp and more."
                } else {
                    "drag a stem to set its velocity; selected notes move together, alt-drag scales them. drag between stems to paint, shift-drag for a ramp. right-click for more."
                };
                response.clone().on_hover_text(text);
            }
            PianoLane::Controller(target) => {
                let offset = roll.active_offset();
                let x_of = |tick: i64| x_of(offset.saturating_add(tick));
                let tick_of = |x: f32| tick_of(x).saturating_sub(offset);
                let stored = midi
                    .controller(target)
                    .cloned()
                    .unwrap_or_else(|| ControllerLane::new(target));
                let working = match &gesture_here {
                    Some(LaneGesture::Controller { lane, .. }) => lane.clone(),
                    _ => stored.clone(),
                };
                let snap_tick = |tick: i64| tick.clamp(0, clip.duration.ticks().max(1));
                let paint_grid = if modifiers.alt { 1 } else { CC_PAINT_TICKS };
                if response.drag_started()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let press = pos - response.total_drag_delta().unwrap_or(Vec2::ZERO);
                    let at = (snap_tick(tick_of(press.x)), norm_of(press.y));
                    let hit = cc_point_at(&stored, press, 6.0, x_of, y_of);
                    let mut lane = stored.clone();
                    let mode = if modifiers.shift {
                        CcGesture::Line {
                            from: at,
                            base: stored.clone(),
                        }
                    } else if let (Some(index), false) = (hit, self.piano_lanes.draw) {
                        CcGesture::Point(index)
                    } else {
                        lane.paint(at, at, paint_grid);
                        CcGesture::Paint { last: at }
                    };
                    self.piano_lanes.gesture =
                        Some((clip.id, LaneGesture::Controller { lane, mode }));
                }
                if response.dragged()
                    && let Some(pos) = response.interact_pointer_pos()
                    && let Some((_, LaneGesture::Controller { lane, mode })) =
                        self.piano_lanes.gesture.as_mut()
                {
                    let at = (snap_tick(tick_of(pos.x)), norm_of(pos.y));
                    match mode {
                        CcGesture::Point(index) => {
                            if let Some(point) = lane.points.get_mut(*index) {
                                // Keep the point between its neighbours in time.
                                let lo = index
                                    .checked_sub(1)
                                    .and_then(|i| stored.points.get(i))
                                    .map_or(0, |p| p.time.ticks() + 1);
                                let hi = stored
                                    .points
                                    .get(*index + 1)
                                    .map_or(i64::MAX, |p| p.time.ticks() - 1);
                                let tick = if modifiers.alt {
                                    point.time.ticks()
                                } else {
                                    at.0.clamp(lo, hi.max(lo))
                                };
                                point.time = MusicalTime::from_ticks(tick);
                                point.value = at.1;
                                readout = Some(target.display(at.1));
                            }
                        }
                        CcGesture::Paint { last } => {
                            lane.paint(*last, at, paint_grid);
                            *last = at;
                        }
                        CcGesture::Line { from, base } => {
                            let mut next = base.clone();
                            next.draw_line(*from, at);
                            *lane = next;
                        }
                    }
                }
                if response.drag_stopped()
                    && let Some((id, LaneGesture::Controller { mut lane, .. })) =
                        self.piano_lanes.gesture.take()
                    && id == clip.id
                {
                    lane.sort();
                    edit = Some(PianoEdit::Controller(lane));
                }
                if response.clicked()
                    && let Some(pos) = response.interact_pointer_pos()
                    && cc_point_at(&stored, pos, 6.0, x_of, y_of).is_none()
                {
                    // Click adds one point on the 1/64 grid.
                    let mut lane = stored.clone();
                    let tick = snap_tick(
                        (tick_of(pos.x) + CC_PAINT_TICKS / 2).div_euclid(CC_PAINT_TICKS)
                            * CC_PAINT_TICKS,
                    );
                    lane.set_point(tick, norm_of(pos.y), target == ControllerTarget::Cc(64));
                    edit = Some(PianoEdit::Controller(lane));
                }
                if response.secondary_clicked()
                    && let Some(pos) = response.interact_pointer_pos()
                    && let Some(index) = cc_point_at(&stored, pos, 6.0, x_of, y_of)
                {
                    let mut lane = stored.clone();
                    lane.points.remove(index);
                    edit = Some(PianoEdit::Controller(lane));
                }

                // Centre line for pitch bend; the curve; point handles.
                if target == ControllerTarget::PitchBend {
                    let y = y_of(0.5).round() + 0.5;
                    let mut x = data.left();
                    while x < data.right() {
                        data_painter.line_segment(
                            [Pos2::new(x, y), Pos2::new((x + 4.0).min(data.right()), y)],
                            Stroke::new(1.0_f32, EG_ASH),
                        );
                        x += 8.0;
                    }
                }
                self.paint_controller_curve(&data_painter, &working, data, x_of, y_of);
                let handles_visible = working
                    .points
                    .windows(2)
                    .all(|w| (x_of(w[1].time.ticks()) - x_of(w[0].time.ticks())).abs() >= 3.0)
                    || working.points.len() < 64;
                let hovered_point = response
                    .hover_pos()
                    .and_then(|p| cc_point_at(&stored, p, 6.0, x_of, y_of));
                if handles_visible {
                    let lo = working
                        .points
                        .partition_point(|p| x_of(p.time.ticks()) < data.left() - 8.0);
                    for (i, point) in working.points.iter().enumerate().skip(lo) {
                        let x = x_of(point.time.ticks());
                        if x > data.right() + 8.0 {
                            break;
                        }
                        let center = Pos2::new(x, y_of(point.value));
                        let dragged = matches!(&gesture_here,
                            Some(LaneGesture::Controller { mode: CcGesture::Point(index), .. }) if *index == i);
                        let color = if dragged {
                            EG_BONE
                        } else if hovered_point == Some(i) {
                            EG_EMBER_HI
                        } else {
                            EG_EMBER
                        };
                        data_painter.rect_filled(
                            Rect::from_center_size(
                                center,
                                Vec2::splat(if dragged { 7.0 } else { 5.0 }),
                            ),
                            1.0,
                            color,
                        );
                        if point.step {
                            data_painter.rect_stroke(
                                Rect::from_center_size(center, Vec2::splat(7.0)),
                                1.0,
                                Stroke::new(1.0_f32, EG_EMBER.gamma_multiply(0.6)),
                                egui::StrokeKind::Outside,
                            );
                        }
                    }
                }
                if working.points.is_empty() {
                    data_painter.text(
                        Pos2::new(data.left() + 12.0, (top + bottom) * 0.5),
                        egui::Align2::LEFT_CENTER,
                        "DRAG TO DRAW · CLICK TO ADD A POINT · SHIFT-DRAG FOR A LINE",
                        eg_mono(9.0),
                        EG_SMOKE,
                    );
                }
                if readout.is_none()
                    && let Some(pos) = pointer.filter(|_| response.hovered() || response.dragged())
                {
                    let value = hovered_point
                        .and_then(|i| stored.points.get(i))
                        .map_or(norm_of(pos.y), |p| p.value);
                    readout = Some(target.display(value));
                }
                response.clone().on_hover_text(format!(
                    "{}: drag to draw, click to add a point, drag a point to move it, right-click a point to delete it, shift-drag for a straight line. alt keeps fine time while drawing.",
                    target.label()));
            }
        }

        // Playhead through the lane.
        if let Some(clip_tick) = playhead {
            let x = x_of(clip_tick);
            if x >= data.left() && x <= data.right() {
                data_painter.line_segment(
                    [
                        Pos2::new(x, lane_rect.top()),
                        Pos2::new(x, lane_rect.bottom()),
                    ],
                    Stroke::new(1.0_f32, EG_EMBER.gamma_multiply(0.7)),
                );
            }
        }

        // Pinned left column: lane name, scale, live readout.
        let column = Rect::from_min_size(
            lane_rect.min,
            Vec2::new(PIANO_KEY_W - 1.0, lane_rect.height()),
        );
        painter.rect_filled(column, 0.0, EG_CARBON);
        painter.line_segment(
            [
                Pos2::new(column.right() + 0.5, column.top()),
                Pos2::new(column.right() + 0.5, column.bottom()),
            ],
            Stroke::new(1.0_f32, EG_LINE2),
        );
        let short = match lane_kind {
            PianoLane::Velocity => "VEL".to_string(),
            PianoLane::Controller(ControllerTarget::PitchBend) => "BEND".into(),
            PianoLane::Controller(ControllerTarget::ChannelPressure) => "PRESS".into(),
            PianoLane::Controller(ControllerTarget::Cc(n)) => format!("CC{n}"),
        };
        eg_label(
            &painter,
            Pos2::new(column.left() + 6.0, column.top() + 9.0),
            egui::Align2::LEFT_CENTER,
            &short,
            EG_ASH,
        );
        let (hi, lo) = match lane_kind {
            PianoLane::Controller(ControllerTarget::PitchBend) => ("+", "−"),
            _ => ("127", "0"),
        };
        painter.text(
            Pos2::new(column.right() - 4.0, top),
            egui::Align2::RIGHT_TOP,
            hi,
            eg_mono(8.0),
            EG_SMOKE,
        );
        painter.text(
            Pos2::new(column.right() - 4.0, bottom),
            egui::Align2::RIGHT_BOTTOM,
            lo,
            eg_mono(8.0),
            EG_SMOKE,
        );
        if let Some(text) = readout {
            painter.text(
                Pos2::new(column.left() + 6.0, (top + bottom) * 0.5 + 4.0),
                egui::Align2::LEFT_CENTER,
                text,
                eg_mono(if lane_h > 60.0 { 12.0 } else { 10.0 }),
                EG_EMBER,
            );
        }
        if response.hovered() || response.dragged() {
            ui.ctx().set_cursor_icon(if self.piano_lanes.draw {
                egui::CursorIcon::Crosshair
            } else {
                egui::CursorIcon::Default
            });
        }
        edit
    }

    /// Curve of a controller lane: ramps or steps between points, the
    /// first value held to the left, the last to the right.
    fn paint_controller_curve(
        &self,
        painter: &egui::Painter,
        lane: &ControllerLane,
        data: Rect,
        x_of: impl Fn(i64) -> f32,
        y_of: impl Fn(f32) -> f32,
    ) {
        let Some(first) = lane.points.first() else {
            return;
        };
        let lo = lane
            .points
            .partition_point(|p| x_of(p.time.ticks()) < data.left())
            .saturating_sub(1);
        let mut path = vec![Pos2::new(
            data.left() - 2.0,
            y_of(
                lane.value_at(
                    ((data.left() - x_of(0)) / (x_of(PPQ) - x_of(0)).max(0.001) * PPQ as f32)
                        as i64,
                )
                .unwrap_or(first.value),
            ),
        )];
        let mut previous: Option<ControllerPoint> = None;
        for point in lane.points.iter().skip(lo) {
            let x = x_of(point.time.ticks());
            if let Some(prev) = previous
                && prev.step
            {
                path.push(Pos2::new(x, y_of(prev.value)));
            }
            path.push(Pos2::new(x, y_of(point.value)));
            previous = Some(*point);
            if x > data.right() + 2.0 {
                break;
            }
        }
        if let Some(last) = previous {
            let x = x_of(last.time.ticks());
            if x < data.right() {
                path.push(Pos2::new(data.right() + 2.0, y_of(last.value)));
            }
        }
        // Faint fill under the curve, then the ember line.
        let base = data.bottom() - 5.0;
        for pair in path.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if (b.x - a.x).abs() < 0.5 {
                continue;
            }
            painter.add(egui::Shape::convex_polygon(
                vec![Pos2::new(a.x, base), a, b, Pos2::new(b.x, base)],
                EG_EMBER.gamma_multiply(0.10),
                Stroke::NONE,
            ));
        }
        eg_glow_path(painter, path, 1.5, EG_EMBER);
    }

    /// SET / ±10% / RANDOMIZE / RAMP / COMPRESS / EXPAND keys in the header.
    fn velocity_tools(
        &mut self,
        ui: &mut egui::Ui,
        notes: &BTreeMap<PianoNoteId, MidiNote>,
    ) -> Option<PianoEdit> {
        let mut edit = None;
        let targets = self.velocity_targets(notes);
        let scope = if self.piano_selection.is_empty() {
            "every editable note"
        } else {
            "the selected notes"
        };
        let key = |ui: &mut egui::Ui, label: &str, width: f32, hover: String| {
            eg_key(
                ui,
                ("piano-vel", label),
                Vec2::new(width, 22.0),
                label,
                false,
                EgKeyStyle::Toggle,
            )
            .on_hover_text(hover)
            .clicked()
        };
        ui.add(
            egui::DragValue::new(&mut self.piano_lanes.vel_set)
                .range(1..=127)
                .speed(0.5),
        )
        .on_hover_text("velocity that set applies");
        if key(ui, "SET", 40.0, format!("set {scope} to this velocity")) {
            edit = Some(
                targets
                    .iter()
                    .map(|t| (t.0, self.piano_lanes.vel_set))
                    .collect(),
            );
        }
        if key(ui, "-10%", 46.0, format!("make {scope} 10% softer")) {
            edit = Some(velocities_scaled(&targets, 0.9));
        }
        if key(ui, "+10%", 46.0, format!("make {scope} 10% harder")) {
            edit = Some(velocities_scaled(&targets, 1.1));
        }
        ui.add_space(4.0);
        let (mut lo, mut hi) = self.piano_lanes.vel_random;
        ui.add(egui::DragValue::new(&mut lo).range(1..=127).speed(0.5))
            .on_hover_text("lowest velocity randomize may pick");
        ui.label(egui::RichText::new("–").font(eg_mono(9.0)).color(EG_ASH));
        ui.add(egui::DragValue::new(&mut hi).range(1..=127).speed(0.5))
            .on_hover_text("highest velocity randomize may pick");
        self.piano_lanes.vel_random = (lo, hi);
        if key(
            ui,
            "RAND",
            48.0,
            format!("give {scope} random velocities in this range; each press rolls new values"),
        ) {
            self.piano_lanes.vel_seed = self.piano_lanes.vel_seed.wrapping_add(1);
            let indices: Vec<PianoNoteId> = targets.iter().map(|t| t.0).collect();
            edit = Some(velocities_random(
                &indices,
                lo,
                hi,
                self.piano_lanes.vel_seed,
            ));
        }
        if key(
            ui,
            "RAMP",
            48.0,
            format!("ramp {scope} in a straight line from the first note's velocity to the last's"),
        ) {
            edit = Some(self.ramp_targets(notes, &targets));
        }
        if key(
            ui,
            "COMP",
            48.0,
            format!("pull {scope} 25% closer to their average"),
        ) {
            edit = Some(velocities_contrast(&targets, 0.75));
        }
        if key(
            ui,
            "EXP",
            42.0,
            format!("push {scope} 25% further from their average"),
        ) {
            edit = Some(velocities_contrast(&targets, 1.25));
        }
        edit.filter(|values: &Vec<(PianoNoteId, u8)>| !values.is_empty())
            .map(PianoEdit::Velocities)
    }

    fn ramp_targets(
        &self,
        notes: &BTreeMap<PianoNoteId, MidiNote>,
        targets: &[(PianoNoteId, u8)],
    ) -> Vec<(PianoNoteId, u8)> {
        let timed: Vec<(PianoNoteId, i64)> = targets
            .iter()
            .map(|t| (t.0, notes[&t.0].start.ticks()))
            .collect();
        let first = targets
            .iter()
            .min_by_key(|t| (notes[&t.0].start.ticks(), notes[&t.0].pitch))
            .map_or(100, |t| t.1);
        let last = targets
            .iter()
            .max_by_key(|t| (notes[&t.0].start.ticks(), notes[&t.0].pitch))
            .map_or(100, |t| t.1);
        velocities_ramp(&timed, first, last)
    }

    /// Right-click menu on the velocity lane.
    pub(super) fn velocity_menu(
        &mut self,
        ui: &mut egui::Ui,
        notes: &BTreeMap<PianoNoteId, MidiNote>,
    ) -> Option<PianoEdit> {
        let targets = self.velocity_targets(notes);
        eg_menu_note(
            ui,
            &match (targets.len(), self.piano_selection.is_empty()) {
                (1, _) => "1 note".to_owned(),
                (count, true) => format!("all {count} notes"),
                (count, false) => format!("{count} selected notes"),
            },
        );
        let mut values = None;
        eg_menu_fields(ui, |ui| {
            ui.add(
                egui::DragValue::new(&mut self.piano_lanes.vel_set)
                    .range(1..=127)
                    .speed(0.5),
            );
            if ui
                .add(EgMenuItem::new("set").framed())
                .on_hover_text("set the notes to this velocity")
                .clicked()
            {
                values = Some(
                    targets
                        .iter()
                        .map(|t| (t.0, self.piano_lanes.vel_set))
                        .collect(),
                );
            }
        });
        if ui
            .add(EgMenuItem::new("+10%"))
            .on_hover_text("make the notes 10% harder")
            .clicked()
        {
            values = Some(velocities_scaled(&targets, 1.1));
        }
        if ui
            .add(EgMenuItem::new("−10%"))
            .on_hover_text("make the notes 10% softer")
            .clicked()
        {
            values = Some(velocities_scaled(&targets, 0.9));
        }
        let (lo, hi) = self.piano_lanes.vel_random;
        if ui
            .add(EgMenuItem::new(format!("randomize {lo}–{hi}")))
            .on_hover_text("random velocities in the range set in the lane header")
            .clicked()
        {
            self.piano_lanes.vel_seed = self.piano_lanes.vel_seed.wrapping_add(1);
            let indices: Vec<PianoNoteId> = targets.iter().map(|t| t.0).collect();
            values = Some(velocities_random(
                &indices,
                lo,
                hi,
                self.piano_lanes.vel_seed,
            ));
        }
        if ui
            .add(EgMenuItem::new("ramp first → last"))
            .on_hover_text("straight line from the first note's velocity to the last's")
            .clicked()
        {
            values = Some(self.ramp_targets(notes, &targets));
        }
        if ui
            .add(EgMenuItem::new("compress"))
            .on_hover_text("pull velocities 25% toward their average")
            .clicked()
        {
            values = Some(velocities_contrast(&targets, 0.75));
        }
        if ui
            .add(EgMenuItem::new("expand"))
            .on_hover_text("push velocities 25% away from their average")
            .clicked()
        {
            values = Some(velocities_contrast(&targets, 1.25));
        }
        eg_menu_rule(ui);
        if ui
            .add(EgMenuItem::new("select all notes").keys("ctrl+a"))
            .on_hover_text("select every note in the open clips")
            .clicked()
        {
            self.select_all_piano_notes(notes);
            ui.close();
        }
        if values.is_some() {
            self.piano_keyboard_focus = true;
            self.piano_note_owned = true;
            self.edit_focus = EditFocus::Clips;
        }
        values
            .filter(|v: &Vec<(PianoNoteId, u8)>| !v.is_empty())
            .map(PianoEdit::Velocities)
    }
}

#[cfg(test)]
#[path = "studio_midi_lane_tests.rs"]
mod midi_lane_tests;
