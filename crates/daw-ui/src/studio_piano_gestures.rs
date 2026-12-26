// SPDX-License-Identifier: GPL-3.0-or-later
// Piano roll gestures: note edges, one shared resize step for a selection,
// empty-grid double-clicks and the height of a pitch row.

use super::*;

pub(super) const PIANO_ROW_H_MIN: f32 = 12.0;
pub(super) const PIANO_ROW_H_MAX: f32 = 48.0;
/// Row height change for one click of PITCH + or PITCH -.
pub(super) const PIANO_ROW_H_STEP: f32 = 4.0;
/// Row height change for one wheel notch.
const ROW_WHEEL_STEP: f32 = 2.0;
/// Longest reach of an edge inside a note, and its reach into free space.
const EDGE_INSIDE: f32 = 8.0;
const EDGE_OUTSIDE: f32 = 2.0;

/// Which end of a note `x` grabs. `None` is the body. A short note is split
/// into thirds, so its middle always moves it.
pub(super) fn note_edge_at(bounds: Rect, x: f32) -> Option<ClipTrimEdge> {
    let reach = (bounds.width() / 3.0).min(EDGE_INSIDE);
    if x < bounds.left() + reach {
        Some(ClipTrimEdge::Left)
    } else if x >= bounds.right() - reach {
        Some(ClipTrimEdge::Right)
    } else {
        None
    }
}

/// The edge a press at `x` grabs, given the area that answers for the note.
/// egui also hands a note presses that are merely near it, which only move.
pub(super) fn note_edge_in(bounds: Rect, hit: Rect, x: f32) -> Option<ClipTrimEdge> {
    (hit.left()..=hit.right())
        .contains(&x)
        .then(|| note_edge_at(bounds, x))
        .flatten()
}

/// Each note's area for the pointer: its body, plus a little of the free
/// space beside it on the same row, so an end can be caught just outside.
/// Two notes share a narrow gap, and neither reaches into the other's body.
pub(super) fn note_reach(mut notes: Vec<(PianoNoteId, u8, Rect)>) -> BTreeMap<PianoNoteId, Rect> {
    notes.sort_by(|a, b| a.1.cmp(&b.1).then(a.2.left().total_cmp(&b.2.left())));
    let mut reach = BTreeMap::new();
    for row in notes.chunk_by(|a, b| a.1 == b.1) {
        let mut taken = f32::NEG_INFINITY;
        for (index, &(id, _, bounds)) in row.iter().enumerate() {
            let next = row
                .get(index + 1)
                .map_or(f32::INFINITY, |(_, _, next)| next.left());
            let pad = |gap: f32| (gap * 0.5).clamp(0.0, EDGE_OUTSIDE);
            let mut hit = bounds;
            hit.min.x -= pad(bounds.left() - taken);
            hit.max.x += pad(next - bounds.right());
            reach.insert(id, hit);
            taken = taken.max(bounds.right());
        }
    }
    reach
}

/// A selected note as it was when the resize began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ResizeTarget {
    id: PianoNoteId,
    pitch: u8,
    /// Start inside the owning clip.
    start: i64,
    stored: i64,
    /// Length up to the clip's right edge, which is what the user sees.
    visible: i64,
}

/// The notes one resize changes, frozen at the press.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PianoResize {
    edge: ClipTrimEdge,
    targets: Vec<ResizeTarget>,
}

impl PianoResize {
    pub(super) fn new(
        roll: &PianoRoll,
        selection: &BTreeSet<PianoNoteId>,
        edge: ClipTrimEdge,
    ) -> Self {
        let mut targets = Vec::new();
        for clip in &roll.clips {
            targets.extend(
                roll.notes_of(clip.id)
                    .filter(|(id, _)| selection.contains(id))
                    .map(|(id, note)| {
                        let start = note.start.ticks().saturating_sub(clip.offset);
                        let stored = note.duration.ticks();
                        ResizeTarget {
                            id,
                            pitch: note.pitch,
                            start,
                            stored,
                            visible: stored.min(clip.length.saturating_sub(start)),
                        }
                    }),
            );
        }
        Self { edge, targets }
    }

    pub(super) fn edge(&self) -> ClipTrimEdge {
        self.edge
    }

    pub(super) fn touches(&self, clip: u64) -> bool {
        self.targets.iter().any(|target| target.id.clip == clip)
    }

    /// True while every note is still the one that was pressed.
    pub(super) fn is_current(&self, roll: &PianoRoll) -> bool {
        self.targets.iter().all(|target| {
            roll.notes.get(&target.id).is_some_and(|note| {
                note.pitch == target.pitch
                    && note.duration.ticks() == target.stored
                    && note
                        .start
                        .ticks()
                        .saturating_sub(roll.clip_offset(target.id.clip))
                        == target.start
            })
        })
    }

