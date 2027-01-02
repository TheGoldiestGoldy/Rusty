// SPDX-License-Identifier: GPL-3.0-or-later
// Native, scale-aware MIDI note editor. Original drawing/editing implementation.

use super::*;

pub(super) const PIANO_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];
pub(super) const PIANO_ROW_H: f32 = 18.0;
/// Height of the selected-note controls above the grid.
const PIANO_NOTE_STRIP_H: f32 = 28.0;
/// The most the chord name takes at the right end of the note strip.
const PIANO_CHORD_W: f32 = 240.0;
/// GROOVE with its box, its knob and COMMIT GROOVE.
const PIANO_GROOVE_W: f32 = 340.0;
pub(super) const PIANO_RULER_H: f32 = 22.0;
pub(super) const PIANO_KEY_W: f32 = 58.0;

pub(super) fn snap_piano_tick(tick: i64, quantum: i64) -> i64 {
    nearest_edit_grid_tick(tick.max(0), 0, quantum.max(1))
}

/// Map a pointer Y inside the velocity lane to a bounded MIDI velocity.
/// Releasing outside the panel still yields 1..=127 rather than 0 or 255.
pub(super) fn velocity_from_lane_y(y: f32, top: f32, bottom: f32) -> u8 {
    if !y.is_finite() || bottom <= top {
        return 100;
    }
    let normalized = ((bottom - y) / (bottom - top)).clamp(0.0, 1.0);
    (normalized * 127.0).round().clamp(1.0, 127.0) as u8
}

