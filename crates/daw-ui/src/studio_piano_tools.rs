// SPDX-License-Identifier: GPL-3.0-or-later
// Piano Roll command routing, tool dialogs and app preferences.

use super::*;

pub(super) const TRIMMED_NOTE_ERROR: &str =
    "edit would reveal a trimmed note. extend the clip first.";

pub(super) const PIANO_GRIDS: [PianoGrid; 4] = [
    PianoGrid::Quarter,
    PianoGrid::Eighth,
    PianoGrid::Sixteenth,
    PianoGrid::ThirtySecond,
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PianoQuantizePrefs {
    pub(super) division: EditDivision,
    pub(super) strength: u8,
    pub(super) swing: u8,
    pub(super) part: QuantizePart,
    humanize_ms: f32,
}

impl Default for PianoQuantizePrefs {
    fn default() -> Self {
        let settings = QuantizeSettings::default();
        Self {
            division: EditDivision::Sixteenth,
            strength: settings.strength_percent,
            swing: settings.swing_percent,
            part: settings.part,
            humanize_ms: settings.humanize_after_ms,
        }
    }
}

impl PianoQuantizePrefs {
    pub(super) const FILE: &str = "piano-quantize.json";

    pub(super) fn load(dir: Option<&Path>) -> Self {
        let mut prefs = Self::default();
        if let Some(value) = read_pref(dir, Self::FILE)
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        {
            if let Some(division) = value["division"].as_str().and_then(EditDivision::parse)
                && division != EditDivision::Half
            {
                prefs.division = division;
            }
            if let Some(strength) = value["strength"].as_u64() {
                prefs.strength = strength.min(100) as u8;
            }
            if let Some(swing) = value["swing"].as_u64() {
                prefs.swing = swing.min(75) as u8;
            }
            if let Ok(part) = serde_json::from_value(value["part"].clone()) {
                prefs.part = part;
            }
            if let Some(ms) = value["humanize_ms"].as_f64() {
                prefs.humanize_ms = ms.clamp(0.0, 200.0) as f32;
            }
        }
        prefs
    }

    pub(super) fn save(self, settings: &AppSettings) -> Result<(), String> {
        settings.save(
            Self::FILE,
            &serde_json::json!({
                "division": self.division.label(),
                "strength": self.strength,
                "swing": self.swing,
                "part": self.part,
                "humanize_ms": self.humanize_ms,
            })
            .to_string(),
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum PianoTool {
    Quantize(PianoQuantizePrefs),
    Legato,
    Length(i64),
    ScaleLength(i64, i64),
    Strum(StrumDirection, f32, f32),
    Flam(usize, f32, u8, FlamDirection),
    Arpeggiate(PianoGrid, u8, ArpeggioPattern),
    Chop(usize),
    Reverse,
    Invert(u8),
    Transpose(i32),
    Randomize(RandomizeOptions, f32),
    Glue,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PianoStamp {
    pub(super) kind: ChordKind,
    pub(super) inversion: usize,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum PianoToolDialog {
    Transform(PianoTool),
    Stamp(PianoStamp),
    Euclidean {
        pulses: usize,
        steps: usize,
        rotation: usize,
        rate: PianoGrid,
    },
}

impl PianoEdit {
    /// Existing notes a pointer preview addresses; other edits are never held.
    pub(super) fn note_ids(&self) -> Vec<PianoNoteId> {
        match self {
            Self::Positions(notes) => notes.iter().map(|&(id, ..)| id).collect(),
            Self::Velocities(notes) => notes.iter().map(|&(id, _)| id).collect(),
            Self::Resize(_, lengths) => lengths.iter().map(|&(id, _)| id).collect(),
            _ => Vec::new(),
        }
    }
}

#[derive(Clone)]
pub(super) enum PianoEdit {
    Insert(u64, Vec<MidiNote>),
    /// Paste: new notes per owning clip in one undo step.
    Paste(BTreeMap<u64, Vec<MidiNote>>, Option<PianoSpan>),
    Delete(BTreeSet<PianoNoteId>),
    Replace(PianoNoteId, Vec<MidiNote>),
    Positions(Vec<(PianoNoteId, i64, u8)>),
    /// Whole-selection semitone shift; rejected as a group out of range.
    Semitones(i16),
    /// New lengths for one end of every listed note.
    Resize(ClipTrimEdge, Vec<(PianoNoteId, i64)>),
    /// Grid steps to add to the selected lengths, from the right ends.
    StepLengths(i64),
    Velocities(Vec<(PianoNoteId, u8)>),
    Controller(ControllerLane),
    Duplicate,
    Transform(PianoTool),
}

/// One clip's part of an edit. Indices always refer to the original notes,
/// in order. Notes outside them (including trimmed-away material) are kept.
#[derive(Default)]
pub(super) struct PianoNotePatch {
    pub(super) indices: Vec<usize>,
    pub(super) output: Vec<MidiNote>,
}

impl PianoNotePatch {
    fn proposed_duration(&self, clip: &Clip, resizing: Option<ClipTrimEdge>) -> i64 {
        let ClipKind::Midi(midi) = &clip.kind else {
            return clip.duration.ticks();
        };
        let before = self.indices.iter().map(|&index| &midi.notes[index]);
        let edited_end = if resizing == Some(ClipTrimEdge::Right) {
            // Lengths count from the visible end, so the clip holds the longest.
            self.output.iter().max_by_key(|note| note_end(note))
        } else if resizing == Some(ClipTrimEdge::Left) {
            // Every end stays where it was.
            None
        } else if self.indices.len() == self.output.len() {
            before
                .zip(&self.output)
                .filter_map(|(old, new)| (note_end(new) > note_end(old)).then_some(new))
                .max_by_key(|note| note_end(note))
        } else {
            let old_end = before.map(note_end).max().unwrap_or(0);
            self.output
                .iter()
                .max_by_key(|note| note_end(note))
                .filter(|note| note_end(note) > old_end)
        };
        clip_ticks_after_note_edit(clip.duration.ticks(), edited_end)
    }

    pub(super) fn apply(self, clip: &mut Clip) -> (bool, Vec<PianoNoteId>) {
        let ClipKind::Midi(midi) = &mut clip.kind else {
            return (false, Vec::new());
        };
        let note_id = |index| PianoNoteId {
            clip: clip.id,
            index,
        };
        let before = self.indices.iter().map(|&index| &midi.notes[index]);
        if before.eq(self.output.iter()) {
            return (false, self.indices.into_iter().map(note_id).collect());
        }
        if self.indices.len() == self.output.len() {
            for (&index, note) in self.indices.iter().zip(self.output) {
                midi.notes[index] = note;
            }
            return (true, self.indices.into_iter().map(note_id).collect());
        }
        let mut selected = Vec::new();
        let mut indices = self.indices.into_iter().peekable();
        let mut output = self.output.into_iter();
        for (index, note) in std::mem::take(&mut midi.notes).into_iter().enumerate() {
            if indices.next_if_eq(&index).is_none() {
                midi.notes.push(note);
            } else if let Some(replacement) = output.next() {
                selected.push(note_id(midi.notes.len()));
                midi.notes.push(replacement);
            }
        }
        for note in output {
            selected.push(note_id(midi.notes.len()));
            midi.notes.push(note);
        }
        (true, selected)
    }
}

impl Studio {
    pub(super) fn piano_clip(&self, id: u64) -> Option<&Clip> {
        self.project
            .tracks
            .iter()
            .flat_map(Track::all_clips)
            .find(|clip| clip.id == id)
    }

    pub(super) fn piano_growth_conflict(&self, id: u64, end: i64) -> bool {
        let Some(clip) = self.piano_clip(id) else {
            return false;
        };
        let old = clip.duration.ticks();
        end > old
            && matches!(&clip.kind, ClipKind::Midi(midi) if midi.notes.iter()
            .any(|note| (old..end).contains(&note.start.ticks())))
    }

    pub(super) fn piano_note(&self, id: PianoNoteId) -> Option<MidiNote> {
        let ClipKind::Midi(midi) = &self.piano_clip(id.clip)?.kind else {
            return None;
        };
        midi.notes.get(id.index).cloned()
    }

    /// Gather the complete edit before writing anything. An error on one
    /// owner leaves every owner alone; a successful edit restarts once.
    pub(super) fn apply_piano_edit(&mut self, roll: &PianoRoll, edit: PianoEdit) -> bool {
        // The waiting preview addresses notes by index; another edit would move them.
        if self.piano_lanes.preview_refused {
            self.error = Some("retry or cancel the waiting note edit first.".into());
            return false;
        }
        if let PianoEdit::StepLengths(steps) = edit {
            return self.piano_step_lengths(roll, steps);
        }
        self.apply_piano_edit_with_changes(roll, edit, &mut BTreeMap::new(), &mut false)
    }

    /// Reports only clips whose notes or duration actually changed.
    pub(super) fn apply_piano_edit_with_changes(
        &mut self,
        roll: &PianoRoll,
        edit: PianoEdit,
        affected: &mut BTreeMap<u64, bool>,
        refused: &mut bool,
    ) -> bool {
        // Set only when the history budget refuses; other errors are final.
        *refused = false;
        affected.clear();
        if self.view == View::Arrangement
            && self.project.tracks.iter().any(|track| {
                track.frozen.is_some()
                    && track
                        .clips
                        .iter()
                        .any(|clip| roll.clips.iter().any(|range| range.id == clip.id))
            })
        {
            self.error = Some("unfreeze the track before editing its notes.".into());
            return false;
        }
        if self.piano_edit_protected(roll) {
            self.error = Some(
                "recorded session clips can't be edited yet. delete the clip and record the performance again."
                    .into(),
            );
            return false;
        }
        if let PianoEdit::Controller(mut lane) = edit {
            let Some(clip) = self
                .project
                .tracks
                .iter_mut()
                .flat_map(Track::all_clips_mut)
                .find(|clip| clip.id == roll.active)
            else {
                return false;
            };
            let ClipKind::Midi(midi) = &mut clip.kind else {
                return false;
            };
            lane.sort();
            if midi
                .controller(lane.target)
                .map(|stored| &stored.points)
                .map_or(lane.points.is_empty(), |points| *points == lane.points)
            {
                return false;
            }
            let target = lane.target;
            *midi.controller_mut(target) = lane;
            midi.prune_controllers();
            self.dirty = true;
            self.restart_for_edit();
            return true;
        }

        let mut patches = BTreeMap::<u64, PianoNotePatch>::new();
        let mut pasted_span = None;
        let mut moved_span_delta = None;
        // The part of the roll that resized notes reach into.
        let (mut reached_from, mut reached_to) = (i64::MAX, i64::MIN);
        let resizing = match &edit {
            PianoEdit::Resize(edge, _) => Some(*edge),
            _ => None,
        };
        let protect_trimmed = matches!(
            &edit,
            PianoEdit::Paste(..)
                | PianoEdit::Resize(..)
                | PianoEdit::Positions(_)
                | PianoEdit::Transform(PianoTool::Quantize(_))
        );
        let placement = match &edit {
            PianoEdit::Paste(..) => Some("paste"),
            PianoEdit::Semitones(_) => Some("transpose"),
            PianoEdit::Positions(_) => Some("move"),
            PianoEdit::Resize(ClipTrimEdge::Left, _) => Some("resize"),
            _ => None,
        };
        let update_selection = match edit {
            PianoEdit::Insert(id, notes) => {
                if !roll.clips.iter().any(|clip| clip.id == id) {
                    return false;
                }
                let Some(Clip {
                    kind: ClipKind::Midi(midi),
                    ..
                }) = self.piano_clip(id)
                else {
                    return false;
                };
                let starts: BTreeSet<_> = midi
                    .notes
                    .iter()
                    .map(|note| (note.start, note.pitch))
                    .collect();
                patches.entry(id).or_default().output = notes
                    .into_iter()
                    .filter(|note| !starts.contains(&(note.start, note.pitch)))
                    .collect();
                true
            }
            PianoEdit::Paste(groups, span) => {
                pasted_span = span;
                for (clip_id, notes) in groups {
                    if !roll.clips.iter().any(|clip| clip.id == clip_id) {
                        return false;
                    }
                    patches.entry(clip_id).or_default().output = notes;
                }
                true
            }
            PianoEdit::Semitones(semitones) => {
                let targets: Vec<_> = self
                    .piano_selection
                    .iter()
                    .filter_map(|&id| {
                        self.piano_note(id)
                            .filter(|note| {
                                roll.notes.contains_key(&id) && self.piano_note_visible(roll, note)
                            })
                            .map(|note| (id, note))
                    })
                    .collect();
                if targets.iter().any(|(_, note)| {
                    !(0..=127).contains(&(i32::from(note.pitch) + i32::from(semitones)))
                }) {
                    self.error = Some(format!(
                        "can't move this phrase by {semitones} semitones: it would leave midi 0–127."
                    ));
                    return false;
                }
                for (id, mut note) in targets {
                    note.pitch = (i32::from(note.pitch) + i32::from(semitones)) as u8;
                    let patch = patches.entry(id.clip).or_default();
                    patch.indices.push(id.index);
                    patch.output.push(note);
                }
                false
            }
            PianoEdit::Delete(ids) => {
                for id in ids.into_iter().filter(|id| roll.notes.contains_key(id)) {
                    patches.entry(id.clip).or_default().indices.push(id.index);
                }
                true
            }
            PianoEdit::Replace(id, output) => {
                if !roll.notes.contains_key(&id) {
                    return false;
                }
                let Some(Clip {
                    kind: ClipKind::Midi(midi),
                    ..
                }) = self.piano_clip(id.clip)
                else {
                    return false;
                };
                let other_starts: BTreeSet<_> = midi
                    .notes
                    .iter()
                    .enumerate()
                    .filter(|&(index, _)| index != id.index)
                    .map(|(_, note)| (note.start, note.pitch))
                    .collect();
                patches.insert(
                    id.clip,
                    PianoNotePatch {
                        indices: vec![id.index],
                        output: output
                            .into_iter()
                            .filter(|note| !other_starts.contains(&(note.start, note.pitch)))
                            .collect(),
                    },
                );
                true
            }
            PianoEdit::Positions(positions) => {
                let mut deltas = BTreeSet::new();
                for (id, delta, pitch) in positions
                    .into_iter()
                    .filter(|(id, ..)| roll.notes.contains_key(id))
                {
                    deltas.insert(delta);
                    if let Some(mut note) = self.piano_note(id) {
                        note_tools::shift_note(&mut note, delta, i16::from(pitch));
                        let patch = patches.entry(id.clip).or_default();
                        patch.indices.push(id.index);
                        patch.output.push(note);
                    }
                }
                if deltas.len() == 1 {
                    moved_span_delta = deltas.iter().next().copied();
                }
                false
            }
            PianoEdit::Resize(edge, lengths) => {
                for (id, length) in lengths
                    .into_iter()
                    .filter(|(id, _)| roll.notes.contains_key(id))
                {
                    if let Some(clip) = self.piano_clip(id.clip)
                        && let Some(mut note) = self.piano_note(id)
                    {
                        let offset = roll.clip_offset(id.clip);
                        let (start, end) = (note.start.ticks(), note_end(&note));
                        // A right end grows from where it is seen. A left end
                        // never moves a tail the clip trimmed away.
                        let seen = match edge {
                            ClipTrimEdge::Right => end.min(clip.duration.ticks()),
                            ClipTrimEdge::Left => end,
                        };
                        resize_note(&mut note, edge, length);
                        if note.start.ticks() < start {
                            let from = offset.saturating_add(note.start.ticks());
                            reached_from = reached_from.min(from);
                        }
                        if note_end(&note) > seen {
                            let to = offset.saturating_add(note_end(&note));
                            reached_to = reached_to.max(to);
                        }
                        let patch = patches.entry(id.clip).or_default();
                        patch.indices.push(id.index);
                        patch.output.push(note);
                    }
                }
                false
            }
            // Turned into a resize before it gets here.
            PianoEdit::StepLengths(_) => return false,
            PianoEdit::Velocities(velocities) => {
                for (id, velocity) in velocities
                    .into_iter()
                    .filter(|(id, _)| roll.notes.contains_key(id))
                {
                    if let Some(mut note) = self.piano_note(id) {
                        note.velocity = velocity.clamp(1, 127);
                        let patch = patches.entry(id.clip).or_default();
                        patch.indices.push(id.index);
                        patch.output.push(note);
                    }
                }
                false
            }
            PianoEdit::Duplicate => {
                let offset = duplicate_offset(
                    self.piano_selection
                        .iter()
                        .filter_map(|id| roll.notes.get(id)),
                );
                for &id in self
                    .piano_selection
                    .iter()
                    .filter(|id| roll.notes.contains_key(id))
                {
                    if let Some(mut note) = self.piano_note(id) {
                        let pitch = i16::from(note.pitch);
                        note_tools::shift_note(&mut note, offset, pitch);
                        patches.entry(id.clip).or_default().output.push(note);
                    }
                }
                true
            }
            PianoEdit::Transform(tool) => {
                let pitch_only = matches!(&tool, PianoTool::Invert(_) | PianoTool::Transpose(_));
                match self.piano_transform(roll, tool) {
                    Ok(prepared) => patches = prepared,
                    Err(error) => {
                        self.error = Some(error.into());
                        return false;
                    }
                }
                !pitch_only && !self.piano_selection.is_empty()
            }
            PianoEdit::Controller(_) => unreachable!("controller edit handled above"),
        };
        // Validate every owner before writing. A moving note may reuse another
        // moving note's slot, but two incoming notes cannot share one slot.
        if let Some(action) = placement {
            for (&clip_id, patch) in &patches {
                let Some(Clip {
                    kind: ClipKind::Midi(midi),
                    ..
                }) = self.piano_clip(clip_id)
                else {
                    return false;
                };
                let destinations: BTreeSet<_> = patch
                    .output
                    .iter()
                    .map(|note| (note.start, note.pitch))
                    .collect();
                if destinations.len() != patch.output.len()
                    || midi.notes.iter().enumerate().any(|(index, note)| {
                        destinations.contains(&(note.start, note.pitch))
                            && patch.indices.binary_search(&index).is_err()
                    })
                {
                    self.error = Some(format!(
                        "can't {action}: a note already starts at that pitch and tick."
                    ));
                    return false;
                }
            }
        }
        // A clip has one shared right edge. Reject the entire transaction
        // before any owner is written if growth would uncover a hidden onset.
        let mut durations = BTreeMap::new();
        for (&id, patch) in &patches {
            let Some(clip) = self.piano_clip(id) else {
                return false;
            };
            let mut end = patch.proposed_duration(clip, resizing);
            if let Some(span) = pasted_span {
                end = end.max(span.end.saturating_sub(roll.clip_offset(id)));
            }
            if protect_trimmed && self.piano_growth_conflict(id, end) {
                self.error = Some(TRIMMED_NOTE_ERROR.into());
                return false;
            }
            durations.insert(id, end);
        }
        let effective = patches.iter().any(|(&id, patch)| {
            self.piano_clip(id).is_some_and(|clip| {
                let ClipKind::Midi(midi) = &clip.kind else {
                    return false;
                };
                clip.duration.ticks() != durations[&id]
                    || !patch
                        .indices
                        .iter()
                        .map(|&index| &midi.notes[index])
                        .eq(patch.output.iter())
            })
        });
        if !effective {
            return false;
        }
        let track_bytes = self
            .project
            .tracks
            .iter()
            .filter(|track| track.all_clips().any(|clip| patches.contains_key(&clip.id)))
            .map(daw_core::snapshot::track_bytes)
            .fold(0_usize, usize::saturating_add);
        let output_bytes = patches
            .values()
            .flat_map(|patch| &patch.output)
            .map(|note| {
                std::mem::size_of::<MidiNote>().saturating_add(note.expression.as_ref().map_or(
                    0,
                    |expression| {
                        (expression.pitch.len()
                            + expression.pressure.len()
                            + expression.timbre.len())
                        .saturating_mul(std::mem::size_of::<daw_core::model::NoteExpressionPoint>())
                    },
                ))
            })
            .fold(0_usize, usize::saturating_add);
        let estimated = track_bytes
            .saturating_mul(2)
            .saturating_add(output_bytes)
            .saturating_add(patches.len().saturating_mul(64))
            .saturating_add(512);
        if !self.history.reserve_piano_edit(estimated) {
            *refused = true;
            self.error = Some("finish the current edit before adding more note history.".into());
            return false;
        }
        let before_selection = self.editor_selection();
        self.history
            .observe(&mut self.project, before_selection.clone(), true);
        let before = self.history.last.clone();
        let mut changed = false;
        let mut selection = BTreeSet::new();
        for clip in self
            .project
            .tracks
            .iter_mut()
            .flat_map(Track::all_clips_mut)
        {
            if let Some(patch) = patches.remove(&clip.id) {
                let end = MusicalTime::from_ticks(durations[&clip.id]);
                let duration_changed = end != clip.duration;
                clip.duration = end;
                let (modified, ids) = patch.apply(clip);
                if modified || duration_changed {
                    affected.insert(clip.id, duration_changed);
                    changed = true;
                }
                selection.extend(ids);
            }
        }
        if changed {
            self.piano_note_owned = true;
            if update_selection {
                self.piano_selected = selection.first().copied();
                self.piano_selection = selection;
                self.piano_span = pasted_span;
            } else if let Some(span) = self.piano_span {
                // A move carries the box along. A resize only stretches it.
                let delta = moved_span_delta.unwrap_or(0);
                self.piano_span = Some(PianoSpan {
                    start: span.start.saturating_add(delta).min(reached_from).max(0),
                    end: span.end.saturating_add(delta).max(reached_to).max(0),
                });
            }
            let after_selection = self.editor_selection();
            self.history
                .observe(&mut self.project, after_selection.clone(), true);
            let after = self.history.last.clone();
            self.history.note_piano_edit(
                before,
                after,
                before_selection,
                after_selection,
                affected.clone(),
            );
            self.dirty = true;
            self.restart_for_edit();
        }
        *refused = false;
        changed
    }

    fn piano_transform(
        &self,
        roll: &PianoRoll,
        tool: PianoTool,
    ) -> Result<BTreeMap<u64, PianoNotePatch>, &'static str> {
        let mut patches = BTreeMap::<u64, PianoNotePatch>::new();
        for &id in roll.notes.keys() {
            let targeted = if self.piano_selection.is_empty() {
                id.clip == roll.active && !matches!(tool, PianoTool::Arpeggiate(..))
            } else {
                self.piano_selection.contains(&id)
            };
            if targeted && let Some(note) = self.piano_note(id) {
                let patch = patches.entry(id.clip).or_default();
                patch.indices.push(id.index);
                patch.output.push(note);
            }
        }
        for (&id, patch) in &mut patches {
            let Some(clip) = self.piano_clip(id) else {
                continue;
            };
            let scale = self.piano_scale(clip);
            let origin = if self.view == View::Arrangement {
                clip.start.ticks()
            } else {
                0
            };
            let tempo_at = |tick: i64| {
                self.project
                    .tempo_map
                    .tempo_at(MusicalTime::from_ticks(origin.saturating_add(tick).max(0)))
                    .unwrap_or_default()
                    .bpm()
            };
            let tempo = tempo_at(
                patch
                    .output
                    .iter()
                    .map(|note| note.start.ticks())
                    .min()
                    .unwrap_or(0),
            );
            let notes = &mut patch.output;
            match tool {
                PianoTool::Quantize(prefs) => note_tools::quantize_on_grid(
                    notes,
                    None,
                    QuantizeSettings {
                        grid_ticks: prefs.division.ticks(),
                        strength_percent: prefs.strength,
                        swing_percent: prefs.swing,
                        part: prefs.part,
                        humanize_after_ms: prefs.humanize_ms,
                        tempo_bpm: tempo,
                        seed: id,
                    },
                    roll.clip_offset(id),
                    |tick| {
                        self.project
                            .tempo_map
                            .bpm_at(MusicalTime::from_ticks(origin.saturating_add(tick).max(0)))
                            .unwrap_or(tempo)
                    },
                ),
                PianoTool::Legato => note_tools::legato(notes, None),
                PianoTool::Length(length) => note_tools::set_length(notes, None, length),
                PianoTool::ScaleLength(numerator, denominator) => {
                    note_tools::scale_length(notes, None, numerator, denominator)
                }
                PianoTool::Strum(direction, ms, curve) => {
                    note_tools::strum(notes, None, ticks_for_ms(ms, tempo), direction, curve)
                }
                PianoTool::Flam(count, ms, decay, direction) => note_tools::flam(
                    notes,
                    None,
                    count,
                    ticks_for_ms(ms, tempo).max(1),
                    decay,
                    direction,
                ),
                PianoTool::Arpeggiate(rate, gate, pattern) => {
                    *notes = note_tools::arpeggiate(notes, rate.ticks(), gate, pattern, 0).ok_or(
                        "arpeggio is too long. select a shorter phrase or use a coarser rate.",
                    )?;
                }
                PianoTool::Chop(pieces) => note_tools::chop(notes, None, pieces),
                PianoTool::Reverse => note_tools::reverse(notes, None),
                PianoTool::Invert(centre) => note_tools::invert(notes, None, centre),
                PianoTool::Transpose(degrees) => {
                    note_tools::transpose_in_scale(notes, None, degrees, scale)
                }
                PianoTool::Randomize(options, ms) => note_tools::randomize(
                    notes,
                    None,
                    RandomizeOptions {
                        scale: Some(scale),
                        timing_ticks: ticks_for_ms(ms, tempo),
                        ..options
                    },
                ),
                PianoTool::Glue => note_tools::glue_adjacent(notes, None),
            }
        }
        Ok(patches)
    }

    /// Handle note commands ahead of the Arrangement shortcuts so one key
    /// cannot change both a note and its parent clip.
    pub(super) fn handle_piano_shortcut(&mut self, ctx: &egui::Context) -> bool {
        use egui::Key;

        if self.piano_tool_dialog.is_some() {
            return true;
        }
        if ctx.input(|i| i.pointer.any_pressed()) {
            self.piano_keyboard_focus = ctx
                .input(|i| i.pointer.interact_pos())
                .is_some_and(|pos| self.piano_pointer_on_editor(ctx, pos));
            if self.piano_keyboard_focus {
                let midi = self.midi_detail_open();
                self.piano_note_owned = midi;
                if midi {
                    self.edit_focus = EditFocus::Clips;
                }
            }
        }
        if self.detail != Detail::Clip || self.keys_taken(ctx) {
            return false;
        }
        // A quick Alt+arrow can release Alt before the frame ends. Use the
        // modifiers that travelled with the arrow, not the final frame state.
        let modifiers = ctx.input(|i| {
            i.events
                .iter()
                .find_map(|event| match event {
                    egui::Event::Key {
                        key: Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight,
                        pressed: true,
                        modifiers,
                        ..
                    } => Some(*modifiers),
                    _ => None,
                })
                .unwrap_or(i.modifiers)
        });
        let held = |key| ctx.input(|i| i.key_pressed(key));
        let vertical: i64 = if held(Key::ArrowDown) {
            -1
        } else if held(Key::ArrowUp) {
            1
        } else {
            0
        };
        let horizontal: i64 = if held(Key::ArrowLeft) {
            -1
        } else if held(Key::ArrowRight) {
            1
        } else {
            0
        };
        let velocity = [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ]
        .into_iter()
        .position(|key| {
            held(key) && !self.computer_keyboard_owns_key(key) && self.song_gets(ctx, key)
        });
        let arrow = [
            Key::ArrowDown,
            Key::ArrowUp,
            Key::ArrowLeft,
            Key::ArrowRight,
        ]
        .into_iter()
        .find(|key| held(*key));
        if arrow.is_some_and(|key| self.key_owner(ctx, key, modifiers) != KeyOwner::Song) {
            return false;
        }
        let command = modifiers.command && !modifiers.alt;
        // Ctrl/Cmd with either arrow pair moves by an octave; plain Up/Down by a semitone.
        // Alt keeps the established arrow time nudge, and Shift keeps its
        // one-tick fine step. The intervals are preserved as a group.
        let direction = if vertical != 0 { vertical } else { horizontal };
        let transpose = if command {
            direction * 12
        } else if !modifiers.any() {
            vertical
        } else {
            0
        };
        // Shift and the arrows mean nothing to the roll with no notes picked.
        let length = ctx
            .input(length_steps)
            .filter(|_| modifiers.alt || !self.piano_selection.is_empty());
        let time_nudge = length.is_none()
            && modifiers.alt
            && !modifiers.command
            && (vertical != 0 || horizontal != 0);
        let plain = !modifiers.any();
        let delete = !modifiers.any() && (held(Key::Delete) || held(Key::Backspace));
        let delete_key = !modifiers.command && (held(Key::Delete) || held(Key::Backspace));
        let select_all = command && !modifiers.shift && held(Key::A);
        // A computer-MIDI performance key (for example default D) plays its
        // note instead of opening quantize or duplicating the selection.
        let duplicate = plain && held(Key::D) && !self.computer_keyboard_owns_key(Key::D);
        let quantize = plain && held(Key::Q) && !self.computer_keyboard_owns_key(Key::Q);
        let note_command = delete_key
            || length.is_some()
            || select_all
            || duplicate
            || vertical != 0
            || horizontal != 0
            || transpose != 0
            || time_nudge
            || plain && velocity.is_some()
            || quantize
            || plain && held(Key::Escape) && self.piano_stamp.is_some();
        // Floating windows leave an exposed, focused MIDI editor owning its
        // destructive keys so raw Cut/Delete cannot reach the parent clip.
        if self.show_devices {
            return self.midi_detail_has_keys(ctx) && note_command;
        }
        if !self.midi_detail_has_keys(ctx) {
            return false;
        }
        // A waiting drag lets the command through so the edit reports why not.
        if self.piano_note_drag.is_some() && !self.piano_lanes.preview_refused && note_command {
            return true;
        }
        if self.piano_selection_has_captured() {
            if note_command {
                self.error = Some(
                    "recorded session clips can't be edited yet. delete the clip and record the performance again."
                        .into(),
                );
                return true;
            }
            return false;
        }
        if delete {
            self.delete_key(ctx);
            return true;
        }
        let Some(clip) = self.piano_editable_clip() else {
            // Hidden notes cannot take Delete or a length chord, but neither
            // can the parent clip.
            return delete_key || time_nudge || length.is_some();
        };
        let clip_id = clip.id;
        if delete_key && !delete {
            // Modified Delete/Backspace is consumed while the roll owns focus
            // instead of falling through to clip deletion.
            return true;
        }
        if plain && held(Key::Escape) && self.piano_stamp.is_some() {
            self.piano_stamp = None;
            return true;
        }
        if quantize {
            self.open_piano_tool(
                clip_id,
                PianoToolDialog::Transform(PianoTool::Quantize(self.piano_quantize)),
            );
            return true;
        }
        if let Some(steps) = length {
            let roll = self.piano_roll(clip);
            self.sync_piano_selection(&roll);
            self.apply_piano_edit(&roll, PianoEdit::StepLengths(steps));
            return true;
        }
        if !(select_all || duplicate || transpose != 0 || time_nudge || plain && velocity.is_some())
        {
            return false;
        }
        let roll = self.piano_roll(clip);
        let scale = self.piano_scale(clip);
        self.sync_piano_selection(&roll);
        if select_all {
            self.piano_selection = roll
                .notes
                .iter()
                .filter(|(_, note)| !self.fold || scale.contains_midi_note(note.pitch))
                .map(|(&id, _)| id)
                .collect();
            self.piano_selected = self.piano_selection.first().copied();
            self.piano_span = None;
            return true;
        }
        let edit = if duplicate {
            PianoEdit::Duplicate
        } else if transpose != 0 {
            PianoEdit::Semitones(transpose as i16)
        } else if time_nudge {
            let step = if modifiers.shift || !self.piano_snap {
                1
            } else {
                self.effective_piano_division().ticks()
            };
            PianoEdit::Positions(self.piano_positions(&roll, direction * step, |pitch| pitch))
        } else if let Some(index) = velocity.filter(|_| plain) {
            let value = note_tools::velocity_percent((index as u8 + 1) * 10);
            PianoEdit::Velocities(self.piano_selection.iter().map(|&id| (id, value)).collect())
        } else {
            return false;
        };
        self.apply_piano_edit(&roll, edit);
        true
    }

    pub(super) fn midi_detail_open(&self) -> bool {
        self.detail == Detail::DrumSequencer
            || (self.detail == Detail::Clip
                && self
                    .selected_clip_pair()
                    .is_some_and(|(_, clip)| matches!(clip.kind, ClipKind::Midi(_))))
    }

    fn piano_pointer_on_editor(&self, ctx: &egui::Context, pos: egui::Pos2) -> bool {
        self.detail_rect.contains(pos)
            && ctx
                .layer_id_at(pos)
                .is_none_or(|layer| layer.order == egui::Order::Background)
    }

    // Explicit editor selection owns edits across neutral chrome and pointer
    // travel. Hover never takes ownership from an Arrangement selection.
    pub(super) fn midi_detail_owns_edits(&self) -> bool {
        self.edit_focus == EditFocus::Clips
            && (self.piano_note_owned || self.piano_keyboard_focus)
            && self.midi_detail_open()
    }

    pub(super) fn midi_detail_has_keys(&self, ctx: &egui::Context) -> bool {
        !self.keys_taken(ctx) && self.midi_detail_owns_edits()
    }

    /// Match the visible page in detail_panel for both menu and keyboard.
    pub(super) fn piano_editable_clip(&self) -> Option<&Clip> {
        if self.detail != Detail::Clip || self.view == View::Session && self.show_clip_envelopes {
            return None;
        }
        if self.piano_selection_has_captured() {
            return None;
        }
        let (track, clip) = self.selected_clip_pair()?;
        if !matches!(clip.kind, ClipKind::Midi(_)) || self.clip_detail_shows_steps() {
            return None;
        }
        if self.view == View::Arrangement
            && (track.frozen.is_some()
                || self.selected_arrangement_clips().any(|(track, clip)| {
                    track.frozen.is_some() && matches!(clip.kind, ClipKind::Midi(_))
                }))
        {
            return None;
        }
        Some(clip)
    }

    fn refuse_piano_captured_edit(&mut self) -> bool {
        if self.piano_selection_has_captured() {
            self.error = Some(
                "recorded session clips can't be edited yet. delete the clip and record the performance again."
                    .into(),
            );
            true
        } else {
            false
        }
    }

    /// Snapshot the selected phrase: offsets from the span's left edge plus
    /// the full span, so rests and edge-crossing notes survive a paste.
    pub(super) fn piano_copy(&mut self) -> bool {
        if self.refuse_piano_captured_edit() {
            return false;
        }
        let Some(clip) = self.piano_editable_clip() else {
            self.status = "open a midi clip to copy notes.".into();
            return false;
        };
        self.copy_piano_selection(&self.piano_roll(clip))
    }

    fn copy_piano_selection(&mut self, roll: &PianoRoll) -> bool {
        self.sync_piano_selection(roll);
        let Some(span) = self.piano_selection_span(roll) else {
            self.status = "select notes to copy.".into();
            return false;
        };
        let mut notes = Vec::new();
        for (id, note) in &roll.notes {
            if !self.piano_selection.contains(id) || !self.piano_note_visible(roll, note) {
                continue;
            }
            notes.push(PianoPhraseNote {
                clip: id.clip,
                offset: note.start.ticks().saturating_sub(span.start),
                note: note.clone(),
            });
        }
        if notes.is_empty() {
            self.status = "select notes to copy.".into();
            return false;
        }
        let count = notes.len();
        let range = self.piano_span.is_some();
        let span = span.end.saturating_sub(span.start);
        self.piano_note_owned = true;
        self.piano_phrase = Some(PianoPhrase { span, range, notes });
        self.editor_clipboard_text = Some(format!("rusty notes · {count} · {span} ticks"));
        self.status = format!(
            "copied {count} notes over {span} ticks. click the ruler for a paste line, then ctrl+v."
        );
        true
    }

    /// Copy first, then remove only the selected notes. Never the clip.
    pub(super) fn piano_cut(&mut self) -> bool {
        if self.refuse_piano_captured_edit() {
            return false;
        }
        let Some(clip) = self.piano_editable_clip() else {
            return false;
        };
        if self.piano_selection.is_empty() {
            self.status = "select notes to cut.".into();
            return false;
        }
        let roll = self.piano_roll(clip);
        if !self.copy_piano_selection(&roll) {
            return false;
        }
        let count = self.piano_selection.len();
        if !self.apply_piano_edit(&roll, PianoEdit::Delete(self.piano_selection.clone())) {
            return false;
        }
        self.piano_span = None;
        self.status = format!("cut {count} notes. ctrl+v pastes them at the ruler line.");
        true
    }

    /// Paste the snapshot once at the paste line. Ambiguous destinations are
    /// rejected before any note is written.
    pub(super) fn piano_paste(&mut self) -> bool {
        if self.refuse_piano_captured_edit() {
            return false;
        }
        let Some(clip) = self.piano_editable_clip() else {
            self.status = "open a midi clip to paste notes.".into();
            return false;
        };
        let roll = self.piano_roll(clip);
        let Some(line) = self.piano_insertion else {
            self.error = Some("click the ruler to place the paste line first.".into());
            return false;
        };
        let Some(phrase) = &self.piano_phrase else {
            self.status = "copy notes first.".into();
            return false;
        };
        let open = roll.clip_ids();
        let mut groups = BTreeMap::<u64, Vec<MidiNote>>::new();
        for entry in &phrase.notes {
            if !open.contains(&entry.clip) {
                self.error = Some(
                    "can't paste: the copied notes belong to a clip that is not open here.".into(),
                );
                return false;
            }
            let local = line
                .saturating_add(entry.offset)
                .saturating_sub(roll.clip_offset(entry.clip));
            if local < 0 {
                self.error = Some(
                    "can't paste: the phrase would start before its clip's beginning. click further right."
                        .into(),
                );
                return false;
            }
            let mut note = entry.note.clone();
            note.start = MusicalTime::from_ticks(local);
            groups.entry(entry.clip).or_default().push(note);
        }
        let count: usize = groups.values().map(Vec::len).sum();
        if groups.is_empty() {
            return false;
        }
        let length = phrase.span;
        let span = if phrase.range {
            Some(PianoSpan {
                start: line,
                end: line.saturating_add(length),
            })
        } else {
            None
        };
        if self.apply_piano_edit(&roll, PianoEdit::Paste(groups, span)) {
            self.status = format!("pasted {count} notes over {length} ticks at tick {line}.");
            true
        } else {
            false
        }
    }

    /// Deliver each gesture to one owner. Native clipboard events and their
    /// command-key equivalents can arrive together in the same frame.
    pub(super) fn handle_editor_clipboard_shortcut(&mut self, ctx: &egui::Context) -> bool {
        if self.keys_taken(ctx) {
            return false;
        }
        let (copy, cut, paste) = ctx.input(|input| {
            use egui::{Event, Key};
            let mut native = (false, false, false);
            let mut keys = (false, false, false);
            for event in &input.events {
                match event {
                    Event::Copy => native.0 = true,
                    Event::Cut => native.1 = true,
                    Event::Paste(_) => native.2 = true,
                    Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.command => match key {
                        Key::C | Key::Copy => keys.0 = true,
                        Key::X | Key::Cut => keys.1 = true,
                        Key::V | Key::Paste => keys.2 = true,
                        _ => {}
                    },
                    _ => {}
                }
            }
            if native.0 || native.1 || native.2 {
                native
            } else {
                keys
            }
        });
        if !(copy || cut || paste) {
            return false;
        }
        if self.show_devices {
            return true;
        }
        // The lit marker is what he cuts, as with Delete.
        if cut && (self.delete_focused_marker(ctx) || self.delete_means_nothing(ctx)) {
            return true;
        }
        if !self.midi_detail_owns_edits() {
            self.edit_shortcut(copy, paste, cut, false);
            return true;
        }
        if self.piano_selection_has_captured() {
            self.refuse_piano_captured_edit();
            return true;
        }
        if self.piano_editable_clip().is_none() {
            return true;
        }
        if copy {
            self.piano_copy();
        }
        if cut {
            self.piano_cut();
        }
        if paste {
            self.piano_paste();
        }
        true
    }

    fn open_piano_tool(&mut self, active: u64, tool: PianoToolDialog) {
        self.piano_tool_dialog = Some((active, tool));
    }

    pub(super) fn piano_tools_menu(&mut self, ui: &mut egui::Ui, active: u64) -> Option<PianoEdit> {
        let grid = PianoGrid::Sixteenth;
        let mut edit = None;
        ui.menu_button(eg_legend("TOOLS"), |ui| { eg_menu_body(ui);
            let button = |ui: &mut egui::Ui, title, help| {
                let clicked = ui.button(title).help(title, help).clicked();
                if clicked { ui.close(); }
                clicked
            };
            for (title, help, tool) in [
                ("quantize…", "set how hard and where notes snap to grid (q).", PianoTool::Quantize(self.piano_quantize)),
                ("fixed length…", "set a length in ticks for every target note.", PianoTool::Length(grid.ticks())),
                ("strum…", "spread the notes of each chord in pitch order.", PianoTool::Strum(StrumDirection::Down, 60.0, 1.0)),
                ("flam…", "add quieter grace notes around each target note.", PianoTool::Flam(2, 20.0, 50, FlamDirection::After)),
                ("chop…", "split each target note into a chosen number of pieces.", PianoTool::Chop(4)),
                ("invert…", "mirror pitches around a midi note.", PianoTool::Invert(60)),
                ("transpose in scale…", "shift notes by scale degrees in their own clip's key.", PianoTool::Transpose(1)),
                ("randomize…", "vary pitch, velocity and timing using a reproducible seed.", PianoTool::Randomize(RandomizeOptions { velocity_amount: 8, ..Default::default() }, 0.0)),
            ] {
                if button(ui, title, help) {
                    self.open_piano_tool(active, PianoToolDialog::Transform(tool));
                }
            }
            if ui.add_enabled(!self.piano_selection.is_empty(), egui::Button::new("arpeggiate…"))
                .help("ARPEGGIATE", "select notes first, then replace them with a repeating arpeggio.").clicked() {
                ui.close();
                self.open_piano_tool(active, PianoToolDialog::Transform(
                    PianoTool::Arpeggiate(grid, 75, ArpeggioPattern::Up)));
            }
            ui.separator();
            for (title, help, tool) in [
                ("legato", "end each note at the next distinct onset.", PianoTool::Legato),
                ("length to grid", "set target note lengths to the current grid step.", PianoTool::Length(self.effective_piano_division().ticks())),
                ("length ×2", "double the target note lengths.", PianoTool::ScaleLength(2, 1)),
                ("length ×½", "halve the target note lengths.", PianoTool::ScaleLength(1, 2)),
                ("reverse", "reverse target notes within their phrase's time span.", PianoTool::Reverse),
                ("glue", "merge touching or overlapping target notes of the same pitch and channel.", PianoTool::Glue),
            ] {
                if button(ui, title, help) {
                    edit = Some(PianoEdit::Transform(tool));
                }
            }
            ui.separator();
            for (title, help, steps) in [
                ("lengthen one step", "add one grid step to every selected note (shift+right).", 1),
                ("shorten one step", "take one grid step from every selected note (shift+left).", -1),
            ] {
                if ui.add_enabled(!self.piano_selection.is_empty(), egui::Button::new(title))
                    .help(title, help).clicked() {
                    ui.close();
                    edit = Some(PianoEdit::StepLengths(steps));
                }
            }
            ui.separator();
            if button(ui, "chord stamp…", "choose a voicing, then double-click the grid to place a chord.") {
                self.open_piano_tool(active, PianoToolDialog::Stamp(self.piano_stamp.unwrap_or(PianoStamp {
                    kind: ChordKind::Minor7, inversion: 0,
                })));
            }
            if ui.add_enabled(self.piano_selected.is_some(), egui::Button::new("euclidean rhythm…"))
                .help("EUCLIDEAN RHYTHM", "select a note first. replace that note with a rhythm at its pitch and time.").clicked() {
                ui.close();
                self.open_piano_tool(active, PianoToolDialog::Euclidean { pulses: 5, steps: 16, rotation: 0, rate: grid });
            }
        }).response.help("NOTE TOOLS", "transform selected notes, or edit all notes in the active clip. chord stamp and euclidean rhythm write notes.");
        edit
    }

    pub(super) fn draw_piano_tool_dialog(&mut self, ctx: &egui::Context) {
        let Some((active, mut dialog)) = self.piano_tool_dialog.take() else {
            return;
        };
        if self.detail != Detail::Clip || self.selected_clip != Some(active) {
            return;
        }
        let response = egui::Modal::new(egui::Id::new("piano_tool_dialog")).show(ctx, |ui| {
            ui.set_min_width(310.0);
            match &mut dialog {
                PianoToolDialog::Transform(tool) => {
                    if self.piano_selection.is_empty() {
                        ui.weak("SCOPE · ACTIVE CLIP");
                    } else {
                        ui.weak(format!(
                            "SCOPE · {} SELECTED NOTES",
                            self.piano_selection.len()
                        ));
                    }
                    piano_tool_controls(ui, tool);
                }
                PianoToolDialog::Stamp(stamp) => {
                    piano_tool_heading(ui, "CHORD STAMP");
                    egui::ComboBox::from_id_salt("stamp_kind")
                        .selected_text(stamp.kind.label())
                        .show_ui(ui, |ui| {
                            eg_menu_body(ui);
                            for kind in ChordKind::ALL {
                                ui.selectable_value(&mut stamp.kind, kind, kind.label())
                                    .help("CHORD TYPE", "use this chord's interval pattern.");
                            }
                        })
                        .response
                        .help("CHORD TYPE", "choose the intervals of the chord to place.");
                    stamp.inversion = stamp.inversion.min(stamp.kind.intervals().len() - 1);
                    ui.add(
                        egui::DragValue::new(&mut stamp.inversion)
                            .range(0..=stamp.kind.intervals().len() - 1)
                            .prefix("inversion "),
                    )
                    .help(
                        "INVERSION",
                        "raise this many chord tones an octave. zero uses the root in the bass.",
                    );
                    ui.weak("click in the grid to place each chord. esc exits stamp mode.");
                }
                PianoToolDialog::Euclidean {
                    pulses,
                    steps,
                    rotation,
                    rate,
                } => {
                    piano_tool_heading(ui, "EUCLIDEAN RHYTHM");
                    ui.add(egui::DragValue::new(steps).range(1..=128).prefix("steps "))
                        .help(
                            "STEPS",
                            "number of equally spaced positions in the pattern.",
                        );
                    *pulses = (*pulses).min(*steps);
                    ui.add(
                        egui::DragValue::new(pulses)
                            .range(0..=*steps)
                            .prefix("pulses "),
                    )
                    .help("PULSES", "number of hits spread across the steps.");
                    *rotation %= *steps;
                    ui.add(
                        egui::DragValue::new(rotation)
                            .range(0..=*steps - 1)
                            .prefix("rotation "),
                    )
                    .help("ROTATION", "rotate the pattern forward by this many steps.");
                    piano_tool_rate(ui, rate);
                    let rhythm: String = note_tools::euclidean_rhythm(*pulses, *steps, *rotation)
                        .into_iter()
                        .map(|hit| if hit { 'x' } else { '·' })
                        .collect();
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(rhythm)
                                .font(eg_mono(11.0))
                                .color(EG_ASH),
                        )
                        .wrap(),
                    );
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                let label = if matches!(dialog, PianoToolDialog::Stamp(_)) {
                    "enable stamp"
                } else {
                    "apply"
                };
                let apply = ui
                    .button(label)
                    .help("APPLY", "use these settings. a note edit is one undo step.")
                    .clicked();
                let cancel = ui
                    .button("cancel")
                    .help("CANCEL", "close the tool without editing notes.")
                    .clicked();
                (apply, cancel)
            })
            .inner
        });
        if response.inner.0 {
            self.accept_piano_tool(active, dialog);
        } else if !response.inner.1 && !response.should_close() {
            self.piano_tool_dialog = Some((active, dialog));
        }
    }

    fn accept_piano_tool(&mut self, active: u64, dialog: PianoToolDialog) {
        let Some(clip) = self.piano_clip(active) else {
            return;
        };
        let roll = self.piano_roll(clip);
        let edit = match dialog {
            PianoToolDialog::Stamp(stamp) => {
                self.piano_stamp = Some(stamp);
                return;
            }
            PianoToolDialog::Euclidean {
                pulses,
                steps,
                rotation,
                rate,
            } => {
                let Some(id) = self.piano_selected.filter(|id| roll.notes.contains_key(id)) else {
                    return;
                };
                let Some(note) = self.piano_note(id) else {
                    return;
                };
                PianoEdit::Replace(
                    id,
                    note_tools::euclidean_notes(EuclideanNotePattern {
                        start: note.start,
                        pitch: note.pitch,
                        duration: MusicalTime::from_ticks(
                            self.piano_note_length.ticks().min(rate.ticks()),
                        ),
                        velocity: note.velocity,
                        pulses,
                        steps,
                        rotation,
                        step_ticks: rate.ticks(),
                    }),
                )
            }
            PianoToolDialog::Transform(tool) => {
                if let PianoTool::Quantize(prefs) = tool {
                    self.piano_quantize = prefs;
                    if let Err(error) = prefs.save(&self.settings) {
                        self.error = Some(format!("could not remember quantize settings: {error}"));
                    }
                }
                PianoEdit::Transform(tool)
            }
        };
        self.apply_piano_edit(&roll, edit);
        if !self.piano_selection_has_captured() {
            self.piano_keyboard_focus = true;
            self.piano_note_owned = true;
            self.edit_focus = EditFocus::Clips;
        }
    }
}

fn piano_tool_heading(ui: &mut egui::Ui, heading: &str) {
    eg_heading(ui, heading, eg_display(14.0), EG_PHOSPHOR);
}

fn piano_tool_rate(ui: &mut egui::Ui, rate: &mut PianoGrid) {
    egui::ComboBox::from_id_salt("piano_tool_rate")
        .selected_text(format!("rate {}", rate.label()))
        .show_ui(ui, |ui| {
            eg_menu_body(ui);
            for grid in PIANO_GRIDS {
                ui.selectable_value(rate, grid, grid.label())
                    .help("RATE", "use this duration for one step.");
            }
        })
        .response
        .help("RATE", "time between adjacent steps.");
}

fn piano_tool_controls(ui: &mut egui::Ui, tool: &mut PianoTool) {
    match tool {
        PianoTool::Quantize(prefs) => {
            piano_tool_heading(ui, "QUANTIZE");
            egui::ComboBox::from_id_salt("quantize_division")
                .selected_text(prefs.division.label())
                .show_ui(ui, |ui| {
                    eg_menu_body(ui);
                    for division in EditDivision::ALL.into_iter().skip(1) {
                        ui.selectable_value(&mut prefs.division, division, division.label());
                    }
                })
                .response
                .help(
                    "QUANTIZE DIVISION",
                    "choose the spacing for quantize, independent of the drawing grid.",
                );
            ui.horizontal(|ui| {
                eg_param_knob_u8(ui, "q-strength", &mut prefs.strength, 0..=100, PianoQuantizePrefs::default().strength, "strength", "%")
                    .help(
                        "STRENGTH",
                        "move this percentage of the way to the nearest grid line.",
                    );
                eg_param_knob_u8(ui, "q-swing", &mut prefs.swing, 0..=75, PianoQuantizePrefs::default().swing, "swing", "%")
                    .help("SWING", "50% is straight. lower values pull odd steps earlier; higher values push them later.");
            });
            ui.horizontal(|ui| {
                eg_tab(ui, &mut prefs.part, QuantizePart::Starts, "starts").help(
                    "STARTS",
                    "quantize note starts and keep their original lengths.",
                );
                eg_tab(ui, &mut prefs.part, QuantizePart::Ends, "ends").help(
                    "ENDS",
                    "quantize note ends while leaving the starts in place.",
                );
                eg_tab(ui, &mut prefs.part, QuantizePart::Both, "both")
                    .help("BOTH", "quantize both ends of each note.");
            });
            ui.add(
                egui::DragValue::new(&mut prefs.humanize_ms)
                    .range(0.0..=200.0)
                    .speed(0.25)
                    .prefix("humanize after ±")
                    .suffix(" ms"),
            )
            .help(
                "HUMANIZE AFTER",
                "add up to this much timing variation after quantizing.",
            );
        }
        PianoTool::Length(ticks) => {
            piano_tool_heading(ui, "FIXED LENGTH");
            ui.add(
                egui::DragValue::new(ticks)
                    .range(1..=64 * PPQ)
                    .suffix(" ticks"),
            )
            .help(
                "LENGTH",
                "length to set on each target note. one quarter note is 960 ticks.",
            );
        }
        PianoTool::Strum(direction, ms, curve) => {
            piano_tool_heading(ui, "STRUM");
            ui.horizontal(|ui| {
                eg_tab(ui, direction, StrumDirection::Up, "up").help("UP", "play low notes first.");
                eg_tab(ui, direction, StrumDirection::Down, "down")
                    .help("DOWN", "play high notes first.");
            });
            ui.horizontal(|ui| {
                let spread = format!("{:.0} ms", *ms);
                eg_param_knob(
                    ui,
                    "strum-spread",
                    ms,
                    0.0..=200.0,
                    60.0,
                    "spread",
                    &spread,
                    false,
                )
                .help(
                    "SPREAD",
                    "time from the first to the last strike in each chord.",
                );
                let shape = format!("{:.2}", *curve);
                eg_param_knob(
                    ui,
                    "strum-curve",
                    curve,
                    0.1..=10.0,
                    1.0,
                    "curve",
                    &shape,
                    true,
                )
                .help("CURVE", "1 is even; above 1 bunches the early strikes.");
            });
        }
        PianoTool::Flam(count, ms, decay, direction) => {
            piano_tool_heading(ui, "FLAM");
            ui.add(
                egui::DragValue::new(count)
                    .range(1..=16)
                    .prefix("grace notes "),
            )
            .help("COUNT", "number of extra strikes per note.");
            ui.add(
                egui::DragValue::new(ms)
                    .range(1.0..=200.0)
                    .prefix("spacing ")
                    .suffix(" ms"),
            )
            .help("SPACING", "time between strikes.");
            ui.add(
                egui::DragValue::new(decay)
                    .range(0..=100)
                    .prefix("velocity decay ")
                    .suffix("%"),
            )
            .help("DECAY", "reduce each additional strike by this percentage.");
            ui.horizontal(|ui| {
                eg_tab(ui, direction, FlamDirection::Before, "before").help(
                    "BEFORE",
                    "put grace notes before the original, within the clip.",
                );
                eg_tab(ui, direction, FlamDirection::After, "after")
                    .help("AFTER", "put grace notes after the original.");
            });
        }
        PianoTool::Arpeggiate(rate, gate, pattern) => {
            piano_tool_heading(ui, "ARPEGGIATE");
            ui.horizontal(|ui| {
                for (value, label) in [
                    (ArpeggioPattern::Up, "up"),
                    (ArpeggioPattern::Down, "down"),
                    (ArpeggioPattern::UpDown, "up/down"),
                    (ArpeggioPattern::Random, "random"),
                ] {
                    ui.selectable_value(pattern, value, label)
                        .help("PATTERN", "order in which the pitches are played.");
                }
            });
            piano_tool_rate(ui, rate);
            eg_param_knob_u8(ui, "arp-gate", gate, 1..=100, 75, "gate", "%")
                .help("GATE", "length of each note as a percentage of one step.");
        }
        PianoTool::Chop(pieces) => {
            piano_tool_heading(ui, "CHOP");
            ui.add(egui::DragValue::new(pieces).range(2..=64).prefix("pieces "))
                .help(
                    "PIECES",
                    "split each note without changing its total length.",
                );
        }
        PianoTool::Invert(centre) => {
            piano_tool_heading(ui, "INVERT");
            ui.add(
                egui::DragValue::new(centre)
                    .range(0..=127)
                    .prefix("centre midi note "),
            )
            .help(
                "CENTRE",
                "mirror pitches above and below this note. midi 60 is C4.",
            );
        }
        PianoTool::Transpose(degrees) => {
            piano_tool_heading(ui, "TRANSPOSE IN SCALE");
            ui.add(
                egui::DragValue::new(degrees)
                    .range(-48..=48)
                    .suffix(" degrees"),
            )
            .help(
                "DEGREES",
                "move by this many scale steps. negative values go down.",
            );
        }
        PianoTool::Randomize(options, ms) => {
            piano_tool_heading(ui, "RANDOMIZE");
            let mut pitch = options.pitch_range.is_some();
            ui.checkbox(&mut pitch, "randomize pitch in scale").help(
                "PITCH",
                "pick only pitches in the clip's key and the chosen range.",
            );
            if pitch {
                let (mut low, mut high) = options.pitch_range.unwrap_or((48, 72));
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut low).range(0..=127).prefix("low "))
                        .help("LOW PITCH", "lower midi note in the pitch range.");
                    ui.add(
                        egui::DragValue::new(&mut high)
                            .range(0..=127)
                            .prefix("high "),
                    )
                    .help("HIGH PITCH", "upper midi note in the pitch range.");
                });
                options.pitch_range = Some((low, high));
            } else {
                options.pitch_range = None;
            }
            ui.add(
                egui::DragValue::new(&mut options.velocity_amount)
                    .range(0..=126)
                    .prefix("velocity ±"),
            )
            .help(
                "VELOCITY",
                "maximum change in midi velocity. zero leaves it alone.",
            );
            ui.add(
                egui::DragValue::new(ms)
                    .range(0.0..=200.0)
                    .prefix("timing ±")
                    .suffix(" ms"),
            )
            .help(
                "TIMING",
                "maximum change in note start time. zero leaves it alone.",
            );
            ui.add(
                egui::DragValue::new(&mut options.seed)
                    .range(0..=u64::from(u32::MAX))
                    .prefix("seed "),
            )
            .help(
                "SEED",
                "reuse this seed and settings on the same notes to get the same variation.",
            );
        }
        PianoTool::Legato | PianoTool::ScaleLength(..) | PianoTool::Reverse | PianoTool::Glue => {}
    }
}

#[cfg(test)]
#[path = "studio_piano_tool_tests.rs"]
mod piano_tool_tests;