    /// The nearest delta to `ticks`, in whole `step`s, that every note can
    /// take. No note becomes shorter than a tick or starts before its clip.
    pub(super) fn legal_delta(&self, ticks: i64, step: i64) -> i64 {
        let least = |value: fn(&ResizeTarget) -> i64| self.targets.iter().map(value).min();
        let Some(shorten) = least(|target| target.visible.saturating_sub(1)) else {
            return 0;
        };
        let (down, up) = match self.edge {
            ClipTrimEdge::Left => (least(|target| target.start).unwrap_or(0), shorten),
            ClipTrimEdge::Right => (
                shorten,
                least(|target| i64::MAX - 1 - target.start.saturating_add(target.visible))
                    .unwrap_or(0),
            ),
        };
        let step = step.max(1);
        let whole = |limit: i64| limit.max(0) / step * step;
        ticks.clamp(-whole(down), whole(up))
    }

    /// New note lengths for an edge moved by `delta`.
    pub(super) fn lengths(&self, delta: i64) -> Vec<(PianoNoteId, i64)> {
        self.targets
            .iter()
            .map(|target| {
                let length = match self.edge {
                    ClipTrimEdge::Left => target.stored.saturating_sub(delta),
                    // A longer note keeps any tail the clip trimmed away. A
                    // shorter one ends where it is seen to end.
                    ClipTrimEdge::Right if delta > 0 => target.stored.saturating_add(delta),
                    ClipTrimEdge::Right => target.visible.saturating_add(delta),
                };
                (target.id, length)
            })
            .collect()
    }

    /// The preview refuses exactly what the commit refuses.
    pub(super) fn conflicts(&self, studio: &Studio, delta: i64) -> bool {
        self.targets
            .chunk_by(|a, b| a.id.clip == b.id.clip)
            .any(|group| {
                let clip = group[0].id.clip;
                match self.edge {
                    ClipTrimEdge::Right => group
                        .iter()
                        .map(|target| target.start + target.visible)
                        .max()
                        .is_some_and(|end| {
                            studio.piano_growth_conflict(clip, end.saturating_add(delta))
                        }),
                    ClipTrimEdge::Left => {
                        let Some(Clip {
                            kind: ClipKind::Midi(midi),
                            ..
                        }) = studio.piano_clip(clip)
                        else {
                            return true;
                        };
                        let indices: Vec<_> = group.iter().map(|target| target.id.index).collect();
                        note_starts_collide(
                            midi,
                            &indices,
                            group.iter().map(|target| {
                                (
                                    MusicalTime::from_ticks(target.start.saturating_add(delta)),
                                    target.pitch,
                                )
                            }),
                        )
                    }
                }
            })
    }
}

/// Where the visible end of a note lands when its right end moves from
/// `old_end` to `new_end`. A longer note grows from the end that was seen, so
/// a tail the clip trimmed away stays trimmed.
pub(super) fn resized_end(old_end: i64, new_end: i64, visible_end: i64) -> i64 {
    if new_end > old_end {
        visible_end.saturating_add(new_end - old_end)
    } else {
        new_end
    }
}

/// Whether edited notes would share a pitch and start with each other or
/// with a note outside the edit. `indices` is sorted.
pub(super) fn note_starts_collide(
    midi: &MidiClip,
    indices: &[usize],
    incoming: impl ExactSizeIterator<Item = (MusicalTime, u8)>,
) -> bool {
    let count = incoming.len();
    let destinations: BTreeSet<_> = incoming.collect();
    destinations.len() != count
        || midi.notes.iter().enumerate().any(|(index, note)| {
            destinations.contains(&(note.start, note.pitch))
                && indices.binary_search(&index).is_err()
        })
}

/// Moves one end of a note and leaves the other end where it is. Expression
/// keeps its place in time.
pub(super) fn resize_note(note: &mut MidiNote, edge: ClipTrimEdge, length: i64) {
    let length = length.max(1);
    if edge == ClipTrimEdge::Left {
        let old = note.duration.ticks();
        let delta = old.saturating_sub(length);
        if let Some(expression) = &note.expression {
            note.expression = Some(expression.cropped(delta, old));
        }
        let pitch = i16::from(note.pitch);
        note_tools::shift_note(note, delta, pitch);
        note.duration = MusicalTime::from_ticks(length);
    } else {
        note_tools::set_length(std::slice::from_mut(note), None, length);
    }
}