// Center the first view on the selected clip's middle pitch, so expanding
// the editor reveals neighboring chord tones instead of an arbitrary octave.
fn initial_piano_scroll_offset(
    rows: &[u8],
    pitches: &[u8],
    viewport_height: f32,
    row_height: f32,
) -> f32 {
    let mut sorted = pitches
        .iter()
        .copied()
        .filter(|p| *p <= 127)
        .collect::<Vec<_>>();
    sorted.sort_unstable();
    let center_pitch = sorted.get(sorted.len() / 2).copied().unwrap_or(60);
    let center_row = rows
        .iter()
        .position(|pitch| *pitch == center_pitch)
        .or_else(|| {
            rows.iter()
                .enumerate()
                .min_by_key(|(_, pitch)| pitch.abs_diff(center_pitch))
                .map(|(index, _)| index)
        })
        .unwrap_or(0);
    (PIANO_RULER_H + (center_row as f32 + 0.5) * row_height - viewport_height * 0.5).max(0.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct PianoNoteId {
    pub(super) clip: u64,
    pub(super) index: usize,
}

pub(super) struct PianoNoteDrag {
    /// The note that was pressed.
    pub(super) id: PianoNoteId,
    /// Set for a resize, with every note it changes as it was at the press.
    pub(super) resize: Option<PianoResize>,
    pub(super) press: Pos2,
    /// Division, SNAP and scale frozen when the drag was accepted.
    pub(super) snap: EditGestureSnap<EditDivision>,
    preview: Option<PianoEdit>,
}

/// The chosen note area on the roll's shared time axis. It is kept next to
/// the note IDs so rests inside the span travel with a copy even though a
/// rest has no note to select.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PianoSpan {
    pub(super) start: i64,
    pub(super) end: i64,
}

/// One note in a copied phrase. `offset` is measured from the span's left
/// edge on the roll axis. It can be negative for an edge-crossing note.
#[derive(Clone, Debug)]
pub(super) struct PianoPhraseNote {
    pub(super) clip: u64,
    pub(super) offset: i64,
    pub(super) note: MidiNote,
}

/// A value snapshot of the selected phrase. UI state only: it is never
/// saved into the project or the shared clip clipboard.
#[derive(Clone, Debug)]
pub(super) struct PianoPhrase {
    /// Span length in ticks, including rests inside the selection.
    pub(super) span: i64,
    /// True only when the snapshot came from an explicitly armed range drag.
    pub(super) range: bool,
    pub(super) notes: Vec<PianoPhraseNote>,
}

pub(super) struct PianoClipView {
    pub(super) id: u64,
    pub(super) label: String,
    pub(super) color: Color32,
    pub(super) offset: i64,
    pub(super) length: i64,
}

pub(super) struct PianoRoll {
    pub(super) active: u64,
    pub(super) origin: i64,
    pub(super) span: i64,
    pub(super) clips: Vec<PianoClipView>,
    /// Only editable notes, projected onto the roll's shared time axis.
    pub(super) notes: BTreeMap<PianoNoteId, MidiNote>,
}

impl PianoRoll {
    pub(super) fn notes_of(&self, id: u64) -> impl Iterator<Item = (PianoNoteId, &MidiNote)> {
        self.notes
            .range(
                PianoNoteId { clip: id, index: 0 }..=PianoNoteId {
                    clip: id,
                    index: usize::MAX,
                },
            )
            .map(|(&id, note)| (id, note))
    }

    pub(super) fn clip_offset(&self, id: u64) -> i64 {
        self.clips
            .iter()
            .find(|clip| clip.id == id)
            .map_or(0, |clip| clip.offset)
    }

    pub(super) fn active_offset(&self) -> i64 {
        self.clip_offset(self.active)
    }

    /// Clip-local tick for a click at `roll_tick`. With SNAP the click
    /// floors to the preceding grid line of the roll's zero-based axis (or
    /// to the first line at or after the clip's start); without SNAP it is
    /// the exact tick. A click before the active clip is rejected.
    pub(super) fn placement_tick(&self, roll_tick: i64, grid: i64, snap: bool) -> Option<i64> {
        let offset = self.active_offset();
        if roll_tick < offset {
            return None;
        }
        if !snap {
            return Some(roll_tick - offset);
        }
        let grid = grid.max(1);
        let snapped = (roll_tick / grid) * grid;
        // A clip may start between grid lines. The first usable line is
        // ahead of its boundary if snapping down would go before it.
        let snapped = if snapped < offset {
            snapped.saturating_add(grid)
        } else {
            snapped
        };
        Some(snapped.saturating_sub(offset))
    }

    pub(super) fn clip_ids(&self) -> BTreeSet<u64> {
        self.clips.iter().map(|clip| clip.id).collect()
    }
}

pub(super) fn note_timing_reference(roll_tick: i64, clip_offset: i64, step: i64) -> Option<i64> {
    if step <= 0 || clip_offset < 0 || roll_tick < 0 {
        return None;
    }
    let first = clip_offset.checked_add((-clip_offset).rem_euclid(step))?;
    Some(nearest_edit_grid_tick(roll_tick.max(first), first, step))
}

pub(super) fn note_timing_offset_ms(
    map: &daw_core::TempoMap,
    sample_rate: u32,
    actual: i64,
    reference: i64,
) -> Option<f64> {
    if sample_rate == 0 || actual < 0 || reference < 0 {
        return None;
    }
    let frame = |tick| {
        map.sample_frame_at(MusicalTime::from_ticks(tick), sample_rate)
            .ok()
            .map(i128::from)
    };
    Some((frame(actual)? - frame(reference)?) as f64 * 1000.0 / f64::from(sample_rate))
}

pub(super) fn piano_note_name(pitch: u8) -> String {
    format!(
        "{}{}",
        PIANO_NAMES[(pitch % 12) as usize],
        i32::from(pitch) / 12 - 1
    )
}

/// Notes whose rectangles a rubber band touches.
fn notes_in_band<Id: Copy + Ord>(rects: &[(Id, Rect)], band: Rect) -> BTreeSet<Id> {
    rects
        .iter()
        .filter(|(_, rect)| rect.intersects(band))
        .map(|(id, _)| *id)
        .collect()
}

impl Studio {
    /// Finish note and velocity previews affecting this clip before another editor changes notes.
    /// Returned clip IDs map to whether the gesture changed their duration.
    pub(super) fn finish_piano_gestures(
        &mut self,
        clip_id: u64,
    ) -> Result<BTreeMap<u64, bool>, ()> {
        // The preview names notes by index, so it is void once they change.
        if self.piano_lanes.preview_refused
            && self.piano_lanes.refused_notes.iter().any(|(id, notes)| {
                !matches!(
                    self.piano_clip(*id).map(|clip| &clip.kind),
                    Some(ClipKind::Midi(midi)) if midi.notes == *notes
                )
            })
        {
            self.piano_note_drag = None;
            self.piano_lanes.cancel_gesture();
            self.piano_lanes.preview_refused = false;
            self.error = Some("the notes changed, so the waiting note edit was discarded.".into());
            return Ok(BTreeMap::new());
        }
        let note_matches = self
            .piano_note_drag
            .as_ref()
            .is_some_and(|drag| match &drag.resize {
                Some(resize) => resize.touches(clip_id),
                None => {
                    drag.id.clip == clip_id
                        || self.piano_selection.iter().any(|id| id.clip == clip_id)
                }
            });
        let lane_matches = self.piano_lanes.gesture_affects_clip(clip_id);
        if !note_matches && !lane_matches {
            return Ok(BTreeMap::new());
        }
        // Two independent previews cannot be applied atomically.
        if note_matches && lane_matches {
            self.refuse_piano_preview([clip_id]);
            return Err(());
        }
        let active = self
            .selected_clip_pair()
            .map(|(_, clip)| clip.id)
            .unwrap_or(clip_id);
        let Some(clip) = self.piano_clip(active).cloned() else {
            self.refuse_piano_preview([clip_id]);
            return Err(());
        };
        let mut roll = self.piano_roll(&clip);
        // The selection may have moved on since the preview was made.
        if !roll.clip_ids().contains(&clip_id)
            && let Some(owner) = self.piano_clip(clip_id).cloned()
        {
            roll = self.piano_roll(&owner);
        }
        let edit = if note_matches {
            self.piano_note_drag
                .as_ref()
                .and_then(|drag| drag.preview.clone())
        } else {
            self.piano_lanes.edit_for_clip(clip_id)
        };
        let targets = edit.as_ref().map_or_else(Vec::new, PianoEdit::note_ids);
        let waiting = self.piano_lanes.preview_refused;
        if waiting && let Some(first) = targets.first() {
            // Applying only the notes that are shown would silently drop the rest.
            if !targets.iter().all(|id| roll.notes.contains_key(id)) {
                self.error = Some(
                    "select every clip in the waiting note edit and extend any trimmed one, or press esc to cancel it."
                        .into(),
                );
                return Err(());
            }
            // Clips the edit leaves alone must not block or discard it.
            roll.clips
                .retain(|clip| targets.iter().any(|id| id.clip == clip.id));
            if !targets.iter().any(|id| id.clip == roll.active) {
                roll.active = first.clip;
            }
        }
        let mut changed = BTreeMap::new();
        if let Some(edit) = edit {
            let mut refused = false;
            let before = self.error.take();
            let applied =
                self.apply_piano_edit_with_changes(&roll, edit, &mut changed, &mut refused);
            // A retry that is rejected for any reason keeps waiting; cancel
            // is always available.
            refused |= waiting && !applied && self.error.is_some();
            if self.error.is_none() {
                self.error = before;
            }
            if refused {
                self.refuse_piano_preview(targets.iter().map(|id| id.clip));
                return Err(());
            }
        }
        if note_matches {
            self.piano_note_drag = None;
        } else {
            self.piano_lanes.take_edit_for_clip(clip_id);
        }
        self.piano_lanes.preview_refused = false;
        self.piano_lanes.refused_notes = Vec::new();
        Ok(changed)
    }

    /// Keep a preview the history budget refused until retry or cancel.
    fn refuse_piano_preview(&mut self, clips: impl IntoIterator<Item = u64>) {
        if !self.piano_lanes.preview_refused {
            let clips: BTreeSet<u64> = clips.into_iter().collect();
            self.piano_lanes.refused_notes = clips
                .into_iter()
                .filter_map(|id| match &self.piano_clip(id)?.kind {
                    ClipKind::Midi(midi) => Some((id, midi.notes.clone())),
                    _ => None,
                })
                .collect();
            self.piano_lanes.preview_refused = true;
        }
    }

    /// The clip that owns the held or waiting preview, which need not be the
    /// active one.
    fn piano_preview_owner(&self, active: u64) -> u64 {
        self.piano_note_drag
            .as_ref()
            .map(|drag| drag.id.clip)
            .or_else(|| self.piano_lanes.gesture().map(|&(owner, _)| owner))
            .unwrap_or(active)
    }

    /// Retry and cancel for a note edit the history budget refused. Shown on
    /// every editor tab, since the edit holds back note and history changes.
    pub(super) fn waiting_edit_bar(&mut self, ctx: &egui::Context) {
        if !self.piano_lanes.preview_refused {
            return;
        }
        let mut retry = false;
        let mut cancel = ctx.input(|input| input.key_pressed(egui::Key::Escape));
        egui::TopBottomPanel::bottom("waiting_note_edit").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("note edit not applied yet.");
                retry = ui
                    .button("retry")
                    .help("RETRY", "try to apply the waiting note edit again.")
                    .clicked();
                cancel |= ui
                    .button("cancel")
                    .help("CANCEL", "discard the waiting note edit.")
                    .clicked();
            });
        });
        if cancel {
            self.piano_note_drag = None;
            self.piano_lanes.cancel_gesture();
            self.piano_lanes.preview_refused = false;
            ctx.stop_dragging();
            self.status = "note edit canceled".into();
        } else if retry {
            let active = self.selected_clip.unwrap_or_default();
            if self
                .finish_piano_gestures(self.piano_preview_owner(active))
                .is_ok_and(|changed| !changed.is_empty())
            {
                self.error = None;
                self.status = "note edit applied".into();
            }
        }
    }

    fn note_timing_label(&self, roll: &PianoRoll, id: PianoNoteId, tick: i64) -> String {
        let division = self.piano_quantize.division;
        let Some(reference) =
            note_timing_reference(tick, roll.clip_offset(id.clip), division.ticks())
        else {
            return String::new();
        };
        let origin = if self.view == View::Arrangement {
            roll.origin
        } else {
            0
        };
        let mut label = format!(
            "{} straight · {:+} ticks",
            division.label(),
            tick - reference
        );
        if let (Some(a), Some(r)) = (origin.checked_add(tick), origin.checked_add(reference))
            && let Some(ms) = note_timing_offset_ms(&self.project.tempo_map, self.sample_rate, a, r)
        {
            label.push_str(&format!(" · {ms:+.3} ms"));
        }
        label
    }

    pub(super) fn piano_scale(&self, clip: &Clip) -> ScaleDefinition {
        clip.scale_override
            .or(self.project.global_scale)
            .unwrap_or(ScaleDefinition::new(PitchClass::C, ScaleMode::Major))
    }

    pub(super) fn piano_roll(&self, active: &Clip) -> PianoRoll {
        let mut clips: Vec<_> = if self.view == View::Arrangement {
            self.selected_arrangement_clips()
                .filter(|(_, clip)| {
                    clip.id != active.id
                        && matches!(clip.kind, ClipKind::Midi(_))
                        && clip.session_capture.is_none()
                })
                .map(|(track, clip)| (track.name.as_str(), clip))
                .collect()
        } else {
            Vec::new()
        };
        let name = self
            .project
            .tracks
            .iter()
            .find(|track| track.all_clips().any(|clip| clip.id == active.id))
            .map_or("MIDI", |track| track.name.as_str());
        clips.push((name, active));
        clips.sort_by_key(|(_, clip)| (clip.start, clip.id));
        let origin = clips[0].1.start.ticks();
        let mut span = 0;
        let mut notes = BTreeMap::new();
        let mut ranges: Vec<_> = clips
            .into_iter()
            .enumerate()
            .map(|(index, (name, clip))| {
                let offset = clip.start.ticks().saturating_sub(origin);
                let length = clip.duration.ticks();
                span = span.max(offset.saturating_add(length));
                if clip.session_capture.is_none()
                    && let ClipKind::Midi(midi) = &clip.kind
                {
                    for (index, note) in midi.notes.iter().enumerate() {
                        if visible_note_span(note, length).is_some() && note.pitch < 128 {
                            let id = PianoNoteId {
                                clip: clip.id,
                                index,
                            };
                            notes.insert(
                                id,
                                MidiNote {
                                    start: MusicalTime::from_ticks(
                                        offset.saturating_add(note.start.ticks()),
                                    ),
                                    ..note.clone()
                                },
                            );
                        }
                    }
                }
                PianoClipView {
                    id: clip.id,
                    label: format!("{} · {name}", index + 1),
                    color: eg_track_color(TrackKind::Midi, index),
                    offset,
                    length,
                }
            })
            .collect();
        // The active clip wins a click where two note bodies overlap.
        ranges.sort_by_key(|clip| clip.id == active.id);
        PianoRoll {
            active: active.id,
            origin,
            span,
            clips: ranges,
            notes,
        }
    }

    /// A note is visible for selection and editing unless FOLD hides its pitch.
    pub(super) fn piano_note_visible(&self, roll: &PianoRoll, note: &MidiNote) -> bool {
        if !self.fold {
            return true;
        }
        self.piano_clip(roll.active)
            .is_some_and(|clip| self.piano_scale(clip).contains_midi_note(note.pitch))
    }

    fn piano_bounds_of(&self, roll: &PianoRoll, ids: &BTreeSet<PianoNoteId>) -> Option<PianoSpan> {
        let mut bounds: Option<PianoSpan> = None;
        for (id, note) in &roll.notes {
            if !ids.contains(id) || !self.piano_note_visible(roll, note) {
                continue;
            }
            let start = note.start.ticks();
            let end = note_end(note);
            bounds = Some(match bounds {
                Some(span) => PianoSpan {
                    start: span.start.min(start),
                    end: span.end.max(end),
                },
                None => PianoSpan { start, end },
            });
        }
        bounds.filter(|span| span.end > span.start)
    }

    /// Recorded Session captures are protected performance data.
    pub(super) fn piano_selection_has_captured(&self) -> bool {
        if self
            .selected_clip_pair()
            .is_some_and(|(_, clip)| clip.session_capture.is_some())
        {
            return true;
        }
        self.view == View::Arrangement
            && self.selected_arrangement_clips().any(|(_, clip)| {
                clip.session_capture.is_some() && matches!(clip.kind, ClipKind::Midi(_))
            })
    }

    pub(super) fn piano_edit_protected(&self, roll: &PianoRoll) -> bool {
        // A retry writes only the clips in its roll; whatever has been selected
        // since, such as a recording, is not part of it.
        (!self.piano_lanes.preview_refused && self.piano_selection_has_captured())
            || self
                .piano_clip(roll.active)
                .is_some_and(|clip| clip.session_capture.is_some())
            || roll.clips.iter().any(|item| {
                self.piano_clip(item.id)
                    .is_some_and(|clip| clip.session_capture.is_some())
            })
    }

    pub(super) fn sync_piano_selection(&mut self, roll: &PianoRoll) {
        let clips = roll.clip_ids();
        if self.piano_selection_clips != clips {
            if self.piano_lanes.preview_refused {
                return;
            }
            self.piano_selection_clips = clips;
            self.piano_selected = None;
            self.piano_note_drag = None;
            self.piano_lanes.cancel_gesture();
            self.piano_rubber = None;
            self.piano_span = None;
            self.piano_insertion = None;
        }
        if self.piano_selected.is_none() {
            self.piano_selection.clear();
            self.piano_span = None;
            return;
        }
        let fold = self.fold;
        let scale = self
            .piano_clip(roll.active)
            .map(|clip| self.piano_scale(clip));
        self.piano_selection.retain(|id| {
            roll.notes.get(id).is_some_and(|note| {
                !fold
                    || scale
                        .as_ref()
                        .is_some_and(|scale| scale.contains_midi_note(note.pitch))
            })
        });
        self.piano_selected = self
            .piano_selected
            .filter(|id| self.piano_selection.contains(id))
            .or_else(|| self.piano_selection.first().copied());
        if self.piano_selection.is_empty() {
            self.piano_selected = None;
            self.piano_span = None;
        }
    }

    pub(super) fn piano_note_extent(&self, id: PianoNoteId) -> Option<PianoSpan> {
        let clip = self.piano_clip(self.selected_clip_pair()?.1.id)?.clone();
        let roll = self.piano_roll(&clip);
        let note = roll.notes.get(&id)?;
        let start = note.start.ticks();
        let end = note_end(note);
        (end > start).then_some(PianoSpan { start, end })
    }

    /// Retained span when one exists, else the extent of the selected notes.
    pub(super) fn piano_selection_span(&self, roll: &PianoRoll) -> Option<PianoSpan> {
        let bounds = self.piano_bounds_of(roll, &self.piano_selection)?;
        if let Some(span) = self.piano_span {
            return (span.end > span.start).then_some(span);
        }
        Some(bounds)
    }

    fn piano_playhead(&self, roll: &PianoRoll, clip: &Clip) -> Option<i64> {
        match self.view {
            View::Arrangement => {
                let tick = self
                    .tick_at_frame(self.playhead_frame)
                    .saturating_sub(roll.origin);
                (0..=roll.span).contains(&tick).then_some(tick)
            }
            View::Session => (self.playback_view == View::Session)
                .then(|| self.step_playhead_tick(clip))
                .flatten(),
        }
    }

    pub(super) fn piano_chord(
        &self,
        roll: &PianoRoll,
        playhead: Option<i64>,
        groove: &BTreeMap<PianoNoteId, (i64, i64)>,
    ) -> Option<String> {
        let notes: Vec<_> = roll
            .clips
            .iter()
            .flat_map(|clip| {
                roll.notes_of(clip.id).filter_map(move |(id, note)| {
                    let used = if self.piano_selection.is_empty() {
                        let (start, end) = groove.get(&id).copied().unwrap_or_else(|| {
                            (
                                note.start.ticks(),
                                note_end(note).min(clip.offset.saturating_add(clip.length)),
                            )
                        });
                        !note.muted && playhead.is_some_and(|tick| (start..end).contains(&tick))
                    } else {
                        self.piano_selection.contains(&id)
                    };
                    used.then(|| note.clone())
                })
            })
            .collect();
        daw_core::chord_name(&notes)
    }

    /// Arrangement ghosts follow song time. Session ghosts share the active
    /// slot's local tick zero. Neither view creates editable note IDs here.
    pub(super) fn piano_ghost_notes(&self, roll: &PianoRoll, through: i64) -> Vec<MidiNote> {
        if !self.piano_show_ghosts {
            return Vec::new();
        }
        let active_track = self.clip_track_id(roll.active);
        let editing = roll.clip_ids();
        let mut ghosts = Vec::new();
        for track in &self.project.tracks {
            let visible = self
                .piano_ghost_tracks
                .as_ref()
                .map_or(active_track == Some(track.id), |tracks| {
                    tracks.contains(&track.id)
                });
            if !visible {
                continue;
            }
            let arrangement = self.view == View::Arrangement;
            let clips = track
                .clips
                .iter()
                .filter(|_| arrangement)
                .chain(track.session_slots.values().filter(|_| !arrangement));
            for clip in clips {
                let offset = if arrangement {
                    clip.start.ticks().saturating_sub(roll.origin)
                } else {
                    0
                };
                if editing.contains(&clip.id)
                    || offset >= through
                    || offset.saturating_add(clip.duration.ticks()) <= 0
                {
                    continue;
                }
                let ClipKind::Midi(midi) = &clip.kind else {
                    continue;
                };
                for note in &midi.notes {
                    if let Some((start, end)) = visible_note_span(note, clip.duration.ticks()) {
                        let start = offset.saturating_add(start).max(0);
                        let end = offset.saturating_add(end).min(through);
                        if end > start {
                            ghosts.push(MidiNote {
                                start: MusicalTime::from_ticks(start),
                                duration: MusicalTime::from_ticks(end - start),
                                ..note.clone()
                            });
                        }
                    }
                }
            }
        }
        ghosts
    }

    fn piano_view_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button(eg_legend("VIEW"), |ui| {
            eg_menu_body(ui);
            ui.checkbox(&mut self.piano_note_names, "note names").help(
                "NOTE NAMES",
                "show pitch names on note bodies where there is room.",
            );
            ui.checkbox(&mut self.piano_velocity_colors, "color by velocity")
                .help(
                    "VELOCITY COLOR",
                    "use brighter, warmer note colors for higher velocities.",
                );
            ui.separator();
            ui.checkbox(&mut self.piano_show_ghosts, "ghost notes")
                .help(
                    "GHOST NOTES",
                    "show other midi clips in gray. ghost notes cannot be selected or edited.",
                );
            if ui
                .selectable_label(self.piano_ghost_tracks.is_none(), "follow active track")
                .help(
                    "ACTIVE TRACK",
                    "show other clips on the active clip's track.",
                )
                .clicked()
            {
                self.piano_ghost_tracks = None;
            }
            ui.menu_button("choose tracks", |ui| {
                eg_menu_body(ui);
                let active = self.selected_clip.and_then(|clip| self.clip_track_id(clip));
                let tracks: BTreeSet<_> = self
                    .piano_ghost_tracks
                    .clone()
                    .unwrap_or_else(|| active.into_iter().collect());
                for track in self
                    .project
                    .tracks
                    .iter()
                    .filter(|track| track.kind == TrackKind::Midi)
                {
                    let mut on = tracks.contains(&track.id);
                    if ui
                        .checkbox(&mut on, &track.name)
                        .help(
                            "GHOST TRACK",
                            "show this track's other midi clips in the background.",
                        )
                        .changed()
                    {
                        let selected = self
                            .piano_ghost_tracks
                            .get_or_insert_with(|| tracks.clone());
                        if on {
                            selected.insert(track.id);
                        } else {
                            selected.remove(&track.id);
                        }
                        self.piano_show_ghosts = true;
                    }
                }
            })
            .response
            .help(
                "GHOST TRACKS",
                "choose which midi tracks provide ghost notes.",
            );
        })
        .response
        .help(
            "PIANO VIEW",
            "choose note labels, velocity colors and visible ghost tracks.",
        );
    }

    pub(super) fn piano_positions(
        &self,
        roll: &PianoRoll,
        ticks: i64,
        pitch: impl Fn(u8) -> u8,
    ) -> Vec<(PianoNoteId, i64, u8)> {
        let selected = roll.clips.iter().flat_map(|clip| {
            roll.notes_of(clip.id)
                .filter(|(id, note)| {
                    self.piano_selection.contains(id) && self.piano_note_visible(roll, note)
                })
                .map(|(id, note)| (id, note, note.start.ticks().saturating_sub(clip.offset)))
        });
        // Stop the whole group if it reaches any owning clip's left edge.
        let targets: Vec<_> = selected.collect();
        let left = targets
            .iter()
            .map(|(_, _, start)| *start)
            .min()
            .unwrap_or(0);
        // Also keep a retained phrase boundary inside the roll so a leading
        // rest is not lost when a leftward move is clamped.
        let mut min_delta = -left;
        if let Some(span) = self.piano_span {
            min_delta = min_delta.max(-span.start);
        }
        let last_end = targets
            .iter()
            .map(|(_, note, start)| start.saturating_add(note.duration.ticks()))
            .max()
            .unwrap_or(0);
        let ticks = ticks.clamp(min_delta, i64::MAX - last_end);
        targets
            .into_iter()
            .map(|(id, note, _)| (id, ticks, pitch(note.pitch)))
            .collect()
    }

    pub(super) fn piano_move_conflicts(
        &self,
        positions: &[(PianoNoteId, i64, u8)],
        mut check: impl FnMut(u64, i64) -> bool,
    ) -> bool {
        // piano_positions emits each owner's targets contiguously. Only
        // its furthest projected end can determine whether growth is safe.
        positions
            .chunk_by(|(a, ..), (b, ..)| a.clip == b.clip)
            .any(|group| {
                let (id, delta, _) = group[0];
                if delta <= 0 {
                    return false;
                }
                let Some(Clip {
                    kind: ClipKind::Midi(midi),
                    ..
                }) = self.piano_clip(id.clip)
                else {
                    return true;
                };
                group
                    .iter()
                    .filter_map(|(target, ..)| midi.notes.get(target.index))
                    .map(note_end)
                    .max()
                    .is_some_and(|end| check(id.clip, end.saturating_add(delta)))
            })
    }

    pub(super) fn draw_or_stamp_note(
        &self,
        clip: &Clip,
        scale: ScaleDefinition,
        pitch: u8,
        tick: i64,
    ) -> PianoEdit {
        let start = MusicalTime::from_ticks(tick);
        let duration = MusicalTime::from_ticks(self.piano_note_length.ticks());
        let notes = if let Some(stamp) = self.piano_stamp {
            note_tools::chord_stamp(
                start,
                pitch,
                stamp.kind,
                stamp.inversion,
                duration,
                100,
                self.scale_lock.then_some(scale),
            )
        } else {
            vec![MidiNote {
                expression: None,
                step: Default::default(),
                pitch,
                start,
                duration,
                velocity: 100,
                muted: false,
            }]
        };
        PianoEdit::Insert(clip.id, notes)
    }

    /// Put a note or the chord stamp at each place, each as an undo step of its
    /// own: the button may be down again, and would hold the step open.
    fn draw_notes(&mut self, clip: u64, scale: ScaleDefinition, places: Vec<(u8, i64)>) -> bool {
        let mut drawn = false;
        for (pitch, tick) in places {
            // The note before this one is in the clip now.
            let Some(clip) = self.piano_clip(clip).cloned() else {
                break;
            };
            let roll = self.piano_roll(&clip);
            let edit = self.draw_or_stamp_note(&clip, scale, pitch, tick);
            self.close_undo_step();
            drawn |= self.apply_piano_edit(&roll, edit);
            self.close_undo_step();
        }
        drawn
    }

    pub(super) fn piano_editor(&mut self, ui: &mut egui::Ui, clip: &Clip) {
        let roll = self.piano_roll(clip);
        self.sync_piano_selection(&roll);
        let mut scale = self.piano_scale(clip);
        let mut root = scale.root.semitone();
        let mut mode = scale.mode;
        let mut changed_scale = false;
        let original_row_height = self.piano_view.row_height();
        let mut action: Option<PianoEdit> = None;
        // The notes that double-clicks made. A slow frame can hold several.
        let mut drawn: Vec<(u8, i64)> = Vec::new();
        let mut finish_gesture = false;
        let velocity_preview = self.piano_lanes.velocity_preview(clip.id);
        let playhead = self.piano_playhead(&roll, clip);
        let mut groove = BTreeMap::new();
        for range in &roll.clips {
            if let Some(clip) = self.piano_clip(range.id) {
                groove.extend(self.groove_ghosts(clip).into_iter().enumerate().filter_map(
                    |(index, span)| {
                        span.map(|(start, end)| {
                            (
                                PianoNoteId {
                                    clip: clip.id,
                                    index,
                                },
                                (
                                    range.offset.saturating_add(start),
                                    range.offset.saturating_add(end),
                                ),
                            )
                        })
                    },
                ));
            }
        }
        // A drum-rack track names its pad rows (notes 36..51) after the pads.
        let pad_labels = self
            .clip_track_id(clip.id)
            .and_then(|id| self.drum_pad_labels(id));
        let mut focus_clip = None;

        // Ember/Grid toolbar: display-face title, keys for toggles, mono
        // labels that whisper and values that speak.
        ui.horizontal_wrapped(|ui| {
            eg_heading(ui, "PIANO ROLL", eg_display(13.0), EG_PHOSPHOR);
            // As wide with 2 notes as with 9999, so that no new note wraps the keys.
            let count = format!("{:02} NOTES", roll.notes.len());
            ui.label(egui::RichText::new(format!("{count:<10}"))
                .font(eg_mono(9.5)).color(EG_ASH))
                .help("NOTES", "number of editable notes in the open clips.");
            if roll.clips.len() > 1 && let Some(active) = roll.clips.last() {
                egui::ComboBox::from_id_salt("piano_active_clip")
                    .selected_text(egui::RichText::new(&active.label).color(active.color))
                    .show_ui(ui, |ui| { eg_menu_body(ui);
                        for range in &roll.clips {
                            if ui.selectable_label(range.id == clip.id,
                                egui::RichText::new(&range.label).color(range.color))
                                .help("ACTIVE CLIP", "target new notes, the scale, groove and controller lanes to this clip.")
                                .clicked() {
                                focus_clip = Some(range.id);
                            }
                        }
                    }).response.help("ACTIVE CLIP", "change the destination for new notes and clip-specific controls.");
            }
            ui.add_space(EG_GRID);
            ui.label(egui::RichText::new("SCALE").font(eg_mono(9.0)).color(EG_ASH));
            egui::ComboBox::from_id_salt("piano_root")
                .selected_text(egui::RichText::new(PIANO_NAMES[root as usize]).font(eg_mono(11.0)))
                .width(46.0).show_ui(ui, |ui| { eg_menu_body(ui);
                    for (i, name) in PIANO_NAMES.iter().enumerate() {
                        if ui.selectable_value(&mut root, i as u8, *name).changed() {
                            changed_scale = true;
                        }
                    }
                }).response.help("ROOT", "root note of the clip's scale.");
            egui::ComboBox::from_id_salt("piano_mode")
                .selected_text(egui::RichText::new(format!("{mode:?}").to_uppercase()).font(eg_mono(11.0)))
                .width(116.0).show_ui(ui, |ui| { eg_menu_body(ui);
                    for value in ScaleMode::ALL {
                        if ui.selectable_value(&mut mode, value, format!("{value:?}"))
                            .changed() { changed_scale = true; }
                    }
                }).response.help("SCALE", "scale used for tinting, folding and the in-key guard.");
            ui.add_space(EG_GRID);
            let key = Vec2::new(78.0, 24.0);
            if eg_key(ui, "piano-highlight", key, "HIGHLIGHT", self.scale_highlight, EgKeyStyle::Toggle)
                .help("SCALE TINT", "tint the rows in the scale and light their keys; the root has the long lamp. settings > general sets the colour.").clicked() {
                self.scale_highlight = !self.scale_highlight;
            }
            if eg_key(ui, "piano-fold", Vec2::new(54.0, 24.0), "FOLD", self.fold, EgKeyStyle::Toggle)
                .help("FOLD", "show only the pitches in the scale.").clicked() {
                self.fold = !self.fold;
            }
            if ui
                .add_enabled(
                    self.piano_view.row_height() < PIANO_ROW_H_MAX,
                    egui::Button::new("PITCH +"),
                )
                .help(
                    "PITCH ZOOM IN",
                    "make pitch rows taller without changing notes or time zoom.",
                )
                .clicked()
            {
                self.piano_view.step_rows(PIANO_ROW_H_STEP);
            }
            if ui
                .add_enabled(
                    self.piano_view.row_height() > PIANO_ROW_H_MIN,
                    egui::Button::new("PITCH -"),
                )
                .help(
                    "PITCH ZOOM OUT",
                    "make pitch rows shorter without changing notes or time zoom.",
                )
                .clicked()
            {
                self.piano_view.step_rows(-PIANO_ROW_H_STEP);
            }
            if eg_key(ui, "piano-in-key", Vec2::new(64.0, 24.0), "IN KEY", self.scale_lock, EgKeyStyle::Toggle)
                .help("IN KEY", "only allow new notes in the scale.").clicked() {
                self.scale_lock = !self.scale_lock;
            }
            ui.add_space(EG_GRID);
            ui.label(egui::RichText::new("GRID").font(eg_mono(9.0)).color(EG_ASH));
            let effective = self.effective_piano_division();
            let shown = if self.piano_grid_mode == EditorGridMode::Adaptive {
                format!("{} ADAPT", effective.label())
            } else {
                effective.label().to_string()
            };
            egui::ComboBox::from_id_salt("piano_grid")
                .selected_text(egui::RichText::new(shown).font(eg_mono(11.0)))
                .width(78.0).show_ui(ui, |ui| { eg_menu_body(ui);
                    for division in EditDivision::ALL {
                        let current = self.piano_grid_mode == EditorGridMode::Fixed
                            && self.piano_edit_division == division;
                        if ui.selectable_label(current, division.label()).clicked() {
                            self.choose_piano_division(division);
                        }
                    }
                }).response.help("GRID", "draw on this grid or use it as the move increment. the chosen division is kept while adaptive is on.");
            if eg_key(ui, "piano-grid-adapt", Vec2::new(56.0, 24.0), "ADAPT",
                self.piano_grid_mode == EditorGridMode::Adaptive, EgKeyStyle::Toggle)
                .help("ADAPTIVE GRID", "on: the grid follows zoom and shows the finest readable division. off: it stays at the chosen division.").clicked() {
                self.piano_grid_mode = self.piano_grid_mode.toggled();
            }
            if eg_key(ui, "piano-snap", Vec2::new(50.0, 24.0), "SNAP", self.piano_snap, EgKeyStyle::Toggle)
                .help("SNAP", "snap notes to the grid. off: notes move by single ticks.").clicked() {
                self.piano_snap = !self.piano_snap;
            }
            ui.label(egui::RichText::new("LENGTH").font(eg_mono(9.0)).color(EG_ASH));
            egui::ComboBox::from_id_salt("piano_length")
                .selected_text(egui::RichText::new(self.piano_note_length.label()).font(eg_mono(11.0)))
                .width(55.0)
                .show_ui(ui, |ui| { eg_menu_body(ui);
                     for grid in PIANO_GRIDS {
                        ui.selectable_value(&mut self.piano_note_length, grid, grid.label());
                    }
                }).response.help("NOTE LENGTH", "length of new notes you draw.");
            ui.add_space(EG_GRID);
            action = self.piano_tools_menu(ui, clip.id);
            self.piano_view_menu(ui);
            if let Some(stamp) = self.piano_stamp
                && ui.button(format!("STAMP · {} ×", stamp.kind.label()))
                    .help("CHORD STAMP", "double-click empty grid to stamp this chord. click here or press esc to exit.").clicked() {
                self.piano_stamp = None;
            }
            // All of it on one line: a box at the edge does not wrap by itself,
            // and the key behind it would lie outside the window.
            if ui.available_size_before_wrap().x < PIANO_GROOVE_W {
                ui.end_row();
            } else {
                ui.add_space(EG_GRID);
            }
            self.clip_groove_section(ui, clip);
        });

        if let Some(id) = focus_clip
            && let Some(track) = self.clip_track_id(id)
        {
            let focused = self.piano_selected;
            self.select_arrangement_clip(track, id, false, true);
            self.piano_selected = focused;
            self.piano_keyboard_focus = true;
            self.piano_note_owned = true;
        }
        if changed_scale {
            scale = ScaleDefinition::new(PitchClass::new(root).unwrap_or(PitchClass::C), mode);
            if let Some(target) = self
                .project
                .tracks
                .iter_mut()
                .flat_map(Track::all_clips_mut)
                .find(|target| target.id == clip.id)
            {
                target.scale_override = Some(scale);
                self.dirty = true;
            }
        }
        // FOLD or a scale change can hide selected pitches immediately.
        self.sync_piano_selection(&roll);
        let mut timing_slot = None;
        // Exactly this tall with or without a note, so selecting never moves
        // the grid under the pointer.
        let (note_strip, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), PIANO_NOTE_STRIP_H),
            Sense::hover(),
        );
        let strip = egui::UiBuilder::new()
            .max_rect(note_strip)
            .layout(egui::Layout::left_to_right(egui::Align::Center));
        ui.scope_builder(strip, |ui| {
            // Without this an empty strip gives its height back.
            ui.expand_to_include_rect(ui.max_rect());
            if let Some(id) = self.piano_selected
                && let Some(note) = roll.notes.get(&id)
            {
                ui.add_space(EG_GRID);
                ui.label(
                    egui::RichText::new(piano_note_name(note.pitch))
                        .font(eg_mono(11.0))
                        .color(EG_EMBER),
                );
                if eg_key(
                    ui,
                    "piano-dup",
                    Vec2::new(46.0, 22.0),
                    "DUP",
                    false,
                    EgKeyStyle::Toggle,
                )
                .help("DUPLICATE NOTES", "copy the selection after itself (d).")
                .clicked()
                {
                    action = Some(PianoEdit::Duplicate);
                }
                if eg_key(
                    ui,
                    "piano-del",
                    Vec2::new(46.0, 22.0),
                    "DEL",
                    false,
                    EgKeyStyle::Toggle,
                )
                .help("DELETE NOTES", "delete the selected notes.")
                .clicked()
                {
                    action = Some(PianoEdit::Delete(self.piano_selection.clone()));
                }
                ui.label(egui::RichText::new("VEL").font(eg_mono(9.0)).color(EG_ASH));
                let mut level = f32::from(note.velocity.saturating_sub(1));
                let response = eg_fader(ui, &mut level, 126.0, 99.0, Vec2::new(120.0, 16.0), false, EG_AMBER)
                    .help(
                        "VELOCITY",
                        "how hard the selected note is played, 1 to 127. drag or wheel; double-click returns to 100.",
                    );
                let mut velocity = (level.round() as u8).saturating_add(1).clamp(1, 127);
                // The readout also takes a typed value, as the old slider did.
                // `add_sized` would grow the strip to fit, and move the grid.
                ui.spacing_mut().interact_size = Vec2::new(34.0, 18.0);
                let typed = ui.add(egui::DragValue::new(&mut velocity).range(1..=127).speed(0.5))
                    .help("VELOCITY", "type a velocity from 1 to 127, or drag the number.");
                timing_slot = Some((id, note.start.ticks(), Pos2::new(ui.cursor().left(), typed.rect.center().y)));
                if (response.changed() || typed.changed()) && velocity != note.velocity {
                    action = Some(PianoEdit::Velocities(vec![(id, velocity)]));
                }
            }
        });
        // Show all 128 MIDI pitches instead of clipping instruments and chords
        // outside C2–C7. Fold still filters rows to the current scale.
        let rows = (0_u8..=127_u8)
            .rev()
            .filter(|&note| !self.fold || scale.contains_midi_note(note))
            .collect::<Vec<_>>();
        let row_height = self.piano_view.row_height();
        let hidden = roll
            .notes
            .values()
            .filter(|note| !rows.contains(&note.pitch))
            .count();
        if hidden > 0 {
            ui.label(
                egui::RichText::new(format!(
                    "{hidden} notes outside the current fold or midi range are hidden, not deleted."
                ))
                .font(eg_mono(9.5))
                .color(EG_AMBER),
            );
        }
        let bar_ticks = self.bar_ticks().max(1);
        let bar_beats = bar_ticks as f32 / PPQ as f32;
        let bars = (1 + roll.span.saturating_sub(1) / bar_ticks).max(8);
        let canvas_ticks = bars.saturating_mul(bar_ticks);
        // Pixels per beat: Ctrl+scroll or Ctrl+= / Ctrl+- over the editor.
        let px_beat = self.piano_zoom;
        let key_zoom = self.take_key_zoom(ZoomTarget::Detail);
        let mut zoom_result: Option<(f32, f32)> = None;
        let width = PIANO_KEY_W + canvas_ticks as f32 / PPQ as f32 * px_beat;
        let height = piano_grid_height(rows.len(), row_height);
        let division = self.effective_piano_division();
        let quantum = division.ticks();
        let ghost_notes = self.piano_ghost_notes(&roll, canvas_ticks);

        // Leave room for the lane area (grip, selector row, lane) below.
        // The grid keeps at least ~110 px; the lane gives way first.
        let lane_chrome = LANE_GRIP_H + LANE_HEADER_H + 8.0;
        let lane_h = self
            .piano_lanes
            .height()
            .clamp(LANE_HEIGHT_MIN, LANE_HEIGHT_MAX)
            .min((ui.available_height() - lane_chrome - 110.0).max(LANE_HEIGHT_MIN));
        let lane_area = lane_chrome + lane_h;
        let viewport_height = (ui.available_height() - lane_area - 4.0).max(58.0);
        let scroll_area = egui::ScrollArea::both()
            .id_salt("piano_scroll")
            // A note drag should move the note, never the scroll viewport.
            .scroll_source(
                egui::scroll_area::ScrollSource::SCROLL_BAR
                    | egui::scroll_area::ScrollSource::MOUSE_WHEEL,
            )
            .auto_shrink([false, false])
            .min_scrolled_height(58.0)
            .max_height(viewport_height);
        let scroll_key = roll.clip_ids();
        let scroll_area = if self.piano_scroll_clip.as_ref() != Some(&scroll_key) {
            self.piano_scroll_clip = Some(scroll_key);
            let pitches = roll
                .notes
                .values()
                .map(|note| note.pitch)
                .collect::<Vec<_>>();
            scroll_area
                .horizontal_scroll_offset(0.0)
                .vertical_scroll_offset(initial_piano_scroll_offset(
                    &rows,
                    &pitches,
                    viewport_height,
                    row_height,
                ))
        } else {
            scroll_area
        };
        let scroll_area = match self.piano_view.pending_scroll.take() {
            Some(x) => scroll_area.horizontal_scroll_offset(x),
            None => scroll_area,
        };
        let scroll_area = match self.piano_view.take_scroll_y() {
            Some(y) => scroll_area.vertical_scroll_offset(y),
            None => scroll_area,
        };
        // Set before the grid is laid out, while the offset still fits the old row height.
        let scroll_area = if row_height == original_row_height {
            scroll_area
        } else {
            let (offset, viewport) = self.piano_view.shown;
            scroll_area.vertical_scroll_offset(zoomed_scroll_offset(
                offset,
                viewport,
                original_row_height,
                row_height,
            ))
        };
        let viewport_top = ui.cursor().top();
        let scroll_output = scroll_area.show(ui, |ui| {
                let (rect, canvas_response) = ui.allocate_exact_size(
                    Vec2::new(width, height), Sense::click_and_drag()
                );
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 0.0, EG_VOID);
                let visible = ui.clip_rect();
                help_at(ui, Rect::from_min_max(rect.min + Vec2::new(PIANO_KEY_W, 0.0), rect.max), "NOTE GRID",
                    "double-click to draw a note. click to set the paste line. right-click a note to delete it. ctrl+scroll zooms time and alt+scroll zooms pitch.");
                help_at(ui, Rect::from_min_size(Pos2::new(visible.left(), rect.top()), Vec2::new(PIANO_KEY_W, rect.height())),
                    "KEYS", "the pitch of each row. the root row is marked in ember.");
                if let Some(request) = wheel_zoom_request(ui, ZoomTarget::Detail, visible)
                    .or(key_zoom) {
                    let new_zoom = zoom_by(px_beat, request.factor, PIANO_ZOOM);
                    let scroll_x = visible.left() - rect.left();
                    let anchor_view_x = request.anchor_x
                        .filter(|x| *x >= visible.left() + PIANO_KEY_W)
                        .map_or(PIANO_KEY_W, |x| x - visible.left());
                    zoom_result = Some((new_zoom, zoom_anchor_offset(px_beat, new_zoom,
                        PIANO_KEY_W, scroll_x, anchor_view_x)));
                }
                // A captured edit keeps its rows until it ends.
                let busy = self.piano_note_drag.is_some()
                    || self.piano_lanes.gesture().is_some()
                    || self.piano_rubber.is_some();
                // `visible` reaches past the viewport by egui's clip margin,
                // so the offset is measured from where the viewport starts.
                let below_ruler = Rect::from_min_max(
                    Pos2::new(visible.left(), viewport_top + PIANO_RULER_H), visible.max);
                self.piano_view.row_zoom(ui, below_ruler, viewport_top - rect.top(), rows.len(), busy);
                 let origin = rect.left() + PIANO_KEY_W;
                 // Anchor x(tick) on the visible left edge so far ticks keep
                 // viewport-relative precision.
                 let view_left = visible.left().max(origin);
                 let (view_first, view_last) = viewport_tick_range(
                     visible.left(), visible.width(), origin, px_beat, canvas_ticks);
                 let anchor_tick = x_tick(origin, 0, view_left, px_beat);
                 let x_of = |tick: i64| tick_x(view_left, anchor_tick, tick, px_beat);
                 let bar_px = bar_beats * px_beat;
                 let first_bar = ((visible.left() - origin) / bar_px).floor().max(0.0) as i64;
                 let last_bar = ((visible.right() - origin) / bar_px).ceil().max(0.0) as i64;
                 let visible_bars = first_bar..=last_bar.min(bars);
                 let paint_stride = grid_paint_stride(quantum, px_beat);
                 let grid_dots = grid_ticks_in_range(
                     view_first.saturating_sub(quantum), view_last.saturating_add(quantum), quantum, paint_stride);
                // The highlight colour, or None while the highlight is off.
                let scale_tint = self
                    .scale_highlight
                    .then(|| self.settings.scale_tint.color());
                for (i, &pitch) in rows.iter().enumerate() {
                    let y = rect.top() + PIANO_RULER_H + i as f32 * row_height;
                    if y + row_height < visible.top() || y > visible.bottom() {
                        continue;
                    }
                    let key = (pitch % 12) as usize;
                    let is_black = matches!(key, 1 | 3 | 6 | 8 | 10);
                    let degree_of = |pitch: u8| {
                        let root = pitch % 12 == scale.root.semitone();
                        ScaleDegree::of(root, scale.contains_midi_note(pitch))
                    };
                    let degree = degree_of(pitch);
                    let row_color = scale_row_fill(scale_tint, degree, is_black);
                    let row_rect = Rect::from_min_size(
                        Pos2::new(rect.left() + PIANO_KEY_W, y),
                        Vec2::new(width - PIANO_KEY_W, row_height)
                    );
                    painter.rect_filled(row_rect, 0.0, row_color);
                    if let Some(tint) = scale_tint {
                        let above = i.checked_sub(1).map_or(ScaleDegree::Outside, |i| degree_of(rows[i]));
                        paint_scale_row_lines(&painter, row_rect, degree, above, tint);
                    }
                    // Light-chassis keyboard, like the native devices.
                    let key_rect = Rect::from_min_size(Pos2::new(rect.left(), y),
                        Vec2::new(PIANO_KEY_W - 1.0, row_height - 1.0));
                    let pad_label = pad_labels.as_ref().and_then(|labels| labels.get(&pitch));
                    if let Some(name) = pad_label {
                        // Flat pad cell: the pad's name instead of a key.
                        painter.rect_filled(key_rect, 0.0, Color32::from_rgb(247, 246, 242));
                        painter.rect_filled(Rect::from_min_size(key_rect.min,
                            Vec2::new(3.0, key_rect.height())), 0.0, EG_EMBER);
                        let short: String = name.to_uppercase().chars().take(8).collect();
                        painter.text(Pos2::new(key_rect.left() + 6.0, y + row_height * 0.5),
                            egui::Align2::LEFT_CENTER, short, eg_mono(8.5), EG_CHASSIS_INK);
                    } else if is_black {
                        painter.rect_filled(key_rect, 0.0, Color32::from_rgb(238, 236, 230));
                        painter.rect_filled(Rect::from_min_size(key_rect.min,
                            Vec2::new(PIANO_KEY_W * 0.62, row_height - 1.0)), 2.0,
                            Color32::from_rgb(34, 34, 34));
                    } else {
                        painter.rect_filled(key_rect, 0.0, Color32::from_rgb(247, 246, 242));
                    }
                    if let Some(tint) = scale_tint {
                        paint_scale_key_mark(&painter, key_rect, degree, tint);
                    }
                     let label = piano_note_name(pitch);
                    let label_color = if key == 0 { EG_CHASSIS_INK }
                        else { Color32::from_rgb(160, 157, 150) };
                    if !is_black && pad_label.is_none() {
                        // The marks take the edge of the keys, and the name moves in.
                        let edge = if scale_tint.is_some() { SCALE_MARK_W + 3.0 } else { 7.0 };
                        painter.text(Pos2::new(key_rect.right() - edge, y + row_height * 0.5),
                            egui::Align2::RIGHT_CENTER, label, eg_mono(9.0), label_color);
                    }
                    // Octave boundary gets the stronger hairline.
                    painter.line_segment([
                        Pos2::new(rect.left() + PIANO_KEY_W, y + row_height - 0.5),
                        Pos2::new(rect.right(), y + row_height - 0.5)
                    ], Stroke::new(1.0_f32, if key == 0 { EG_LINE2 } else { Color32::from_rgb(16, 16, 17) }));
                    painter.line_segment([
                        Pos2::new(rect.left(), y + row_height - 0.5),
                        Pos2::new(rect.left() + PIANO_KEY_W - 1.0, y + row_height - 0.5)
                    ], Stroke::new(1.0_f32, Color32::from_rgb(189, 186, 178)));
                    // FX-06 dot grid: grid cells are dots on each row line.
                    for &tick in &grid_dots {
                        if tick % bar_ticks == 0 {
                            continue;
                        }
                        let beat_line = tick % PPQ == 0;
                        painter.circle_filled(Pos2::new(x_of(tick), y + row_height - 0.5),
                            if beat_line { 1.0 } else { 0.6 },
                            if beat_line { EG_SMOKE } else { EG_LINE2 });
                    }
                }
                painter.line_segment([Pos2::new(rect.left() + PIANO_KEY_W - 0.5, rect.top()),
                    Pos2::new(rect.left() + PIANO_KEY_W - 0.5, rect.bottom())],
                    Stroke::new(1.0_f32, EG_LINE2));
                 for bar in visible_bars.clone() {
                     let x = x_of(bar * bar_ticks);
                    painter.line_segment([Pos2::new(x, rect.top() + PIANO_RULER_H),
                        Pos2::new(x, rect.bottom())],
                        Stroke::new(1.0_f32, if bar % 4 == 0 { EG_LINE2 } else { EG_LINE }));
                }
                 // Dim the grid past the open clips but leave room to draw.
                 let clip_end_x = x_of(roll.span);
                if clip_end_x < rect.right() {
                    painter.rect_filled(Rect::from_min_max(
                        Pos2::new(clip_end_x, rect.top() + PIANO_RULER_H), rect.max), 0.0,
                        Color32::from_black_alpha(150));
                    painter.line_segment([Pos2::new(clip_end_x, rect.top() + PIANO_RULER_H),
                        Pos2::new(clip_end_x, rect.bottom())], Stroke::new(1.0_f32, EG_ASH));
                }

                 let row_of = |pitch| rows.iter().position(|&row_pitch| row_pitch == pitch);
                 let rect_of = |pitch, start, end| {
                     let row = row_of(pitch)?;
                     let y = rect.top() + PIANO_RULER_H + row as f32 * row_height + 1.0;
                     Some(Rect::from_min_size(Pos2::new(x_of(start), y),
                         Vec2::new((x_of(end) - x_of(start)).max(6.0), row_height - 3.0)))
                 };
                 let grid_visible = Rect::from_min_max(
                     Pos2::new(visible.left().max(origin), visible.top() + PIANO_RULER_H), visible.max);
                 let note_painter = painter.with_clip_rect(grid_visible);
                 for ghost in &ghost_notes {
                     if let Some(bounds) = rect_of(ghost.pitch, ghost.start.ticks(), note_end(ghost))
                         && bounds.intersects(grid_visible) {
                         note_painter.rect_filled(bounds, 2.0, EG_SMOKE);
                     }
                 }

                 let mut note_rects = Vec::new();
                 let mut widgets = Vec::new();
                 let mut moving = BTreeMap::new();
                 let mut preview_velocity = velocity_preview.clone();
                 // Where each note in view answers the pointer.
                 let mut bodies = Vec::new();
                 for range in &roll.clips {
                     for (id, note) in roll.notes_of(range.id) {
                         let end = note_end(note).min(range.offset.saturating_add(range.length));
                         if let Some(bounds) = rect_of(note.pitch, note.start.ticks(), end)
                             && bounds.intersects(grid_visible) {
                             bodies.push((id, note.pitch, bounds));
                         }
                     }
                 }
                 let reach = note_reach(bodies);
                 for range in &roll.clips {
                     for (id, note) in roll.notes_of(range.id) {
                         let start = note.start.ticks();
                         let end = note_end(note).min(range.offset.saturating_add(range.length));
                         let Some(bounds) = rect_of(note.pitch, start, end) else { continue };
                         let captured = self.piano_note_drag.as_ref().is_some_and(|drag| drag.id == id)
                             || self.piano_lanes.drags_note_stems(id);
                         let body = bounds.intersect(grid_visible);
                         if !body.is_positive() && !captured { continue; }
                         note_rects.push((id, body));
                         let hit_rect = reach.get(&id).copied().unwrap_or(bounds).intersect(grid_visible);
                         let mut hovered = false;
                         let mut edge = None;
                         if self.piano_stamp.is_none() {
                             let response = ui.interact(hit_rect, ui.id().with(("piano_note", id.clip, id.index)),
                                 Sense::click_and_drag());
                             hovered = response.hovered();
                             // Alt drags velocity, so it shows no edge.
                             edge = match &self.piano_note_drag {
                                 Some(drag) => drag.resize.as_ref()
                                     .filter(|_| drag.id == id).map(PianoResize::edge),
                                 None => response.hover_pos()
                                     .filter(|_| !ui.input(|input| input.modifiers.alt))
                                     .and_then(|pos| note_edge_in(bounds, hit_rect, pos.x)),
                             };
                             if edge.is_some() {
                                 ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                             }
                             let primary = egui::PointerButton::Primary;
                             let stopped = response.drag_stopped_by(primary);
                             let pointer = response.interact_pointer_pos()
                                 .or_else(|| ui.input(|input| input.pointer.latest_pos()));
                             if response.drag_started_by(primary) && !second_press_elsewhere(&response) && !self.piano_lanes.preview_refused && !ui.input(|i| i.key_pressed(egui::Key::Escape)) && let Some(pos) = pointer {
                                 if !self.piano_selection.contains(&id) { self.select_note(id, false); }
                                 self.piano_selected = Some(id);
                                 let press = pos - response.total_drag_delta().unwrap_or(Vec2::ZERO);
                                 if ui.input(|input| input.modifiers.alt) {
                                     let base = self.velocity_targets(&roll.notes);
                                     self.piano_lanes.begin_note_stems(clip.id, id, press.y, base);
                                 } else {
                                     let resize = note_edge_in(bounds, hit_rect, press.x)
                                         .map(|edge| PianoResize::new(&roll, &self.piano_selection, edge));
                                     self.piano_note_drag = Some(PianoNoteDrag { id, resize, press,
                                         snap: EditGestureSnap {
                                         grid: division, enabled: self.piano_snap, px_per_quarter: px_beat,
                                         scroll_x: visible.left() - rect.left(), time_origin_x: PIANO_KEY_W },
                                         preview: None });
                                 }
                             }
                             if let Some(pos) = pointer && (response.dragged() || stopped) && !self.piano_lanes.preview_refused {
                                 if let Some((resize, press, frozen)) = self.piano_note_drag.as_ref()
                                     .filter(|drag| drag.id == id)
                                     .map(|drag| (drag.resize.clone(), drag.press, drag.snap)) {
                                     let delta = pos - press;
                                     let raw = frozen.raw_ticks(delta.x.abs());
                                     let drag_quantum = frozen.grid.ticks();
                                     let ticks = if frozen.enabled { snap_piano_tick(raw, drag_quantum) } else { raw }
                                         * if delta.x < 0.0 { -1 } else { 1 };
                                     let preview = if let Some(resize) = resize {
                                         let step = if frozen.enabled { drag_quantum } else { 1 };
                                         self.piano_resize_preview(&roll, &resize, ticks, step, stopped)
                                     } else {
                                         let steps = (delta.y / row_height).round() as i64;
                                         let positions = self.piano_positions(&roll, ticks, |pitch| {
                                             row_of(pitch).map_or(pitch, |row| {
                                                 rows[(row as i64 + steps).clamp(0, rows.len() as i64 - 1) as usize]
                                             })
                                         });
                                         let conflict = self.piano_move_conflicts(&positions, |clip, end|
                                             self.piano_growth_conflict(clip, end));
                                         if !conflict {
                                             moving.extend(positions.iter().map(|&(id, ticks, pitch)| (id, (ticks, pitch))));
                                             Some(PianoEdit::Positions(positions))
                                         } else {
                                             if stopped {
                                                 self.error = Some(TRIMMED_NOTE_ERROR.into());
                                             }
                                             None
                                         }
                                     };
                                     if let Some(drag) = &mut self.piano_note_drag {
                                         drag.preview = preview;
                                     }
                                     if stopped {
                                         finish_gesture = true;
                                     }
                                 } else if self.piano_lanes.drags_note_stems(id) {
                                    preview_velocity = self.piano_lanes.drag_note_stems(pos.y);
                                     if stopped {
                                         finish_gesture = true;
                                     }
                                 }
                             }
                             // A click of the mouse belongs to the note it went down on.
                             let keyed = response.clicked() && !response.clicked_by(primary);
                             // A quick drag can be a click too: the note moves, and that is all.
                             if keyed || !clicks_on(&response).is_empty() && !stopped {
                                 self.select_note(id, ui.input(|input| input.modifiers.command || input.modifiers.shift));
                             }
                             if response.secondary_clicked() {
                                 action = Some(PianoEdit::Delete(BTreeSet::from([id])));
                             }
                             if hovered || response.dragged() {
                                 let tick = moving.get(&id).map_or(start, |&(delta, _)| start.saturating_add(delta));
                                 response.help("NOTE", format!(
                                     "{} · {} · velocity {}. {}. drag to move, drag either end to resize. shift+left or right changes length by a grid step.",
                                     range.label, piano_note_name(note.pitch), note.velocity,
                                     self.note_timing_label(&roll, id, tick)));
                             }
                         }
                         widgets.push((id, note, bounds, range.color, end, hovered, edge));
                     }
                 }
                 let mut resizing: Option<(ClipTrimEdge, BTreeMap<PianoNoteId, i64>)> = None;
                 if let Some(drag) = &self.piano_note_drag {
                     match &drag.preview {
                         Some(PianoEdit::Positions(positions)) => {
                             moving.extend(positions.iter().map(|&(id, ticks, pitch)| (id, (ticks, pitch))));
                         }
                         Some(PianoEdit::Resize(edge, lengths)) => {
                             resizing = Some((*edge, lengths.iter().copied().collect()));
                         }
                         _ => {}
                     }
                 }
                 if let Some((id, tick, _)) = &mut timing_slot
                     && let Some(&(delta, _)) = moving.get(id)
                 {
                     *tick = tick.saturating_add(delta);
                 }
                 for (id, note, bounds, color, end, hovered, edge) in widgets {
                     let start = note.start.ticks();
                     let preview = if let Some(&(ticks, pitch)) = moving.get(&id) {
                         rect_of(pitch, start.saturating_add(ticks), end.saturating_add(ticks)).unwrap_or(bounds)
                     } else if let Some((side, &length)) = resizing.as_ref()
                         .and_then(|(side, lengths)| lengths.get(&id).map(|length| (*side, length))) {
                         let (from, to) = match side {
                             // The stored end stays, so the start takes the change.
                             ClipTrimEdge::Left => (note_end(note).saturating_sub(length), end),
                             ClipTrimEdge::Right => (start, start.saturating_add(length)),
                         };
                         rect_of(note.pitch, from, to).unwrap_or(bounds)
                     } else {
                         bounds
                     };
                     let selected = self.piano_selection.contains(&id);
                     let velocity = preview_velocity.get(&id).copied().unwrap_or(note.velocity);
                     let fraction = f32::from(velocity) / 127.0;
                     let multi = roll.clips.len() > 1;
                     let body = if note.muted {
                         EG_SMOKE
                     } else if self.piano_velocity_colors {
                         eg_segment_color(fraction).gamma_multiply(0.45 + 0.55 * fraction)
                     } else if multi {
                         color
                     } else if selected {
                         EG_EMBER
                     } else if hovered {
                         EG_BONE
                     } else {
                         EG_BONE.gamma_multiply(0.45 + 0.55 * fraction)
                     };
                     note_painter.rect_filled(preview, 2.0, body);
                     note_painter.rect_stroke(preview, 2.0, Stroke::new(1.0_f32, EG_VOID),
                         egui::StrokeKind::Inside);
                     if multi && (self.piano_velocity_colors || note.muted) {
                         note_painter.rect_filled(Rect::from_min_size(preview.min, Vec2::new(3.0, preview.height())),
                             1.0, color);
                     }
                     for dx in [3.0, 5.0] {
                         note_painter.line_segment([
                             Pos2::new(preview.right() - dx, preview.top() + 4.0),
                             Pos2::new(preview.right() - dx, preview.bottom() - 4.0)],
                             Stroke::new(1.0_f32, Color32::from_black_alpha(140)));
                     }
                     if selected { eg_crop_marks(&note_painter, preview.expand(2.0), EG_EMBER); }
                     if let Some(edge) = edge {
                         let x = match edge {
                             ClipTrimEdge::Left => preview.left() + 1.0,
                             ClipTrimEdge::Right => preview.right() - 1.0,
                         };
                         note_painter.vline(x, preview.y_range(), Stroke::new(2.0_f32, EG_COBALT));
                     }
                     if self.piano_note_names && preview.width() >= 31.0 {
                         let pitch = moving.get(&id).map_or(note.pitch, |&(_, pitch)| pitch);
                         note_painter.text(preview.left_center() + Vec2::new(5.0, 0.0),
                             egui::Align2::LEFT_CENTER, piano_note_name(pitch), eg_mono(9.0),
                             if body.r() < 150 { EG_BONE } else { EG_CHASSIS_INK });
                     }
                     if !moving.contains_key(&id) && let Some(&(start, end)) = groove.get(&id)
                         && let Some(marker) = rect_of(note.pitch, start, end)
                         && (marker.left() - bounds.left()).abs() >= 1.0 {
                         note_painter.rect_stroke(marker, 2.0,
                             Stroke::new(1.0_f32, EG_EMBER.gamma_multiply(0.75)), egui::StrokeKind::Inside);
                         note_painter.vline(marker.left() + 0.5, marker.y_range(), Stroke::new(2.0_f32, EG_EMBER));
                     }
                     if preview_velocity.contains_key(&id) && self.piano_selected == Some(id) {
                         note_painter.text(preview.right_top() + Vec2::new(6.0, -2.0),
                             egui::Align2::LEFT_BOTTOM, format!("VEL {velocity}"), eg_mono(10.0), EG_EMBER);
                     }
                 }

                // Retained span: a cobalt outline while selected notes stay
                // ember, matching the reference screens.
                if !self.piano_selection.is_empty()
                    && let Some(span) = self.piano_selection_span(&roll)
                {
                    let mut low = None;
                    let mut high = None;
                    for (id, note) in &roll.notes {
                        if self.piano_selection.contains(id) {
                            low = Some(low.map_or(note.pitch, |pitch: u8| pitch.min(note.pitch)));
                            high = Some(high.map_or(note.pitch, |pitch: u8| pitch.max(note.pitch)));
                        }
                    }
                    if let (Some(low), Some(high)) = (low, high)
                        && let (Some(top), Some(bottom)) = (row_of(high), row_of(low))
                    {
                        let band = Rect::from_min_max(
                            Pos2::new(
                                x_of(span.start),
                                rect.top() + PIANO_RULER_H + top as f32 * row_height,
                            ),
                            Pos2::new(
                                x_of(span.end),
                                rect.top()
                                    + PIANO_RULER_H
                                    + (bottom + 1) as f32 * row_height,
                            ),
                        );
                        note_painter.rect_stroke(band.intersect(grid_visible), 0.0,
                            Stroke::new(1.0_f32, EG_COBALT), egui::StrokeKind::Inside);
                    }
                }

                // Pin the bar ruler to the scroll viewport. A ruler painted
                // only at rect.top() disappears when scrolling vertically.
                let pinned_top = ui.clip_rect().top();
                let pinned = Rect::from_min_size(
                    Pos2::new(rect.left(), pinned_top),
                    Vec2::new(width, PIANO_RULER_H),
                );
                painter.rect_filled(pinned, 0.0, EG_CARBON);
                 help_at(ui, pinned, "CLIP RULER", "click here to set the paste line. bars from the start of the earliest open clip.");
                painter.line_segment([
                    Pos2::new(pinned.left(), pinned.bottom() - 0.5),
                    Pos2::new(pinned.right(), pinned.bottom() - 0.5),
                ], Stroke::new(1.0_f32, EG_LINE2));
                 for bar in visible_bars {
                     let x = x_of(bar * bar_ticks);
                    if x + 28.0 < ui.clip_rect().left() || x > ui.clip_rect().right() {
                        continue;
                    }
                    let major = bar % 4 == 0;
                    painter.line_segment([Pos2::new(x + 0.5, pinned_top + if major { 8.0 } else { 13.0 }),
                        Pos2::new(x + 0.5, pinned.bottom() - 1.0)],
                        Stroke::new(1.0_f32, if major { EG_BONE } else { EG_ASH }));
                    painter.text(
                        Pos2::new(x + 5.0, pinned_top + PIANO_RULER_H * 0.5),
                        egui::Align2::LEFT_CENTER, format!("{:02}", bar + 1),
                        eg_mono(10.0), if major { EG_BONE } else { EG_ASH },
                    );
                    for beat in 1..bar_beats.round().max(1.0) as usize {
                        let bx = x + beat as f32 * px_beat + 0.5;
                        painter.line_segment([Pos2::new(bx, pinned.bottom() - 5.0),
                            Pos2::new(bx, pinned.bottom() - 1.0)], Stroke::new(1.0_f32, EG_SMOKE));
                    }
                }
                 if let Some(tick) = playhead {
                     let px = x_of(tick);
                    let reduce_motion = ui.ctx().style().animation_time <= 0.0;
                    eg_playhead(&painter, px, pinned.bottom(), rect.bottom(), self.playing, reduce_motion);
                    eg_playhead_cap(&painter, px, pinned_top + 3.0);
                }
                // The paste line is cobalt and static. The playhead above is
                // animated and ember, so the two never read as the same mark.
                if let Some(tick) = self.piano_insertion {
                    let px = x_of(tick);
                    if px >= origin && px <= rect.right() {
                        painter.line_segment(
                            [Pos2::new(px + 0.5, pinned_top + 4.0), Pos2::new(px + 0.5, rect.bottom())],
                            Stroke::new(1.0_f32, EG_COBALT));
                        painter.rect_filled(
                            Rect::from_min_size(Pos2::new(px, pinned_top + 4.0), Vec2::new(7.0, 9.0)),
                            0.0, EG_COBALT);
                    }
                }
                // Keyboard corner stays black so the key column reads as hardware.
                let corner = Rect::from_min_size(pinned.min, Vec2::new(PIANO_KEY_W, PIANO_RULER_H));
                painter.rect_filled(corner, 0.0, EG_VOID);
                eg_label(&painter, corner.left_center() + Vec2::new(8.0, 0.0),
                    egui::Align2::LEFT_CENTER, "KEYS", EG_ASH);

                 // Drag a box on empty grid to select notes (Ctrl/Shift adds).
                 // A single onset selects notes, not the air around a chord.
                 // A band across successive onsets keeps its phrase rests.
                 // An additive band preserves an existing span when it selects
                 // no new notes, and unions it with the new area when it does.
                 if drag_begins(&canvas_response)
                     && let Some(pos) = canvas_response.interact_pointer_pos() {
                     let from = pos - canvas_response.total_drag_delta().unwrap_or(Vec2::ZERO);
                     if grid_visible.contains(from) { self.piano_rubber = Some(from); }
                }
                if let (Some(from), Some(pos)) = (self.piano_rubber, canvas_response.interact_pointer_pos())
                    && (canvas_response.dragged() || canvas_response.drag_stopped()) {
                     let band = Rect::from_two_pos(from, pos).intersect(grid_visible);
                    painter.rect_filled(band, 0.0, EG_COBALT.gamma_multiply(0.10));
                    painter.rect_stroke(band, 0.0, Stroke::new(1.0_f32, EG_COBALT),
                        egui::StrokeKind::Inside);
                    if canvas_response.drag_stopped() {
                        let hit = notes_in_band(&note_rects, band);
                        let additive = ui.input(|i| i.modifiers.command || i.modifiers.shift);
                        let band_start = x_tick(view_left, anchor_tick, band.left(), px_beat).max(0);
                        let band_end = x_tick(view_left, anchor_tick, band.right(), px_beat).max(band_start);
                        let band_span = if self.piano_snap {
                            let grid = quantum.max(1);
                            PianoSpan {
                                start: band_start / grid * grid,
                                end: band_end.saturating_add(grid - 1) / grid * grid,
                            }
                        } else {
                            PianoSpan { start: band_start, end: band_end }
                        };
                        let previous_selection = if additive {
                            self.piano_selection.clone()
                        } else {
                            BTreeSet::new()
                        };
                        let previous_span = self.piano_span;
                        let previous_bounds = if additive {
                            previous_span.or_else(|| {
                                self.piano_bounds_of(&roll, &previous_selection)
                            })
                        } else {
                            None
                        };
                        if !additive {
                            self.piano_selection.clear();
                        }
                        self.piano_selection.extend(hit.iter().copied());
                        self.piano_selected = self.piano_selection.iter().next().copied();
                        let mut starts = roll.notes.iter()
                            .filter(|(id, _)| self.piano_selection.contains(id))
                            .map(|(_, note)| note.start.ticks());
                        let first = starts.next();
                        if (!additive || previous_span.is_none()) && starts.all(|tick| Some(tick) == first) {
                            self.piano_span = None;
                        } else if additive {
                            let added = hit.iter().any(|id| !previous_selection.contains(id));
                            self.piano_span = if added {
                                Some(match previous_bounds {
                                    Some(previous) => PianoSpan {
                                        start: previous.start.min(band_span.start),
                                        end: previous.end.max(band_span.end),
                                    },
                                    None => band_span,
                                })
                            } else {
                                previous_span
                            };
                        } else {
                            self.piano_span = Some(band_span);
                        }
                        self.piano_rubber = None;
                    }
                }
                for Click { at: pos, second } in clicks_on(&canvas_response) {
                    // A click on the pinned ruler sets the paste line. It never
                    // draws a note, and the line stays until the clip changes.
                    if pos.x >= rect.left() + PIANO_KEY_W
                        && pos.y >= pinned_top
                        && pos.y < pinned_top + PIANO_RULER_H
                    {
                        let raw = x_tick(view_left, anchor_tick, pos.x, px_beat).max(0);
                        if let Some(local) = roll.placement_tick(raw, quantum, self.piano_snap) {
                            let tick = roll.active_offset().saturating_add(local);
                            self.piano_insertion = Some(tick);
                            self.status = format!(
                                "paste line at tick {tick}. ctrl+v pastes the copied notes here."
                            );
                        } else {
                            self.piano_insertion = None;
                            self.status = "click at or after the active clip's start.".into();
                        }
                    }
                    // Empty grid: one click moves the paste line, two make a note.
                    if !grid_visible.contains(pos)
                        || pos.y < rect.top() + PIANO_RULER_H
                        // In stamp mode the notes take no clicks of their own.
                        || note_rects.iter().any(|(_, body)| body.contains(pos))
                    {
                        continue;
                    }
                    let raw = x_tick(view_left, anchor_tick, pos.x, px_beat);
                    let tick = roll.placement_tick(raw, quantum, self.piano_snap);
                    if second {
                        let row = ((pos.y - rect.top() - PIANO_RULER_H) / row_height).floor() as usize;
                        if let Some(&pitch) = rows.get(row)
                            && let Some(tick) = tick
                            && (self.piano_stamp.is_some() || !self.scale_lock || scale.contains_midi_note(pitch))
                        {
                            drawn.push((pitch, tick));
                        }
                    } else if !ui.input(|i| i.modifiers.command || i.modifiers.shift) {
                        self.piano_selection.clear();
                        self.piano_selected = None;
                        self.piano_span = None;
                        self.piano_insertion = tick.map(|local| roll.active_offset().saturating_add(local));
                    }
                }
            });
        self.piano_view.shown = (
            scroll_output.state.offset.y,
            scroll_output.inner_rect.height(),
        );
        let mut taken = note_strip.left();
        if let Some((id, tick, pos)) = timing_slot {
            let timing = ui.painter().text(
                pos,
                egui::Align2::LEFT_CENTER,
                self.note_timing_label(&roll, id, tick),
                eg_mono(10.0),
                EG_ASH,
            );
            taken = timing.right().max(pos.x);
        }
        // A toolbar that does not fit makes the strip wider than the window.
        let end = note_strip.right().min(ui.clip_rect().right() - EG_GRID);
        let room = Rect::from_x_y_ranges(
            (taken + 12.0).max(end - PIANO_CHORD_W)..=end,
            note_strip.y_range(),
        );
        paint_chord_name(ui, room, self.piano_chord(&roll, playhead, &groove));
        // A zoom that arrives during a note drag waits until the drag ends.
        let zoom_result = if self.piano_note_drag.is_some() {
            if zoom_result.is_some() {
                self.queued_piano_zoom = zoom_result;
            }
            None
        } else {
            zoom_result.or(self.queued_piano_zoom.take())
        };
        if let Some((zoom, scroll_x)) = zoom_result
            && (zoom - self.piano_zoom).abs() > f32::EPSILON
        {
            self.piano_zoom = zoom;
            self.piano_view.pending_scroll = Some(scroll_x);
            ui.ctx().request_repaint();
        }
        let origin_x = scroll_output.inner_rect.left() - scroll_output.state.offset.x + PIANO_KEY_W;
        if self.piano_lanes.preview_refused {
            let gesture = self.piano_lanes.gesture().cloned();
            ui.add_enabled_ui(false, |ui| {
                self.piano_lane_area(
                    ui,
                    clip,
                    &roll,
                    playhead,
                    origin_x,
                    px_beat,
                    scroll_output.inner_rect,
                    &mut finish_gesture,
                );
            });
            if let Some((owner, gesture)) = gesture {
                self.piano_lanes.set_gesture(owner, gesture);
            }
        } else if let Some(edit) = self.piano_lane_area(
            ui,
            clip,
            &roll,
            playhead,
            origin_x,
            px_beat,
            scroll_output.inner_rect,
            &mut finish_gesture,
        ) {
            action = Some(edit);
        }
        if finish_gesture
            && let Ok(changed) = self.finish_piano_gestures(self.piano_preview_owner(clip.id))
            && !changed.is_empty()
        {
            self.piano_keyboard_focus = true;
            self.piano_note_owned = true;
            self.edit_focus = EditFocus::Clips;
        }
        let edited = action.is_some_and(|action| self.apply_piano_edit(&roll, action));
        if self.draw_notes(clip.id, scale, drawn) || edited {
            self.piano_keyboard_focus = true;
            self.piano_note_owned = true;
            self.edit_focus = EditFocus::Clips;
        }
    }
}