/// Grid steps to add to the selected lengths, one per delivered arrow event,
/// from Shift + Left or Right, or from Alt + Space + Left or Right. A desktop
/// that keeps Alt + Space for its window menu leaves the Shift pair. `None`
/// when neither sent an arrow. Events are read in order, so a key let go in
/// the same frame still counts.
pub(super) fn length_steps(input: &egui::InputState) -> Option<i64> {
    use egui::{Event, Key};
    let mut space = input
        .events
        .iter()
        .find_map(|event| match event {
            Event::Key {
                key: Key::Space,
                pressed,
                repeat,
                ..
            } => Some(!pressed || *repeat),
            _ => None,
        })
        .unwrap_or_else(|| input.key_down(Key::Space));
    let mut steps = None;
    for event in &input.events {
        match event {
            Event::WindowFocused(false) => space = false,
            Event::Key {
                key: Key::Space,
                pressed,
                ..
            } => space = *pressed,
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } if !modifiers.command => {
                let chord = space && modifiers.alt;
                let shift = modifiers.shift && !modifiers.alt;
                let step = match key {
                    Key::ArrowLeft if chord || shift => -1,
                    Key::ArrowRight if chord || shift => 1,
                    // Keep the chord from nudging notes up or down in time.
                    Key::ArrowUp | Key::ArrowDown if chord => 0,
                    _ => continue,
                };
                steps = Some(steps.unwrap_or(0) + step);
            }
            _ => {}
        }
    }
    steps
}

/// What the Piano Roll shows, never saved with the project.
pub(super) struct PianoView {
    row_height: f32,
    pub(super) pending_scroll: Option<f32>,
    /// Last frame's vertical scroll offset and viewport height.
    pub(super) shown: (f32, f32),
    pending_scroll_y: Option<f32>,
    /// Alt + wheel notches not yet applied, and the pointer's height below
    /// the ruler when the last one arrived.
    row_notches: f32,
    row_anchor: f32,
    reset_rows: bool,
    /// egui spreads one notch over several frames. True until it has all
    /// been taken from the scroll area.
    holding_scroll: bool,
    /// When and where the last single click on empty grid was.
    empty_click: Option<(f64, Pos2)>,
}

impl Default for PianoView {
    fn default() -> Self {
        Self {
            row_height: PIANO_ROW_H,
            pending_scroll: None,
            shown: (0.0, 0.0),
            pending_scroll_y: None,
            row_notches: 0.0,
            row_anchor: 0.0,
            reset_rows: false,
            holding_scroll: false,
            empty_click: None,
        }
    }
}

impl PianoView {
    pub(super) fn row_height(&self) -> f32 {
        self.row_height
    }

    /// The PITCH + and PITCH - buttons.
    pub(super) fn step_rows(&mut self, change: f32) {
        self.row_height = (self.row_height + change).clamp(PIANO_ROW_H_MIN, PIANO_ROW_H_MAX);
    }

    pub(super) fn reset_row_height(&mut self) {
        self.reset_rows = true;
    }

    pub(super) fn take_scroll_y(&mut self) -> Option<f32> {
        self.pending_scroll_y.take()
    }

    /// Records a click on empty grid. True for the second of two quick ones.
    pub(super) fn empty_grid_click(
        &mut self,
        ctx: &egui::Context,
        pos: Pos2,
        double: bool,
    ) -> bool {
        let now = ctx.input(|input| input.time);
        let (delay, travel) = ctx.options(|options| {
            let input = &options.input_options;
            (input.max_double_click_delay, input.max_click_dist)
        });
        // The first click can have landed on a note or a closing menu, so
        // egui's own count is not enough.
        let second = double
            && self.empty_click.is_some_and(|(first, at)| {
                now - first <= delay + f64::EPSILON && at.distance(pos) <= travel
            });
        self.empty_click = (!second).then_some((now, pos));
        second
    }