/// The chord's name, at the right end of `room`. A name that is too long ends
/// with "…" and stands whole in its help.
fn paint_chord_name(ui: &mut egui::Ui, room: Rect, chord: Option<String>) {
    if !room.is_positive() {
        return;
    }
    let help = "names the note selection, or the notes sounding under the playhead.";
    let (name, color, help) = match chord {
        Some(name) => {
            let help = format!("{name}. {help}");
            (name, EG_EMBER, help)
        }
        None => ("—".into(), EG_ASH, help.to_owned()),
    };
    let text =
        |text: &str, size| egui::WidgetText::from(egui::RichText::new(text).font(eg_mono(size)));
    let name = text(&name, 12.0).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        room.width(),
        eg_mono(12.0),
    );
    let at = egui::Align2::RIGHT_CENTER.anchor_size(room.right_center(), name.size());
    let legend = text("CHORD", 9.0).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        eg_mono(9.0),
    );
    let before = egui::Align2::RIGHT_CENTER
        .anchor_size(at.left_center() - Vec2::new(8.0, 0.0), legend.size());
    // The word only where the whole name leaves room for it.
    let mut shown = at;
    if before.left() >= room.left() {
        shown = shown.union(before);
        ui.painter().galley(before.min, legend, EG_ASH);
    }
    ui.painter().galley(at.min, name, color);
    ui.interact(shown, ui.id().with("piano_chord"), Sense::hover())
        .help("CHORD", help);
}