    /// Alt + wheel over the keys or the grid. `rows` is the visible part
    /// below the ruler and `scroll_y` the current scroll offset. The new
    /// height is used from the next frame on.
    pub(super) fn row_zoom(
        &mut self,
        ui: &egui::Ui,
        rows: Rect,
        scroll_y: f32,
        row_count: usize,
        busy: bool,
    ) {
        let line = ui
            .ctx()
            .options(|options| options.input_options.line_scroll_speed)
            .max(1.0);
        let (notches, plain) = ui.input(|input| {
            input
                .events
                .iter()
                .fold((0.0, false), |(sum, plain), event| match event {
                    egui::Event::MouseWheel {
                        unit,
                        delta,
                        modifiers,
                    } if modifiers.alt && !modifiers.command && !modifiers.ctrl => {
                        let notch = match unit {
                            egui::MouseWheelUnit::Point => delta.y / line,
                            _ => delta.y,
                        };
                        (sum + if notch.is_finite() { notch } else { 0.0 }, plain)
                    }
                    egui::Event::MouseWheel { .. } => (sum, true),
                    _ => (sum, plain),
                })
        });
        if notches != 0.0
            && ui.rect_contains_pointer(rows)
            && let Some(pos) = ui.input(|input| input.pointer.latest_pos())
        {
            self.row_notches += notches;
            self.row_anchor = pos.y - rows.top();
            self.holding_scroll = true;
        } else if plain {
            self.holding_scroll = false;
        }
        if self.holding_scroll {
            self.holding_scroll = ui.ctx().input_mut(|input| {
                let more = input.smooth_scroll_delta != Vec2::ZERO;
                input.smooth_scroll_delta = Vec2::ZERO;
                input.raw_scroll_delta = Vec2::ZERO;
                more || notches != 0.0
            });
        }
        if busy {
            return;
        }
        let old = self.row_height;
        let (wanted, anchor) = if std::mem::take(&mut self.reset_rows) {
            self.row_notches = 0.0;
            (PIANO_ROW_H, rows.height() * 0.5)
        } else {
            let whole = self.row_notches.trunc();
            self.row_notches -= whole;
            (old + whole * ROW_WHEEL_STEP, self.row_anchor)
        };
        let new = wanted.clamp(PIANO_ROW_H_MIN, PIANO_ROW_H_MAX);
        if new != wanted {
            self.row_notches = 0.0;
        }
        if new == old {
            return;
        }
        let content = piano_grid_height(row_count, new);
        let last = (content - rows.height() - PIANO_RULER_H).max(0.0);
        self.pending_scroll_y = Some(((scroll_y + anchor) / old * new - anchor).clamp(0.0, last));
        self.row_height = new;
        ui.ctx().request_repaint();
    }
}

/// The scroll offset that keeps the pitch in the middle of the note area in place.
pub(super) fn zoomed_scroll_offset(offset: f32, viewport: f32, old_row: f32, new_row: f32) -> f32 {
    // The pinned ruler covers the top of the viewport.
    let middle = (viewport + PIANO_RULER_H) * 0.5;
    let rows_above = (offset + middle - PIANO_RULER_H) / old_row;
    (PIANO_RULER_H + rows_above * new_row - middle).max(0.0)
}

pub(super) fn piano_grid_height(rows: usize, row_height: f32) -> f32 {
    PIANO_RULER_H + rows as f32 * row_height + 4.0
}

impl Studio {
    /// The edit a resize drag would commit after moving `ticks`, if any. A
    /// refused one says why when the pointer lets go.
    pub(super) fn piano_resize_preview(
        &mut self,
        roll: &PianoRoll,
        resize: &PianoResize,
        ticks: i64,
        step: i64,
        released: bool,
    ) -> Option<PianoEdit> {
        if !resize.is_current(roll) {
            self.piano_note_drag = None;
            self.status = "note edit canceled: the notes changed.".into();
            return None;
        }
        let delta = resize.legal_delta(ticks, step);
        if delta == 0 {
            if released && ticks != 0 {
                self.status = RESIZE_LIMIT.into();
            }
            return None;
        }
        if resize.conflicts(self, delta) {
            if released {
                self.error = Some(match resize.edge() {
                    ClipTrimEdge::Left => {
                        "can't resize: a note already starts at that pitch and tick.".into()
                    }
                    ClipTrimEdge::Right => TRIMMED_NOTE_ERROR.into(),
                });
            }
            return None;
        }
        Some(PianoEdit::Resize(resize.edge(), resize.lengths(delta)))
    }

    /// Lengthen (or shorten) every selected note by whole grid steps. Only
    /// the right ends move.
    pub(super) fn piano_step_lengths(&mut self, roll: &PianoRoll, steps: i64) -> bool {
        let resize = PianoResize::new(roll, &self.piano_selection, ClipTrimEdge::Right);
        let grid = self.effective_piano_division().ticks();
        let asked = steps.saturating_mul(grid);
        let delta = resize.legal_delta(asked, grid);
        if delta == 0 {
            if asked != 0 && !self.piano_selection.is_empty() {
                self.status = RESIZE_LIMIT.into();
            }
            return false;
        }
        self.apply_piano_edit(
            roll,
            PianoEdit::Resize(ClipTrimEdge::Right, resize.lengths(delta)),
        )
    }

    /// Alt + Space belongs to the note length chord while the piano roll has
    /// the keys, so it must not start playback. Neither must a key repeat,
    /// which sends a bare Space once Alt is let go first.
    pub(super) fn piano_holds_space(&self, ctx: &egui::Context) -> bool {
        self.detail == Detail::Clip
            && self.midi_detail_has_keys(ctx)
            && ctx.input(|input| {
                input.events.iter().all(|event| {
                    !matches!(event, egui::Event::Key {
                        key: egui::Key::Space, pressed: true, repeat: false, modifiers, ..
                    } if !modifiers.alt)
                })
            })
    }
}

pub(super) const RESIZE_LIMIT: &str =
    "can't resize further: one of the selected notes has reached its limit.";