#[cfg(test)]
mod piano_view_tests {
    use super::*;

    #[test]
    fn initial_scroll_centers_middle_note_across_full_midi_range() {
        let rows = (0..=127).rev().collect::<Vec<u8>>();
        let viewport = 300.0;
        for pitch in [0, 24, 60, 84, 108, 127] {
            let offset = initial_piano_scroll_offset(&rows, &[pitch], viewport, PIANO_ROW_H);
            let note_y = PIANO_RULER_H
                + (rows.iter().position(|p| *p == pitch).unwrap() as f32 + 0.5) * PIANO_ROW_H;
            assert!(
                note_y >= offset && note_y - offset <= viewport,
                "Pitch {pitch} should be visible after initial scroll"
            );
        }
        assert!(
            initial_piano_scroll_offset(&rows, &[48, 60, 72], viewport, PIANO_ROW_H)
                > initial_piano_scroll_offset(&rows, &[84], viewport, PIANO_ROW_H)
        );
    }

    #[test]
    fn note_editor_background_drag_does_not_pan_viewport() {
        use egui::{Event, PointerButton, RawInput};
        let ctx = eg_test_context();
        let frame = |events: Vec<Event>| {
            let mut offset = 0.0;
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(560.0, 340.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let output = egui::ScrollArea::both()
                            .id_salt("no_editor_drift")
                            .scroll_source(
                                egui::scroll_area::ScrollSource::SCROLL_BAR
                                    | egui::scroll_area::ScrollSource::MOUSE_WHEEL,
                            )
                            .show(ui, |ui| {
                                ui.allocate_exact_size(Vec2::new(4000.0, 800.0), Sense::hover());
                            });
                        offset = output.state.offset.x;
                    });
                },
            );
            offset
        };
        frame(vec![]);
        let start = Pos2::new(290.0, 130.0);
        let end = Pos2::new(75.0, 130.0);
        frame(vec![Event::PointerMoved(start)]);
        frame(vec![Event::PointerButton {
            pos: start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        }]);
        frame(vec![Event::PointerMoved(end)]);
        frame(vec![Event::PointerButton {
            pos: end,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }]);
        let offset = frame(vec![]);
        assert_eq!(
            offset, 0.0,
            "Background drag unexpectedly scrolled editor to {offset}"
        );
    }

    #[test]
    fn velocity_lane_maps_pointer_to_bounded_1_127() {
        let top = 100.0;
        let bottom = 132.0;
        assert_eq!(velocity_from_lane_y(132.0, top, bottom), 1);
        assert_eq!(velocity_from_lane_y(100.0, top, bottom), 127);
        assert_eq!(
            velocity_from_lane_y(180.0, top, bottom),
            1,
            "release below the panel must not yield zero"
        );
        assert_eq!(velocity_from_lane_y(-40.0, top, bottom), 127);
        assert_eq!(velocity_from_lane_y(f32::NAN, top, bottom), 100);
        let middle = velocity_from_lane_y(116.0, top, bottom);
        assert!(
            (62..=66).contains(&middle),
            "middle should be ~64, got {middle}"
        );
    }

    #[test]
    fn rubber_band_selects_touched_notes_only() {
        let rects = [
            (
                0,
                Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(20.0, 10.0)),
            ),
            (
                1,
                Rect::from_min_size(Pos2::new(50.0, 10.0), Vec2::new(20.0, 10.0)),
            ),
            (
                2,
                Rect::from_min_size(Pos2::new(10.0, 60.0), Vec2::new(20.0, 10.0)),
            ),
        ];
        let band = Rect::from_two_pos(Pos2::new(60.0, 0.0), Pos2::new(5.0, 25.0));
        assert_eq!(notes_in_band(&rects, band), [0, 1].into_iter().collect());
    }

    #[test]
    fn resizable_bottom_panel_keeps_dragged_height_after_release() {
        use egui::{Event, PointerButton, RawInput};
        let ctx = eg_test_context();
        let frame = |events: Vec<Event>| {
            let mut boundary = 0.0;
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 900.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::TopBottomPanel::bottom("resize_regression")
                        .resizable(true)
                        .default_height(300.0)
                        .min_height(280.0)
                        .show(ctx, |ui| {
                            // The same layout contract used in detail_panel.
                            ui.set_min_height(ui.available_height());
                            ui.label("Piano roll");
                        });
                    boundary = ctx.available_rect().max.y;
                },
            );
            boundary
        };
        let original_boundary = frame(vec![]);
        let start = Pos2::new(500.0, original_boundary);
        frame(vec![Event::PointerMoved(start)]);
        frame(vec![Event::PointerButton {
            pos: start,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        }]);
        let end = Pos2::new(500.0, original_boundary - 180.0);
        frame(vec![Event::PointerMoved(end)]);
        frame(vec![Event::PointerButton {
            pos: end,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }]);
        let after_release = frame(vec![]);
        assert!(
            after_release < original_boundary - 130.0,
            "Panel rubber-banded after drag: original={original_boundary} final={after_release}"
        );
    }
}
