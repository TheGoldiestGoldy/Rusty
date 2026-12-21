// SPDX-License-Identifier: GPL-3.0-or-later
// Piano Roll command routing, tool dialogs and app preferences.
use daw_core::note_tools::{
    self, ChordKind, EuclideanNotePattern, duplicate_offset, note_end, ticks_for_ms,
};

const PIANO_GRIDS: [PianoGrid; 4] = [
    PianoGrid::Quarter,
    PianoGrid::Eighth,
    PianoGrid::Sixteenth,
    PianoGrid::ThirtySecond,
];

#[derive(Clone, Copy, Debug, PartialEq)]
struct PianoQuantizePrefs {
    division: EditDivision,
    strength: u8,
    swing: u8,
    part: QuantizePart,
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
    const FILE: &str = "piano-quantize.json";

    fn load(dir: Option<&Path>) -> Self {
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

    fn save(self, settings: &AppSettings) -> Result<(), String> {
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
enum PianoTool {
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
struct PianoStamp {
    kind: ChordKind,
    inversion: usize,
}

#[derive(Clone, Copy, Debug)]
enum PianoToolDialog {
    Transform(PianoTool),
    Stamp(PianoStamp),
    Euclidean {
        pulses: usize,
        steps: usize,
        rotation: usize,
        rate: PianoGrid,
    },
}

enum PianoEdit {
    Insert(u64, Vec<MidiNote>),
    /// Paste: new notes per owning clip in one undo step.
    Paste(BTreeMap<u64, Vec<MidiNote>>, PianoSpan),
    Delete(BTreeSet<PianoNoteId>),
    Replace(PianoNoteId, Vec<MidiNote>),
    Positions(Vec<(PianoNoteId, i64, u8)>),
    /// Whole-selection semitone shift; rejected as a group out of range.
    Semitones(i16),
    Resize(PianoNoteId, i64),
    Velocities(Vec<(PianoNoteId, u8)>),
    Controller(ControllerLane),
    Duplicate,
    Transform(PianoTool),
}

/// One clip's part of an edit. Indices always refer to the original notes,
/// in order. Notes outside them (including trimmed-away material) are kept.
#[derive(Default)]
struct PianoNotePatch {
    indices: Vec<usize>,
    output: Vec<MidiNote>,
}

impl PianoNotePatch {
    fn proposed_duration(&self, clip: &Clip, resizing: bool) -> i64 {
        let ClipKind::Midi(midi) = &clip.kind else { return clip.duration.ticks() };
        let before = self.indices.iter().map(|&index| &midi.notes[index]);
        let edited_end = if resizing {
            self.output.first()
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

    fn apply(self, clip: &mut Clip) -> (bool, Vec<PianoNoteId>) {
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
    fn piano_clip(&self, id: u64) -> Option<&Clip> {
        self.project
            .tracks
            .iter()
            .flat_map(Track::all_clips)
            .find(|clip| clip.id == id)
    }

    fn piano_growth_conflict(&self, id: u64, end: i64) -> bool {
        let Some(clip) = self.piano_clip(id) else { return false };
        let old = clip.duration.ticks();
        end > old && matches!(&clip.kind, ClipKind::Midi(midi) if midi.notes.iter()
            .any(|note| (old..end).contains(&note.start.ticks())))
    }

    fn piano_note(&self, id: PianoNoteId) -> Option<MidiNote> {
        let ClipKind::Midi(midi) = &self.piano_clip(id.clip)?.kind else {
            return None;
        };
        midi.notes.get(id.index).cloned()
    }

    /// Gather the complete edit before writing anything. An error on one
    /// owner leaves every owner alone; a successful edit restarts once.
    fn apply_piano_edit(&mut self, roll: &PianoRoll, edit: PianoEdit) -> bool {
        if self.view == View::Arrangement && self.project.tracks.iter().any(|track| {
            track.frozen.is_some() && track.clips.iter().any(|clip| roll.clips.iter().any(|range| range.id == clip.id))
        }) {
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
        let resizing = matches!(&edit, PianoEdit::Resize(..));
        let precision_edit = matches!(&edit, PianoEdit::Resize(..) | PianoEdit::Positions(_)
            | PianoEdit::Transform(PianoTool::Quantize(_)));
        let placement = match &edit {
            PianoEdit::Paste(..) => Some("paste"),
            PianoEdit::Semitones(_) => Some("transpose"),
            PianoEdit::Positions(_) => Some("move"),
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
                pasted_span = Some(span);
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
                        self.piano_note(id).filter(|note| {
                            roll.notes.contains_key(&id)
                                && self.piano_note_visible(roll, note)
                        }).map(|note| (id, note))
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
            PianoEdit::Resize(id, length) => {
                if let Some(mut note) = self.piano_note(id).filter(|_| roll.notes.contains_key(&id))
                {
                    note_tools::set_length(std::slice::from_mut(&mut note), None, length);
                    patches.insert(
                        id.clip,
                        PianoNotePatch {
                            indices: vec![id.index],
                            output: vec![note],
                        },
                    );
                }
                false
            }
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
            let Some(clip) = self.piano_clip(id) else { return false };
            let mut end = patch.proposed_duration(clip, resizing);
            if let Some(span) = pasted_span {
                end = end.max(span.end.saturating_sub(roll.clip_offset(id)));
            }
            if precision_edit && self.piano_growth_conflict(id, end) {
                self.error = Some("edit would reveal a trimmed note. extend the clip first.".into());
                return false;
            }
            durations.insert(id, end);
        }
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
                changed |= end != clip.duration;
                clip.duration = end;
                let (modified, ids) = patch.apply(clip);
                changed |= modified;
                selection.extend(ids);
            }
        }
        if changed {
            self.piano_note_owned = true;
            if update_selection {
                self.piano_selected = selection.first().copied();
                self.piano_selection = selection;
                self.piano_span = pasted_span;
            } else if let Some(delta) = moved_span_delta
                && let Some(span) = self.piano_span
            {
                self.piano_span = Some(PianoSpan {
                    start: span.start.saturating_add(delta).max(0),
                    end: span.end.saturating_add(delta).max(0),
                });
            }
            self.dirty = true;
            self.restart_for_edit();
        }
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
                    |tick| self.project.tempo_map
                        .bpm_at(MusicalTime::from_ticks(origin.saturating_add(tick).max(0)))
                        .unwrap_or(tempo),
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
    fn handle_piano_shortcut(&mut self, ctx: &egui::Context) -> bool {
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
        if self.detail != Detail::Clip || ctx.wants_keyboard_input() {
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
        .position(|key| held(key) && !self.computer_keyboard_owns_key(key));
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
        let time_nudge =
            modifiers.alt && !modifiers.command && (vertical != 0 || horizontal != 0);
        let plain = !modifiers.any();
        let delete = !modifiers.any() && (held(Key::Delete) || held(Key::Backspace));
        let delete_key = !modifiers.command && (held(Key::Delete) || held(Key::Backspace));
        let select_all = command && !modifiers.shift && held(Key::A);
        // A computer-MIDI performance key (for example default D) plays its
        // note instead of opening quantize or duplicating the selection.
        let duplicate = plain && held(Key::D) && !self.computer_keyboard_owns_key(Key::D);
        let quantize = plain && held(Key::Q) && !self.computer_keyboard_owns_key(Key::Q);
        let note_command = delete_key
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
        if self.settings.open || self.show_devices {
            return self.midi_detail_has_keys(ctx) && note_command;
        }
        if !self.midi_detail_has_keys(ctx) {
            return false;
        }
        if self.piano_note_drag.is_some() && note_command {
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
            self.delete_edit_selection();
            return true;
        }
        let Some(clip) = self.piano_editable_clip() else {
            // Hidden notes cannot take Delete, but neither can the parent clip.
            return delete_key || time_nudge;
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
        if !(select_all
            || duplicate
            || transpose != 0
            || time_nudge
            || plain && velocity.is_some())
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

    fn midi_detail_open(&self) -> bool {
        self.detail == Detail::DrumSequencer || (self.detail == Detail::Clip
            && self.selected_clip_pair().is_some_and(|(_, clip)| matches!(clip.kind, ClipKind::Midi(_))))
    }

    fn piano_pointer_on_editor(&self, ctx: &egui::Context, pos: egui::Pos2) -> bool {
        self.detail_rect.contains(pos)
            && ctx
                .layer_id_at(pos)
                .is_none_or(|layer| layer.order == egui::Order::Background)
    }

    // Explicit editor selection owns edits across neutral chrome and pointer
    // travel. Hover never takes ownership from an Arrangement selection.
    fn midi_detail_owns_edits(&self) -> bool {
        self.edit_focus == EditFocus::Clips
            && (self.piano_note_owned || self.piano_keyboard_focus)
            && self.midi_detail_open()
    }

    fn midi_detail_has_keys(&self, ctx: &egui::Context) -> bool {
        self.piano_tool_dialog.is_none()
            && !ctx.wants_keyboard_input()
            && self.midi_detail_owns_edits()
    }

    /// Match the visible page in detail_panel for both menu and keyboard.
    fn piano_editable_clip(&self) -> Option<&Clip> {
        if self.detail != Detail::Clip || self.view == View::Session && self.show_clip_envelopes {
            return None;
        }
        if self.piano_selection_has_captured() {
            return None;
        }
        let (track, clip) = self.selected_clip_pair()?;
        if !matches!(clip.kind, ClipKind::Midi(_))
            || self.clip_detail_shows_steps()
        {
            return None;
        }
        if self.view == View::Arrangement
            && (track.frozen.is_some() || self.selected_arrangement_clips().any(|(track, clip)| {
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
    fn piano_copy(&mut self) -> bool {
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
        let span = span.end.saturating_sub(span.start);
        self.piano_note_owned = true;
        self.piano_phrase = Some(PianoPhrase { span, notes });
        self.editor_clipboard_text = Some(format!("rusty notes · {count} · {span} ticks"));
        self.status = format!(
            "copied {count} notes over {span} ticks. click the ruler for a paste line, then ctrl+v."
        );
        true
    }

    /// Copy first, then remove only the selected notes. Never the clip.
    fn piano_cut(&mut self) -> bool {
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
    fn piano_paste(&mut self) -> bool {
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
                    "can't paste: the copied notes belong to a clip that is not open here."
                        .into(),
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
        let span = PianoSpan { start: line, end: line.saturating_add(length) };
        if self.apply_piano_edit(&roll, PianoEdit::Paste(groups, span)) {
            self.status = format!(
                "pasted {count} notes over {length} ticks at tick {line}."
            );
            true
        } else {
            false
        }
    }

    /// Deliver each gesture to one owner. Native clipboard events and their
    /// command-key equivalents can arrive together in the same frame.
    fn handle_editor_clipboard_shortcut(&mut self, ctx: &egui::Context) -> bool {
        if self.piano_tool_dialog.is_some() || ctx.wants_keyboard_input() {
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
        if self.settings.open || self.show_devices {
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

    fn piano_tools_menu(&mut self, ui: &mut egui::Ui, active: u64) -> Option<PianoEdit> {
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
            if button(ui, "chord stamp…", "choose a voicing, then click the grid to place a chord.") {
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

    fn draw_piano_tool_dialog(&mut self, ctx: &egui::Context) {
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
                        .show_ui(ui, |ui| { eg_menu_body(ui);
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
        .show_ui(ui, |ui| { eg_menu_body(ui);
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
                .help("QUANTIZE DIVISION", "choose the spacing for quantize, independent of the drawing grid.");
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
                eg_tab(ui, &mut prefs.part, QuantizePart::Starts, "starts")
                    .help(
                        "STARTS",
                        "quantize note starts and keep their original lengths.",
                    );
                eg_tab(ui, &mut prefs.part, QuantizePart::Ends, "ends")
                    .help(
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
                eg_tab(ui, direction, StrumDirection::Up, "up")
                    .help("UP", "play low notes first.");
                eg_tab(ui, direction, StrumDirection::Down, "down")
                    .help("DOWN", "play high notes first.");
            });
            ui.horizontal(|ui| {
                let spread = format!("{:.0} ms", *ms);
                eg_param_knob(ui, "strum-spread", ms, 0.0..=200.0, 60.0, "spread", &spread, false)
                    .help(
                        "SPREAD",
                        "time from the first to the last strike in each chord.",
                    );
                let shape = format!("{:.2}", *curve);
                eg_param_knob(ui, "strum-curve", curve, 0.1..=10.0, 1.0, "curve", &shape, true)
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
                eg_tab(ui, direction, FlamDirection::Before, "before")
                    .help(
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
mod piano_tool_tests {
    #[test]
    fn precision_dense_preview_checks_each_owner_once() {
        let mut studio = studio_with_open_clips();
        for track in studio.project.tracks.iter_mut().take(2) {
            let clip = &mut track.clips[0];
            clip.duration = MusicalTime::from_ticks(5000);
            clip.kind = ClipKind::Midi(MidiClip::new((0..5000)
                .map(|tick| test_note(60,tick,1)).collect()));
        }
        let roll = open_roll(&studio);
        studio.piano_selection = roll.notes.keys().copied().collect();
        let positions = studio.piano_positions(&roll,5001,|p| p);
        assert_eq!(positions.len(),10000);
        let mut checks = vec![];
        assert!(!studio.piano_move_conflicts(&positions, |clip,end| {
            checks.push((clip,end));
            studio.piano_growth_conflict(clip,end)
        }));
        checks.sort_unstable();
        assert_eq!(checks.len(),2);
        assert_eq!(checks,[(2,10001),(4,10001)]);
    }

    #[test]
    fn precision_growth_rejects_revealing_hidden_onsets() {
        for resize in [true, false] {
            let mut studio = studio_with_open_clips();
            let clip = &mut studio.project.tracks[1].clips[0];
            clip.duration = MusicalTime::from_ticks(362);
            clip.kind = ClipKind::Midi(MidiClip::new(vec![test_note(64,242,120),test_note(65,364,30)]));
            let roll = open_roll(&studio);
            studio.select_note(FIRST,false);
            studio.select_note(SECOND,true);
            let before = studio.project.clone();
            let edit = if resize { PianoEdit::Resize(SECOND,125) }
                else { PianoEdit::Positions(studio.piano_positions(&roll,5,|p| p)) };
            assert!(!studio.apply_piano_edit(&roll,edit));
            assert_eq!(studio.project,before);
            assert!(studio.apply_piano_edit(&roll,PianoEdit::Resize(SECOND,122)));
            assert_eq!(studio.piano_clip(4).unwrap().duration.ticks(),364);
            assert!(!open_roll(&studio).notes.contains_key(&PianoNoteId {clip:4,index:1}));
        }
    }

    #[test]
    fn precision_free_preview_commit_and_cancel() {
        use egui::{Event, Key, Modifiers, PointerButton};
        let button = |pos, pressed| Event::PointerButton {
            pos, pressed, button: PointerButton::Primary, modifiers: Modifiers::NONE,
        };
        for (cancel, resize, delta) in [(true,false,2.5), (false,false,2.5), (true,true,2.5), (false,true,0.0), (false,true,2.5)] {
            let (mut studio, clip, ctx) = phrase_studio();
            studio.choose_piano_division(EditDivision::TwoFiftySixth);
            studio.piano_snap = false;
            studio.piano_zoom = 480.0;
            let target = &mut studio.project.tracks[0].clips[0];
            target.start = MusicalTime::from_ticks(960);
            target.duration = MusicalTime::from_ticks(if resize {362} else {960});
            target.kind = ClipKind::Midi(MidiClip::new(vec![test_note(60, 242, 480)]));
            studio.history = ProjectHistory::new(&studio.project);
            prime_editor(&mut studio, &ctx);
            let before = studio.project.clone();
            let rect = note_rects(&editor_frame(&mut studio,&ctx,vec![]))[0];
            let builds = studio.precision_graph_builds;
            let start = if resize { rect.right_center() - Vec2::new(1.0,0.0) } else { rect.center() };
            let end = start + Vec2::new(delta, 0.0);
            // Engage egui's drag threshold before settling on a five-tick displacement.
            for event in [Event::PointerMoved(start), button(start,true), Event::PointerMoved(start + Vec2::new(10.0,0.0))] {
                let _ = editor_frame(&mut studio,&ctx,vec![event]);
            }
            if resize && !cancel {
                let _ = editor_frame(&mut studio,&ctx,vec![Event::Cut]);
                assert_eq!(starts(&studio,clip),[242], "cut must not change drag ownership");
            }
            let preview = editor_frame(&mut studio,&ctx,vec![Event::PointerMoved(end)]);
            let shown = note_rects(&preview)[0];
            assert!((shown.right() - rect.right() - delta).abs() < 0.1);
            assert_eq!(studio.project,before);
            let mut events = vec![button(end,false)];
            if cancel {
                events.push(Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
            }
            let _ = editor_frame(&mut studio,&ctx,events);
            if cancel || delta == 0.0 {
                assert_eq!(studio.precision_graph_builds,builds);
                assert_eq!(studio.project,before);
                assert_eq!(starts(&studio,clip),[242]);
                observe_frame(&mut studio);
                assert!(!studio.history.can_undo());
            } else {
                if resize {
                    assert_eq!(studio.piano_note(FIRST).unwrap().duration.ticks(),125);
                    assert_eq!(studio.piano_clip(clip).unwrap().duration.ticks(),367);
                } else {
                    assert_eq!(starts(&studio,clip),[247]);
                }
                verify_one_undo(&mut studio,&before);
            }
        }
    }

    #[test]
    fn precision_group_growth_ignores_trimmed_notes() {
        let mut studio = studio_with_open_clips();
        studio.project.tracks[1].clips[0].duration = MusicalTime::from_ticks(589);
        studio.history = ProjectHistory::new(&studio.project);
        studio.select_note(FIRST,false);
        studio.select_note(SECOND,true);
        let before = studio.project.clone();
        key(&mut studio, egui::Key::ArrowRight, egui::Modifiers::ALT | egui::Modifiers::SHIFT);
        assert_eq!(studio.piano_clip(4).unwrap().duration.ticks(),590);
        assert_eq!(studio.piano_clip(2).unwrap().duration.ticks(),3*PPQ);
        assert!(!open_roll(&studio).notes.contains_key(&TRIMMED));
        verify_one_undo(&mut studio,&before);
    }

    #[test]
    fn precision_view_changes_preserve_playback_and_export() {
        fn render(studio: &mut Studio) -> (Vec<u64>, Vec<u32>) {
            let onsets: Vec<_> = studio.compiled_midi_events().into_iter()
                .filter_map(|(frame, command)| matches!(command, EngineCommand::NoteOn { .. }).then_some(frame))
                .collect();
            assert!(!onsets.is_empty());
            let schedule = studio.compiled_arrangement_schedule();
            let frames = studio.tick_to_frame(4 * PPQ);
            let path = std::env::temp_dir().join(format!("rusty-precision-{}.wav", std::process::id()));
            let export = studio.compiled_graph_with_live(false).unwrap();
            assert!(render_mix_to_wav(export, &schedule, frames, &path, 48000).unwrap() > 0.0);
            let pcm: Vec<_> = hound::WavReader::open(&path).unwrap().into_samples::<f32>()
                .map(|s| s.unwrap().to_bits()).collect();
            fs::remove_file(path).unwrap();
            let mut graph = studio.compiled_graph_with_live(false).unwrap();
            graph.set_sequencer(ArrangementSequencer::new(&schedule));
            let (mut controller, mut engine) = daw_engine::create_engine(graph);
            controller.seek_arrangement(0, 1).unwrap();
            controller.immediate(EngineCommand::Play).unwrap();
            let mut block = [0.0; 442];
            for expected in pcm.chunks(block.len()) {
                let played = &mut block[..expected.len()];
                engine.process_interleaved(played, 2);
                assert!(played.iter().map(|s| s.to_bits()).eq(expected.iter().copied()));
            }
            (onsets, pcm)
        }
        let mut studio = studio_with_open_clips();
        studio.project.metronome_enabled = false;
        let mut random = daw_core::MidiEffect::new(daw_core::MidiEffectKind::Random);
        random.uid = 123;
        studio.project.tracks[0].midi_effects = vec![random];
        studio.project.tracks[1].clips[0].start = MusicalTime::from_ticks(137);
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(100.0).unwrap());
        studio.project.tempo_map.insert(MusicalTime::from_ticks(3840),Tempo::from_bpm(140.0).unwrap()).unwrap();
        studio.project.tempo_map.set_ramp(MusicalTime::ZERO,true);
        studio.apply_tempo_lane_edit(TempoLaneEdit::Meter(1,TimeSignature::new(7,8).unwrap()));
        let before = render(&mut studio);
        let project = studio.project.clone();
        let revision = studio.sequencer_revision;
        let builds = studio.precision_graph_builds;
        let prefs = studio.piano_quantize;
        studio.choose_piano_division(EditDivision::TwoFiftySixth);
        studio.piano_grid_mode = EditorGridMode::Adaptive;
        studio.piano_snap = false;
        studio.piano_zoom = 512.0;
        studio.select_note(SECOND,false);
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        prime_editor(&mut studio,&ctx);
        studio.open_piano_tool(4,PianoToolDialog::Transform(PianoTool::Quantize(PianoQuantizePrefs {
            division: EditDivision::SixtyFourth, ..prefs
        })));
        for events in [vec![], vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None,
            pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }]] {
            let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| studio.draw_piano_tool_dialog(ctx));
        }
        assert!(studio.piano_tool_dialog.is_none());
        assert_eq!(studio.piano_quantize,prefs);
        assert_eq!(studio.project,project);
        assert_eq!(studio.sequencer_revision,revision);
        assert_eq!(studio.precision_graph_builds,builds);
        let after = render(&mut studio);
        assert_eq!(before.0,after.0);
        assert!(before.1 == after.1);
        let old = daw_core::migrate::load_project_bytes(include_bytes!("test_data/legacy-sixteen.rusty")).unwrap().project;
        let bytes = serde_json::to_vec(&old).unwrap();
        assert_eq!(daw_core::migrate::load_project_bytes(&bytes).unwrap().project,old);
    }

    #[test]
    fn precision_offsets_follow_tempo_map() {
        let at = MusicalTime::from_ticks;
        let bpm = |b| Tempo::from_bpm(b).unwrap();
        let mut map = daw_core::TempoMap::new(bpm(120.0));
        assert_eq!(note_timing_reference(90,0,60), Some(120));
        assert_eq!(note_timing_reference(145,137,60), Some(180));
        assert_eq!(note_timing_reference(i64::MAX,i64::MAX,60), None);
        assert_eq!(note_timing_reference(145,0,15), Some(150));
        assert_eq!(note_timing_offset_ms(&map,0,145,150), None);
        assert_eq!(format!("{:+.3}", note_timing_offset_ms(&map,48000,145,150).unwrap()), "-2.604");
        map.insert(at(960), bpm(60.0)).unwrap();
        assert_eq!(format!("{:+.3}", note_timing_offset_ms(&map,48000,970,960).unwrap()), "+10.417");
        map = daw_core::TempoMap::new(bpm(100.0));
        map.insert(at(3840), bpm(140.0)).unwrap();
        map.set_ramp(at(0),true);
        assert_eq!(map.sample_frame_at(at(1000),48000).unwrap(),28538);
        assert_eq!(map.sample_frame_at(at(960),48000).unwrap(),27449);
        assert_eq!(format!("{:+.3}", note_timing_offset_ms(&map,48000,1000,960).unwrap()), "+22.688");
    }

    #[test]
    fn precision_quantize_humanize_endpoint() {
        for ramp in [false, true] {
            let mut studio = studio_with_open_clips();
            let map = &mut studio.project.tempo_map;
            *map = daw_core::TempoMap::new(Tempo::from_bpm(100.0).unwrap());
            map.insert(MusicalTime::from_ticks(3840), Tempo::from_bpm(140.0).unwrap()).unwrap();
            map.set_ramp(MusicalTime::ZERO, ramp);
            studio.select_note(SECOND, false);
            let mut expected = [studio.piano_note(SECOND).unwrap()];
            let prefs = PianoQuantizePrefs { humanize_ms: 100.0, part: QuantizePart::Both, ..Default::default() };
            note_tools::quantize_on_grid(&mut expected, None, QuantizeSettings {
                grid_ticks: 240, seed: 4, strength_percent: prefs.strength, swing_percent: prefs.swing,
                part: prefs.part, humanize_after_ms: prefs.humanize_ms, tempo_bpm: 100.0,
            }, PPQ, |tick| if ramp { 100.0 + (PPQ + tick) as f64 / 96.0 } else { 100.0 });
            studio.apply_piano_edit(&open_roll(&studio), PianoEdit::Transform(PianoTool::Quantize(prefs)));
            assert_eq!(studio.piano_note(SECOND).unwrap(), expected[0], "ramp {ramp}");
        }
    }

    use super::*;

    const FIRST: PianoNoteId = PianoNoteId { clip: 2, index: 0 };
    const SECOND: PianoNoteId = PianoNoteId { clip: 4, index: 0 };
    const GHOST: PianoNoteId = PianoNoteId { clip: 6, index: 0 };
    const TRIMMED: PianoNoteId = PianoNoteId { clip: 4, index: 3 };

    fn test_note(pitch: u8, tick: i64, length: i64) -> MidiNote {
        MidiNote { expression: None,
            step: Default::default(),
            pitch,
            start: MusicalTime::from_ticks(tick),
            duration: MusicalTime::from_ticks(length),
            velocity: 100,
            muted: false,
        }
    }

    #[test]
    fn precision_offset_resize_baseline() {
        let mut studio = studio_with_open_clips();
        for (index, track) in studio.project.tracks.iter_mut().take(2).enumerate() {
            let clip = &mut track.clips[0];
            clip.start = MusicalTime::from_ticks(960 + index as i64 * 137);
            clip.kind = ClipKind::Midi(MidiClip::new(vec![test_note(60 + index as u8 * 4, if index == 0 { 2 } else { 0 }, 120)]));
        }
        studio.history = ProjectHistory::new(&studio.project);
        studio.piano_zoom = 480.0;
        studio.piano_snap = false;
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        prime_editor(&mut studio, &ctx);
        let roll = open_roll(&studio);
        assert_eq!(roll.clip_offset(4), 137);
        let mut rects = note_rects(&editor_frame(&mut studio, &ctx, vec![]));
        rects.sort_by(|a,b| a.left().total_cmp(&b.left()));
        let press = rects[1].right_center() - Vec2::new(1.0,0.0);
        let before = studio.project.clone();
        drag_band(&mut studio, &ctx, press, press - Vec2::new(59.5,0.0));
        assert_eq!(studio.piano_note(SECOND).unwrap().duration.ticks(), 1, "{rects:?}");
        verify_one_undo(&mut studio, &before);
    }

    #[test]
    fn precision_tick_nudge_across_clips() {
        use egui::{Key, Modifiers};
        let mut studio = studio_with_open_clips();
        for (index, track) in studio.project.tracks.iter_mut().take(2).enumerate() {
            let clip = &mut track.clips[0];
            clip.start = MusicalTime::from_ticks(960 + index as i64 * 137);
            clip.kind = ClipKind::Midi(MidiClip::new(vec![test_note(60, if index == 0 { 2 } else { 0 }, 120)]));
        }
        studio.history = ProjectHistory::new(&studio.project);
        studio.select_note(FIRST, false);
        studio.select_note(SECOND, true);
        let before = studio.project.clone();
        let fine = Modifiers::ALT | Modifiers::SHIFT;
        for (snap, zoom, mods) in [(true,20.0,fine),(false,512.0,Modifiers::ALT)] {
            studio.piano_snap = snap;
            studio.piano_zoom = zoom;
            key(&mut studio, Key::ArrowRight, mods);
            assert_eq!(studio.piano_note(FIRST).unwrap(),test_note(60,3,120));
            assert_eq!(studio.piano_note(SECOND).unwrap(),test_note(60,1,120));
            key(&mut studio, Key::ArrowLeft, mods);
            assert_eq!(studio.project,before);
            key(&mut studio, Key::ArrowLeft, mods);
            assert_eq!(studio.project,before);
        }
        let positions = studio.piano_positions(&open_roll(&studio), i64::MAX, |p| p);
        assert_eq!(positions.len(), 2);
        assert!(positions.iter().all(|(_, d, _)| *d == i64::MAX - 122));
        studio.project.tracks[0].frozen = Some(daw_core::FrozenRender {
            path: PathBuf::from("freeze.wav"), frames: 0,
        });
        let frozen = studio.project.clone();
        key(&mut studio, Key::ArrowRight, fine);
        assert_eq!(studio.project, frozen);
    }

    #[test]
    fn precision_quantize_is_explicit_and_independent() {
        use QuantizePart::*;
        for (offset, start, strength, part, swing, expected, length) in [
            (0,49,50,Starts,50,55,62), (0,49,100,Both,50,60,60),
            (0,49,100,Ends,50,49,71), (0,60,100,Starts,75,75,62),
            (0,120,100,Starts,75,120,62), (0,90,100,Starts,50,60,62),
            (137,8,100,Starts,50,43,62),
        ] {
            let mut studio = studio_with_open_clips();
            let clip = &mut studio.project.tracks[1].clips[0];
            clip.start = MusicalTime::from_ticks(offset);
            clip.kind = ClipKind::Midi(MidiClip::new(vec![test_note(60,start,62),test_note(66,333,10)]));
            let prefs = PianoQuantizePrefs { division: EditDivision::SixtyFourth, strength, part, swing, humanize_ms: 0.0 };
            studio.select_note(SECOND,false);
            studio.piano_grid_mode = EditorGridMode::Adaptive;
            studio.piano_zoom = 512.0;
            studio.piano_snap = false;
            assert_eq!(studio.effective_piano_division(), EditDivision::TwoFiftySixth);
            studio.apply_piano_edit(&open_roll(&studio), PianoEdit::Transform(PianoTool::Quantize(prefs)));
            assert_eq!(studio.piano_note(SECOND).unwrap(), test_note(60,expected,length));
            assert_eq!(studio.piano_note(PianoNoteId {clip:4,index:1}).unwrap(), test_note(66,333,10));
        }
    }

    fn studio_with_open_clips() -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.detail = Detail::Clip;
        studio.selected_track = Some(3);
        studio.selected_clip = Some(4);
        studio.arrangement_selection = vec![2, 4];
        let clips = studio
            .project
            .tracks
            .iter_mut()
            .flat_map(|track| &mut track.clips);
        for clip in clips {
            clip.start = MusicalTime::from_ticks(if clip.id == 4 { PPQ } else { 0 });
            clip.duration = MusicalTime::from_ticks(3 * PPQ);
            clip.kind = ClipKind::Midi(MidiClip::new(vec![
                test_note(60, 109, PPQ / 2),
                test_note(64, 109, PPQ / 2),
                test_note(67, PPQ, PPQ / 3),
                test_note(73, 4 * PPQ, PPQ),
            ]));
        }
        let roll = open_roll(&studio);
        studio.sync_piano_selection(&roll);
        studio.history = ProjectHistory::new(&studio.project);
        studio
    }

    fn open_roll(studio: &Studio) -> PianoRoll {
        studio.piano_roll(studio.piano_clip(4).unwrap())
    }

    fn observe_frame(studio: &mut Studio) {
        let selection = studio.editor_selection();
        studio
            .history
            .observe_frame(&mut studio.project, selection, false, true);
    }

    fn verify_one_undo(studio: &mut Studio, before: &Project) {
        let after = studio.project.clone();
        assert_ne!(&after, before);
        observe_frame(studio);
        assert_eq!(studio.history.undo_len(), 1);
        studio.history_step(false);
        assert_eq!(&studio.project, before);
        assert!(!studio.history.can_undo());
        studio.history_step(true);
        assert_eq!(studio.project, after);
    }

    #[test]
    fn each_piano_transform_is_one_undo_across_owners() {
        let tools = [
            PianoTool::Quantize(PianoQuantizePrefs {
                strength: 70,
                ..Default::default()
            }),
            PianoTool::Legato,
            PianoTool::Length(PPQ / 4),
            PianoTool::ScaleLength(2, 1),
            PianoTool::ScaleLength(1, 2),
            PianoTool::Strum(StrumDirection::Down, 60.0, 1.0),
            PianoTool::Flam(2, 20.0, 50, FlamDirection::After),
            PianoTool::Arpeggiate(PianoGrid::Sixteenth, 75, ArpeggioPattern::UpDown),
            PianoTool::Chop(3),
            PianoTool::Reverse,
            PianoTool::Invert(60),
            PianoTool::Transpose(1),
            PianoTool::Randomize(
                RandomizeOptions {
                    velocity_amount: 30,
                    seed: 12,
                    ..Default::default()
                },
                0.0,
            ),
            PianoTool::Glue,
        ];
        for tool in tools {
            let mut studio = studio_with_open_clips();
            if matches!(tool, PianoTool::Glue) {
                for clip in studio
                    .project
                    .tracks
                    .iter_mut()
                    .flat_map(|track| &mut track.clips)
                {
                    if let ClipKind::Midi(midi) = &mut clip.kind {
                        midi.notes[1] = test_note(60, 109 + PPQ / 2, PPQ / 4);
                    }
                }
                studio.history = ProjectHistory::new(&studio.project);
            }
            let roll = open_roll(&studio);
            studio.piano_selection = roll.notes.keys().copied().collect();
            studio.piano_selected = Some(FIRST);
            observe_frame(&mut studio);
            let before = studio.project.clone();
            let old_first = studio.piano_clip(2).unwrap().clone();
            let old_second = studio.piano_clip(4).unwrap().clone();
            let ghost = studio.piano_clip(6).unwrap().clone();
            studio.accept_piano_tool(4, PianoToolDialog::Transform(tool));
            assert_ne!(studio.piano_clip(2).unwrap(), &old_first, "{tool:?}");
            assert_ne!(studio.piano_clip(4).unwrap(), &old_second, "{tool:?}");
            assert_eq!(studio.piano_clip(6).unwrap(), &ghost);
            verify_one_undo(&mut studio, &before);
        }
    }

    #[test]
    fn drawing_and_quantize_share_the_grid_when_a_clip_starts_off_grid() {
        let mut studio = studio_with_open_clips();
        studio.choose_piano_division(EditDivision::Quarter);
        studio.project.tracks[1].clips[0].start = MusicalTime::from_ticks(PPQ / 2);
        let roll = open_roll(&studio);
        assert_eq!(roll.placement_tick(PPQ / 4, PPQ, true), None);
        assert_eq!(roll.placement_tick(3 * PPQ / 4, PPQ, true), Some(PPQ / 2));
        assert_eq!(roll.placement_tick(5 * PPQ / 4, PPQ, true), Some(PPQ / 2));
        studio.select_note(FIRST, false);
        studio.select_note(SECOND, true);
        assert!(studio.apply_piano_edit(
            &roll,
            PianoEdit::Transform(PianoTool::Quantize(PianoQuantizePrefs { division: EditDivision::Quarter, ..Default::default() }))
        ));
        assert_eq!(studio.piano_note(FIRST).unwrap().start.ticks(), 0);
        assert_eq!(studio.piano_note(SECOND).unwrap().start.ticks(), PPQ / 2);
    }

    #[test]
    fn ghost_notes_are_visible_context_without_editable_ids() {
        let mut studio = studio_with_open_clips();
        let roll = open_roll(&studio);
        assert_eq!(roll.notes[&FIRST].start.ticks(), 109);
        assert_eq!(roll.notes[&SECOND].start.ticks(), PPQ + 109);
        assert!(!roll.notes.contains_key(&TRIMMED));
        assert!(studio.piano_ghost_notes(&roll, roll.span).is_empty());
        studio.piano_show_ghosts = true;
        studio.piano_ghost_tracks = Some(BTreeSet::from([5]));
        assert_eq!(studio.piano_ghost_notes(&roll, roll.span).len(), 3);
        assert!(!roll.notes.contains_key(&GHOST));
        let before = studio.project.clone();
        for edit in [
            PianoEdit::Delete(BTreeSet::from([GHOST, TRIMMED])),
            PianoEdit::Positions(vec![(GHOST, PPQ, 70), (TRIMMED, PPQ, 70)]),
            PianoEdit::Resize(GHOST, 2 * PPQ),
            PianoEdit::Velocities(vec![(GHOST, 1), (TRIMMED, 1)]),
            PianoEdit::Replace(GHOST, vec![test_note(36, 0, PPQ)]),
            PianoEdit::Insert(GHOST.clip, vec![test_note(36, 0, PPQ)]),
        ] {
            assert!(!studio.apply_piano_edit(&roll, edit));
        }
        assert_eq!(studio.project, before);
        observe_frame(&mut studio);
        assert!(!studio.history.can_undo());
    }

    #[test]
    fn session_ghosts_align_at_slot_zero_and_exclude_arrangement_clips() {
        let mut studio = studio_with_open_clips();
        studio.view = View::Session;
        let track = &mut studio.project.tracks[0];
        let mut active = track.clips[0].clone();
        active.id = 40;
        active.start = MusicalTime::from_ticks(3 * PPQ);
        let mut ghost = active.clone();
        ghost.id = 41;
        ghost.start = MusicalTime::from_ticks(7 * PPQ);
        track.session_slots.insert(1, active.clone());
        track.session_slots.insert(2, ghost);
        studio.piano_show_ghosts = true;
        let roll = studio.piano_roll(&active);
        let ghosts = studio.piano_ghost_notes(&roll, roll.span);
        assert_eq!(ghosts.len(), 3);
        assert_eq!(ghosts[0].start.ticks(), 109);
        assert_eq!(roll.clip_ids(), BTreeSet::from([40]));
        assert!(!studio.apply_piano_edit(
            &roll,
            PianoEdit::Delete(BTreeSet::from([PianoNoteId { clip: 41, index: 0 },]))
        ));
    }

    #[test]
    fn right_clicking_a_painted_ghost_leaves_all_clips_unchanged() {
        let mut studio = studio_with_open_clips();
        studio.piano_show_ghosts = true;
        studio.piano_ghost_tracks = Some(BTreeSet::from([5]));
        let ClipKind::Midi(midi) = &mut studio.project.tracks[2].clips[0].kind else {
            unreachable!()
        };
        midi.notes = vec![test_note(62, PPQ / 2, PPQ / 2)];
        let clip = studio.piano_clip(4).unwrap().clone();
        let before = studio.project.clone();
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        let mut frame = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 750.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| studio.piano_editor(ui, &clip));
                },
            )
        };
        let _ = frame(Vec::new());
        let output = frame(Vec::new());
        let ghost = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Rect(r)
                    if r.fill == EG_SMOKE
                        && (r.rect.height() - (PIANO_ROW_H - 3.0)).abs() < 0.1 =>
                {
                    Some(r.rect.center())
                }
                _ => None,
            })
            .expect("ghost note rectangle visible in the grid");
        for pressed in [true, false] {
            let _ = frame(vec![
                egui::Event::PointerMoved(ghost),
                egui::Event::PointerButton {
                    pos: ghost,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        assert_eq!(studio.project, before);
        assert!(studio.piano_selection.is_empty());
    }

    #[test]
    fn selected_notes_and_playhead_both_drive_the_chord_display() {
        let mut studio = studio_with_open_clips();
        let notes = &mut studio.project.tracks[0].clips[0].kind;
        let ClipKind::Midi(midi) = notes else {
            unreachable!()
        };
        midi.notes[2].start = MusicalTime::from_ticks(109);
        let roll = open_roll(&studio);
        let no_groove = BTreeMap::new();
        assert_eq!(
            studio.piano_chord(&roll, Some(109), &no_groove).as_deref(),
            Some("C major")
        );
        assert_eq!(studio.piano_chord(&roll, Some(0), &no_groove), None);
        studio
            .piano_selection
            .extend(roll.notes_of(2).map(|(id, _)| id));
        assert_eq!(
            studio.piano_chord(&roll, Some(0), &no_groove).as_deref(),
            Some("C major")
        );
    }

    #[test]
    fn chord_stamp_and_rotated_euclid_are_each_one_undo() {
        let mut studio = studio_with_open_clips();
        let before = studio.project.clone();
        let roll = open_roll(&studio);
        studio.scale_lock = true;
        studio.accept_piano_tool(
            4,
            PianoToolDialog::Stamp(PianoStamp {
                kind: ChordKind::Minor7,
                inversion: 1,
            }),
        );
        let clip = studio.piano_clip(4).unwrap();
        let scale = studio.piano_scale(clip);
        let edit = studio.draw_or_stamp_note(clip, scale, 61, PPQ / 2);
        assert!(studio.apply_piano_edit(&roll, edit));
        assert_eq!(studio.piano_selection.len(), 4);
        assert!(studio.piano_selection.iter().all(|&id| {
            id.clip == 4 && scale.contains_midi_note(studio.piano_note(id).unwrap().pitch)
        }));
        verify_one_undo(&mut studio, &before);

        let mut studio = studio_with_open_clips();
        studio.select_note(FIRST, false);
        observe_frame(&mut studio);
        let before = studio.project.clone();
        studio.accept_piano_tool(
            4,
            PianoToolDialog::Euclidean {
                pulses: 5,
                steps: 16,
                rotation: 1,
                rate: PianoGrid::Sixteenth,
            },
        );
        assert_eq!(studio.piano_selection.len(), 5);
        assert!(studio.piano_selection.iter().all(|&id| {
            let note = studio.piano_note(id).unwrap();
            id.clip == 2 && note.pitch == 60 && note.start.ticks() > 109
        }));
        assert_eq!(studio.piano_clip(4), Some(&before.tracks[1].clips[0]));
        verify_one_undo(&mut studio, &before);
        studio.history_step(false);
        assert_eq!(studio.piano_selected, Some(FIRST));
    }

    fn key(studio: &mut Studio, key: egui::Key, modifiers: egui::Modifiers) {
        let ctx = eg_test_context();
        let _ = ctx.run(
            egui::RawInput {
                modifiers,
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            },
            |ctx| assert!(studio.handle_piano_shortcut(ctx)),
        );
    }

    #[test]
    fn piano_keys_keep_relative_timing_and_route_to_both_owners() {
        use egui::{Key, Modifiers};
        let mut studio = studio_with_open_clips();
        studio.piano_keyboard_focus = true;
        studio.select_note(FIRST, false);
        studio.select_note(SECOND, true);
        key(&mut studio, Key::ArrowRight, Modifiers::ALT);
        key(
            &mut studio,
            Key::ArrowLeft,
            Modifiers::ALT | Modifiers::SHIFT,
        );
        key(
            &mut studio,
            Key::ArrowUp,
            Modifiers::CTRL | Modifiers::COMMAND,
        );
        key(&mut studio, Key::Num7, Modifiers::NONE);
        for id in [FIRST, SECOND] {
            let note = studio.piano_note(id).unwrap();
            assert_eq!(note.start.ticks(), 108 + studio.effective_piano_division().ticks());
            assert_eq!(note.pitch, 72);
            assert_eq!(note.velocity, 89);
        }
        let before = studio.project.clone();
        key(&mut studio, Key::D, Modifiers::NONE);
        let expected = 108 + studio.effective_piano_division().ticks() + PPQ + PPQ / 2;
        assert_eq!(studio.piano_selection.len(), 2);
        assert!(
            studio
                .piano_selection
                .iter()
                .all(|&id| studio.piano_note(id).unwrap().start.ticks() == expected)
        );
        assert_ne!(studio.project, before);
        key(&mut studio, Key::Q, Modifiers::NONE);
        assert!(matches!(
            studio.piano_tool_dialog,
            Some((4, PianoToolDialog::Transform(PianoTool::Quantize(_))))
        ));
    }

    #[test]
    fn computer_midi_keys_keep_d_and_remapped_q_for_performance_in_the_piano_roll() {
        use egui::{Key, Modifiers};
        let mut studio = studio_with_open_clips();
        studio.piano_keyboard_focus = true;
        studio.select_note(FIRST, false);
        let before = studio.project.clone();
        studio.computer_keyboard = true;
        let press = |studio: &mut Studio, key: Key| {
            let ctx = eg_test_context();
            let _ = ctx.run(
                egui::RawInput {
                    modifiers: Modifiers::NONE,
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ctx| assert!(!studio.handle_piano_shortcut(ctx)),
            );
        };
        // Default D plays E; it must not duplicate the selected note.
        press(&mut studio, Key::D);
        assert_eq!(studio.project, before);
        assert!(studio.piano_tool_dialog.is_none());
        // Remap one note to Q; quantize must not open while Q is a note key.
        studio.computer_keyboard_assign(5, Key::Q).unwrap();
        press(&mut studio, Key::Q);
        assert_eq!(studio.project, before);
        assert!(studio.piano_tool_dialog.is_none());
    }

    #[test]
    fn precision_piano_entry_points_use_the_effective_division() {
        use egui::{Key, Modifiers};
        let mut studio = studio_with_open_clips();
        studio.project.tracks[1].clips[0].start = MusicalTime::from_ticks(137);
        // Keep the hidden onset beyond the cumulative steps. Crossing it
        // is independently covered by precision_growth_rejects_revealing_hidden_onsets.
        if let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[0].kind {
            midi.notes[3].start = MusicalTime::from_ticks(12 * PPQ);
        }
        let roll = open_roll(&studio);
        // Offset 137, q60: a click at roll tick 145 lands on line 180 (local 43);
        // SNAP off keeps the exact tick (local 8); a click before 137 is ignored.
        assert_eq!(roll.placement_tick(145, 60, true), Some(43));
        assert_eq!(roll.placement_tick(145, 60, false), Some(8));
        assert_eq!(roll.placement_tick(136, 60, true), None);
        assert_eq!(roll.placement_tick(136, 60, false), None);
        assert_eq!(roll.placement_tick(250, 60, true), Some(240 - 137));
        // Alt-arrow moves by the effective division, in both modes, and the
        // quantize preferences stay independent.
        studio.piano_keyboard_focus = true;
        studio.select_note(FIRST, false);
        let prefs = studio.piano_quantize;
        for division in EditDivision::ALL {
            studio.choose_piano_division(division);
            let before = studio.piano_note(FIRST).unwrap().start.ticks();
            key(&mut studio, Key::ArrowRight, Modifiers::ALT);
            assert_eq!(studio.piano_note(FIRST).unwrap().start.ticks() - before, division.ticks());
        }
        assert_eq!(studio.piano_quantize, prefs);
        studio.piano_edit_division = EditDivision::Sixteenth;
        studio.piano_grid_mode = EditorGridMode::Adaptive;
        for zoom in [20.0_f32, 96.0, 384.0] {
            studio.piano_zoom = zoom;
            let expected = studio.effective_piano_division().ticks();
            let before = studio.piano_note(FIRST).unwrap().start.ticks();
            key(&mut studio, Key::ArrowRight, Modifiers::ALT);
            assert_eq!(studio.piano_note(FIRST).unwrap().start.ticks() - before, expected, "zoom {zoom}");
        }
        assert_eq!(studio.piano_edit_division, EditDivision::Sixteenth, "adaptive keeps the choice");
    }

    /// A single MIDI clip at tick zero holding a phrase with a leading rest,
    /// three notes inside a phrase span and one neighbor after it.
    fn phrase_studio() -> (Studio, u64, egui::Context) {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.detail = Detail::Clip;
        studio.project.tracks.truncate(1);
        let track = &mut studio.project.tracks[0];
        track.clips.truncate(1);
        track.session_slots.clear();
        let (track_id, clip_id) = (track.id, track.clips[0].id);
        let clip = &mut track.clips[0];
        clip.start = MusicalTime::from_ticks(0);
        clip.duration = MusicalTime::from_ticks(8 * PPQ);
        clip.kind = ClipKind::Midi(MidiClip::new(vec![
            test_note(60, 240, 480),
            test_note(64, 960, 480),
            test_note(67, 2880, 480),
            test_note(72, 4800, 480),
        ]));
        studio.selected_track = Some(track_id);
        studio.selected_clip = Some(clip_id);
        studio.arrangement_selection = vec![clip_id];
        studio.piano_selection.clear();
        studio.piano_selected = None;
        studio.history = ProjectHistory::new(&studio.project);
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        studio.detail_rect = Rect::from_min_max(Pos2::new(8.0, 8.0), Pos2::new(1400.0, 750.0));
        (studio, clip_id, ctx)
    }

    fn note_key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// One UI frame in the same order as `Studio::update`: the note editor
    /// owns its keys first, then the clip/channel clipboard.
    fn editor_frame(
        studio: &mut Studio,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let modifiers = events
            .iter()
            .find_map(|event| match event {
                egui::Event::Key { modifiers, .. }
                | egui::Event::PointerButton { modifiers, .. }
                    if modifiers.any() =>
                {
                    Some(*modifiers)
                }
                _ => None,
            })
            .unwrap_or_default();
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 750.0))),
                modifiers,
                events,
                ..Default::default()
            },
            |ctx| {
                studio.editor_shortcuts(ctx);
                if let Some(clip) = studio.piano_editable_clip().cloned() {
                    egui::CentralPanel::default().show(ctx, |ui| studio.piano_editor(ui, &clip));
                } else {
                    studio.detail_panel(ctx);
                }
            },
        )
    }

    fn prime_editor(studio: &mut Studio, ctx: &egui::Context) {
        let _ = editor_frame(studio, ctx, vec![]);
        let _ = editor_frame(studio, ctx, vec![]);
    }

    fn detail_frame(
        studio: &mut Studio,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let modifiers = events
            .iter()
            .find_map(|event| match event {
                egui::Event::Key { modifiers, .. }
                | egui::Event::PointerButton { modifiers, .. }
                    if modifiers.any() =>
                {
                    Some(*modifiers)
                }
                _ => None,
            })
            .unwrap_or_default();
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 750.0))),
                modifiers,
                events,
                ..Default::default()
            },
            |ctx| {
                studio.editor_shortcuts(ctx);
                studio.detail_panel(ctx);
            },
        )
    }

    /// Painted note bodies, de-duplicated (each note paints a fill and a
    /// stroke rectangle at the same place).
    fn note_rects(output: &egui::FullOutput) -> Vec<Rect> {
        let mut rects: Vec<Rect> = Vec::new();
        for shape in &output.shapes {
            if let egui::Shape::Rect(rect) = &shape.shape
                && (rect.rect.height() - (PIANO_ROW_H - 3.0)).abs() < 0.1
                && rect.rect.width() > 1.0
                && !rects.iter().any(|seen| seen.center() == rect.rect.center())
            {
                rects.push(rect.rect);
            }
        }
        rects
    }

    fn ruler_rect(output: &egui::FullOutput) -> Rect {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect)
                    if rect.fill == EG_CARBON
                        && (rect.rect.height() - PIANO_RULER_H).abs() < 0.1
                        && rect.rect.width() > 500.0 =>
                {
                    Some(rect.rect)
                }
                _ => None,
            })
            .expect("the pinned clip ruler is painted")
    }

    fn drag_band_with(
        studio: &mut Studio,
        ctx: &egui::Context,
        start: Pos2,
        end: Pos2,
        modifiers: egui::Modifiers,
    ) {
        for events in [
            vec![egui::Event::PointerMoved(start)],
            vec![egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            }],
            vec![egui::Event::PointerMoved(end)],
            vec![egui::Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            }],
        ] {
            let _ = editor_frame(studio, ctx, events);
        }
    }

    fn drag_band(studio: &mut Studio, ctx: &egui::Context, start: Pos2, end: Pos2) {
        drag_band_with(studio, ctx, start, end, egui::Modifiers::NONE);
    }

    fn click_at_with(
        studio: &mut Studio,
        ctx: &egui::Context,
        pos: Pos2,
        modifiers: egui::Modifiers,
    ) {
        for events in [
            vec![egui::Event::PointerMoved(pos)],
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            }],
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            }],
        ] {
            let _ = editor_frame(studio, ctx, events);
        }
    }

    fn click_at(studio: &mut Studio, ctx: &egui::Context, pos: Pos2) {
        click_at_with(studio, ctx, pos, egui::Modifiers::NONE);
    }

    fn press_outside_editor(studio: &mut Studio, ctx: &egui::Context) {
        let pos = Pos2::new(1450.0, 800.0);
        assert!(!studio.detail_rect.contains(pos));
        for events in [
            vec![egui::Event::PointerMoved(pos)],
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ] {
            let _ = editor_frame(studio, ctx, events);
        }
        assert!(!studio.piano_keyboard_focus, "clicking outside the editor clears its keyboard focus");
    }

    fn clip_notes(studio: &Studio, clip_id: u64) -> Vec<MidiNote> {
        let ClipKind::Midi(midi) = &studio.piano_clip(clip_id).unwrap().kind else {
            panic!("clip {clip_id} is not midi")
        };
        let mut notes = midi.notes.clone();
        notes.sort_by_key(|note| (note.start.ticks(), note.pitch));
        notes
    }

    fn starts(studio: &Studio, clip_id: u64) -> Vec<i64> {
        clip_notes(studio, clip_id)
            .iter()
            .map(|note| note.start.ticks())
            .collect()
    }

    fn select_phrase_notes(studio: &mut Studio, clip_id: u64) {
        let clip = studio.piano_clip(clip_id).unwrap().clone();
        let roll = studio.piano_roll(&clip);
        studio.sync_piano_selection(&roll);
        studio.piano_selection = roll
            .notes
            .iter()
            .filter(|(_, note)| note.start.ticks() < 3840)
            .map(|(&id, _)| id)
            .collect();
        studio.piano_selected = studio.piano_selection.first().copied();
        studio.piano_span = None;
        studio.piano_keyboard_focus = true;
        studio.piano_note_owned = true;
    }

    fn text_shape_center(output: &egui::FullOutput, label: &str) -> Option<Pos2> {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text)
                if text.galley.text() == label || text.galley.text().starts_with(label) =>
            {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
    }

    fn make_session_capture(studio: &mut Studio, clip_id: u64) {
        use daw_core::session_capture::{CapturedSessionClip, CapturedSessionCue};
        use std::num::NonZeroU64;
        let clip = studio
            .project
            .tracks
            .iter_mut()
            .flat_map(|track| track.clips.iter_mut())
            .find(|clip| clip.id == clip_id)
            .expect("captured clip exists");
        let duration = clip.duration.ticks().max(1) as u64;
        clip.session_capture = Some(CapturedSessionClip {
            loop_ticks: NonZeroU64::new(duration).unwrap(),
            phase_ticks: 0,
            launch_age_ticks: 0,
            start_offset_ns: 0,
            end_offset_ns: 0,
            cue: CapturedSessionCue::Initial,
            follow_stop: false,
            source_clip: 99,
            opening_audio: None,
        });
    }

    fn folded_phrase_studio() -> (Studio, u64, egui::Context) {
        let (mut studio, clip_id, ctx) = phrase_studio();
        let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[0].kind else {
            unreachable!()
        };
        for (note, pitch) in midi.notes.iter_mut().zip([62, 64, 66, 72]) {
            note.pitch = pitch;
        }
        studio.history = ProjectHistory::new(&studio.project);
        select_phrase_notes(&mut studio, clip_id);
        studio.piano_span = Some(PianoSpan { start: 0, end: 3840 });
        studio.fold = true;
        (studio, clip_id, ctx)
    }

    #[test]
    fn real_band_drag_then_note_keys_work_without_refocusing() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        prime_editor(&mut studio, &ctx);
        let output = editor_frame(&mut studio, &ctx, vec![]);
        let rects = note_rects(&output);
        assert_eq!(rects.len(), 4, "four note bodies painted");
        let band = rects.iter().copied().reduce(Rect::union).unwrap();
        let start = Pos2::new(band.left() + 1.0, band.bottom() + 2.0);
        let end = Pos2::new(band.right() + 6.0, band.top() - 2.0);
        assert!(
            rects.iter().all(|rect| !rect.contains(start)),
            "the drag must begin on empty grid"
        );
        drag_band(&mut studio, &ctx, start, end);
        assert_eq!(studio.piano_selection.len(), 4, "band selected every note");
        let clip_start = studio.piano_clip(clip_id).unwrap().start.ticks();
        // Release, then move the pointer away from the editor and use keys.
        assert!(!studio.detail_rect.contains(Pos2::new(3.0, 3.0)));
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![egui::Event::PointerMoved(Pos2::new(3.0, 3.0))],
        );
        let pitches = |studio: &Studio| -> Vec<u8> {
            let mut values: Vec<u8> = studio
                .piano_selection
                .iter()
                .map(|id| studio.piano_note(*id).unwrap().pitch)
                .collect();
            values.sort_unstable();
            values
        };
        let base = pitches(&studio);
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::ArrowUp, egui::Modifiers::NONE)],
        );
        assert_eq!(
            pitches(&studio),
            base.iter().map(|pitch| pitch + 1).collect::<Vec<_>>(),
            "plain up moves the selection one semitone"
        );
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::ArrowDown, egui::Modifiers::NONE)],
        );
        assert_eq!(pitches(&studio), base);
        let octave = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::ArrowUp, octave)],
        );
        assert_eq!(
            pitches(&studio),
            base.iter().map(|pitch| pitch + 12).collect::<Vec<_>>(),
            "ctrl+up moves the selection twelve semitones"
        );
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::ArrowDown, octave)],
        );
        assert_eq!(pitches(&studio), base);
        // The same keys never moved the clip to another track or in time.
        assert_eq!(studio.project.tracks.len(), 1);
        assert_eq!(studio.piano_clip(clip_id).unwrap().start.ticks(), clip_start);
    }

    #[test]
    fn horizontal_octave_shortcuts_keep_time_and_intervals() {
        let (mut studio, id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, id);
        let before = studio.project.clone();
        let command = egui::Modifiers::COMMAND | egui::Modifiers::CTRL;
        let _ = editor_frame(&mut studio, &ctx, vec![note_key(egui::Key::ArrowLeft, command)]);
        assert_eq!(clip_notes(&studio, id).iter().map(|n| n.pitch).collect::<Vec<_>>(), [48, 52, 55, 72]);
        assert_eq!(starts(&studio, id), [240, 960, 2880, 4800]);
        let _ = editor_frame(&mut studio, &ctx, vec![note_key(egui::Key::ArrowRight, command)]);
        assert_eq!(studio.project, before);
    }

    #[test]
    fn session_envelopes_never_edit_hidden_notes_or_cut_the_slot() {
        let (mut studio, id, ctx) = phrase_studio();
        let track = &mut studio.project.tracks[0];
        let clip = track.clips.remove(0);
        track.session_slots.insert(0, clip);
        studio.view = View::Session;
        studio.arrangement_selection.clear();
        select_phrase_notes(&mut studio, id);
        studio.show_clip_envelopes = true;
        let before = studio.project.clone();
        for event in [
            egui::Event::Cut,
            note_key(egui::Key::X, egui::Modifiers::COMMAND),
            note_key(egui::Key::ArrowUp, egui::Modifiers::NONE),
            note_key(egui::Key::Delete, egui::Modifiers::NONE),
        ] {
            let _ = editor_frame(&mut studio, &ctx, vec![event]);
            assert_eq!(starts(&studio, id), [240, 960, 2880, 4800]);
            assert_eq!(studio.project, before);
        }
        studio.menu_action(Some("cut_notes"));
        assert_eq!(studio.project, before);
        assert!(studio.piano_phrase.is_none());
        assert!(studio.clip_clipboard.is_empty());
    }

    #[test]
    fn pasted_band_survives_recopy_cut_undo_and_redo() {
        let (mut studio, id, ctx) = phrase_studio();
        let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[0].kind else {
            unreachable!()
        };
        for note in &mut midi.notes {
            note.duration = MusicalTime::from_ticks(240);
        }
        studio.history = ProjectHistory::new(&studio.project);
        select_phrase_notes(&mut studio, id);
        let source = PianoSpan { start: 0, end: 3840 };
        studio.piano_span = Some(source);
        observe_frame(&mut studio);
        assert!(studio.piano_copy());
        studio.piano_insertion = Some(7680);
        assert!(studio.piano_paste());
        observe_frame(&mut studio);
        let pasted = PianoSpan { start: 7680, end: 11520 };
        let span = |s: &Studio| s.piano_selection_span(&s.piano_roll(s.piano_clip(id).unwrap()));
        assert_eq!(span(&studio), Some(pasted));
        assert_eq!(studio.piano_clip(id).unwrap().duration.ticks(), 11520);
        studio.history_step(false);
        assert_eq!(span(&studio), Some(source));
        studio.history_step(true);
        assert_eq!(span(&studio), Some(pasted));
        assert!(studio.piano_cut());
        observe_frame(&mut studio);
        assert_eq!(studio.piano_phrase.as_ref().unwrap().span, 3840);
        assert_eq!(studio.history.undo_len(), 2);
        studio.history_step(false);
        assert_eq!(span(&studio), Some(pasted));
        studio.history_step(true);
        assert!(studio.piano_span.is_none());
        studio.history_step(false);
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Copy]);
        studio.piano_insertion = Some(11520);
        assert!(studio.piano_paste());
        assert_eq!(starts(&studio, id), [240, 960, 2880, 4800, 7920, 8640, 10560, 11760, 12480, 14400]);
    }

    #[test]
    fn ruler_uses_active_clip_boundary_and_shared_grid() {
        let mut studio = studio_with_open_clips();
        studio.project.tracks[1].clips[0].start = MusicalTime::from_ticks(480);
        studio.piano_zoom = 120.0;
        studio.piano_snap = true;
        studio.piano_grid_mode = EditorGridMode::Fixed;
        studio.piano_edit_division = EditDivision::Quarter;
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        studio.detail_rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(1400.0, 750.0));
        studio.select_note(SECOND, false);
        assert!(studio.piano_copy());
        prime_editor(&mut studio, &ctx);
        let ruler = ruler_rect(&editor_frame(&mut studio, &ctx, vec![]));
        let at = |tick: i64| Pos2::new(ruler.left() + PIANO_KEY_W + tick as f32 / 8.0, ruler.center().y);
        click_at(&mut studio, &ctx, at(720));
        assert_eq!(studio.piano_insertion, Some(960), "ruler {ruler:?}, click {:?}, status {}", at(720), studio.status);
        assert!(studio.piano_paste());
        assert!(starts(&studio, 4).contains(&480));
        studio.piano_snap = false;
        click_at(&mut studio, &ctx, at(720));
        assert_eq!(studio.piano_insertion, Some(720));
        click_at(&mut studio, &ctx, at(240));
        assert_eq!(studio.piano_insertion, None, "invalid click must not reuse a stale line");
        studio.pending_piano_scroll = Some(120.0);
        prime_editor(&mut studio, &ctx);
        click_at(&mut studio, &ctx, at(720));
        assert_eq!(studio.piano_insertion, Some(720 + PPQ));
    }

    #[test]
    fn cut_with_no_note_selection_never_cuts_the_clip_or_channel() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        studio.piano_keyboard_focus = true;
        let _ = editor_frame(&mut studio, &ctx, vec![]);
        let before = studio.project.clone();
        // The native event and the key event are both delivered by different
        // hosts; either must be consumed by the roll.
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Cut]);
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(
                egui::Key::X,
                egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            )],
        );
        assert_eq!(studio.project, before, "nothing was cut");
        assert!(studio.piano_clip(clip_id).is_some());
        assert!(studio.clip_clipboard.is_empty());
        assert!(studio.piano_phrase.is_none());
    }

    #[test]
    fn copied_phrase_pastes_with_rests_at_the_ruler_line_and_is_one_undo() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        studio.piano_edit_division = EditDivision::Quarter;
        studio.piano_snap = true;
        prime_editor(&mut studio, &ctx);
        let output = editor_frame(&mut studio, &ctx, vec![]);
        let mut rects = note_rects(&output);
        assert_eq!(rects.len(), 4);
        rects.sort_by(|a, b| a.left().total_cmp(&b.left()));
        // The first note is 480 ticks wide; derive px per tick from it so the
        // band and the ruler click land on exact musical ticks.
        let px_tick = rects[0].width() / 480.0;
        let x_of = |tick: i64| rects[0].left() + (tick - 240) as f32 * px_tick;
        let top = rects[2].top() - 2.0;
        let bottom = rects[0].bottom() + 2.0;
        drag_band(
            &mut studio,
            &ctx,
            Pos2::new(x_of(0) + 1.0, bottom),
            Pos2::new(x_of(3840) - 1.0, top),
        );
        assert_eq!(studio.piano_selection.len(), 3);
        assert_eq!(
            studio.piano_span,
            Some(PianoSpan { start: 0, end: 3840 }),
            "the one-bar span keeps its leading rest"
        );
        // Additive drag around notes that are already selected changes no
        // note ID and must not discard the retained musical span.
        drag_band_with(
            &mut studio,
            &ctx,
            Pos2::new(x_of(0) + 1.0, bottom),
            Pos2::new(x_of(3840) - 1.0, top),
            egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        );
        assert_eq!(studio.piano_selection.len(), 3);
        assert_eq!(
            studio.piano_span,
            Some(PianoSpan { start: 0, end: 3840 }),
            "additive selection keeps the existing phrase extent"
        );
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Copy]);
        assert_eq!(studio.piano_phrase.as_ref().unwrap().span, 3840);
        assert_eq!(studio.piano_phrase.as_ref().unwrap().notes.len(), 3);
        // Undo history stays untouched by copy and by moving the paste line.
        observe_frame(&mut studio);
        assert_eq!(studio.history.undo_len(), 0);
        let output = editor_frame(&mut studio, &ctx, vec![]);
        let ruler = ruler_rect(&output);
        click_at(
            &mut studio,
            &ctx,
            Pos2::new(x_of(7680) + 2.0, ruler.center().y),
        );
        assert_eq!(studio.piano_insertion, Some(7680));
        assert_eq!(starts(&studio, clip_id), [240, 960, 2880, 4800]);
        let before_paste = studio.project.clone();
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![egui::Event::Paste("notes".into())],
        );
        assert_eq!(
            starts(&studio, clip_id),
            [240, 960, 2880, 4800, 7920, 8640, 10560],
            "offsets come from the selection's left edge, including rests"
        );
        let pasted: Vec<MidiNote> = clip_notes(&studio, clip_id)
            .into_iter()
            .filter(|note| note.start.ticks() >= 7680)
            .collect();
        assert_eq!(
            pasted.iter().map(|note| note.pitch).collect::<Vec<_>>(),
            [60, 64, 67]
        );
        assert!(
            pasted
                .iter()
                .all(|note| note.duration.ticks() == 480 && note.velocity == 100)
        );
        let after_paste = studio.project.clone();
        observe_frame(&mut studio);
        assert_eq!(studio.history.undo_len(), 1, "one paste, one undo");
        studio.history_step(false);
        assert_eq!(studio.project, before_paste);
        studio.history_step(true);
        assert_eq!(studio.project, after_paste);
        // Save and reopen through the project serializer.
        let bytes = daw_core::project_to_json(&studio.project, false).unwrap();
        let reopened = daw_core::load_project_bytes(&bytes).unwrap().project;
        let mut reopened_notes: Vec<(u64, i64, u8, i64, u8)> = reopened
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .filter(|clip| clip.id == clip_id)
            .flat_map(|clip| match &clip.kind {
                ClipKind::Midi(midi) => midi
                    .notes
                    .iter()
                    .map(|note| {
                        (
                            clip.id,
                            note.start.ticks(),
                            note.pitch,
                            note.duration.ticks(),
                            note.velocity,
                        )
                    })
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect();
        reopened_notes.sort_unstable();
        assert_eq!(
            reopened_notes,
            clip_notes(&studio, clip_id)
                .iter()
                .map(|note| {
                    (
                        clip_id,
                        note.start.ticks(),
                        note.pitch,
                        note.duration.ticks(),
                        note.velocity,
                    )
                })
                .collect::<Vec<_>>()
        );
        // Paste the same snapshot again at a new ruler click.
        let output = editor_frame(&mut studio, &ctx, vec![]);
        let ruler = ruler_rect(&output);
        click_at(
            &mut studio,
            &ctx,
            Pos2::new(x_of(11520) + 2.0, ruler.center().y),
        );
        assert_eq!(studio.piano_insertion, Some(11520));
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![egui::Event::Paste("notes".into())],
        );
        assert_eq!(
            starts(&studio, clip_id),
            [240, 960, 2880, 4800, 7920, 8640, 10560, 11760, 12480, 14400]
        );
        observe_frame(&mut studio);
        assert_eq!(studio.history.undo_len(), 2);
        studio.history_step(false);
        assert_eq!(
            starts(&studio, clip_id),
            [240, 960, 2880, 4800, 7920, 8640, 10560]
        );
        // Cut removes only the notes the paste selected.
        let clip = studio.piano_clip(clip_id).unwrap().clone();
        let roll = studio.piano_roll(&clip);
        studio.piano_selection = roll
            .notes
            .iter()
            .filter(|(_, note)| note.start.ticks() >= 7680)
            .map(|(&id, _)| id)
            .collect();
        studio.piano_selected = studio.piano_selection.first().copied();
        studio.piano_span = None;
        assert_eq!(studio.piano_selection.len(), 3);
        let before_cut = studio.project.clone();
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Cut]);
        assert_eq!(starts(&studio, clip_id), [240, 960, 2880, 4800]);
        let after_cut = studio.project.clone();
        observe_frame(&mut studio);
        assert_eq!(studio.history.undo_len(), 2, "one cut, one undo");
        studio.history_step(false);
        assert_eq!(studio.project, before_cut);
        studio.history_step(true);
        assert_eq!(studio.project, after_cut);
    }

    #[test]
    fn native_and_key_clipboard_events_paste_only_once() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        studio.piano_edit_division = EditDivision::Quarter;
        select_phrase_notes(&mut studio, clip_id);
        let _ = editor_frame(&mut studio, &ctx, vec![]);
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Copy]);
        assert_eq!(studio.piano_phrase.as_ref().unwrap().notes.len(), 3);
        studio.piano_insertion = Some(7680);
        // A native paste and the key event in one frame run once.
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![
                egui::Event::Paste("notes".into()),
                note_key(
                    egui::Key::V,
                    egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
                ),
            ],
        );
        assert_eq!(starts(&studio, clip_id).len(), 7, "pasted exactly once");
        assert!(studio.error.is_none());
        // Key-only hosts still work, once per press.
        studio.piano_insertion = Some(11520);
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(
                egui::Key::V,
                egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            )],
        );
        assert_eq!(starts(&studio, clip_id).len(), 10);
        // Native-only hosts still work.
        studio.piano_insertion = Some(15360);
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![egui::Event::Paste("notes".into())],
        );
        assert_eq!(starts(&studio, clip_id).len(), 13);
        // A note copy leaves a short description on the system clipboard so
        // hosts that gate Ctrl+V on non-empty text still forward Paste.
        studio.piano_phrase = None;
        studio.editor_clipboard_text = None;
        assert!(studio.piano_copy());
        assert!(studio.editor_clipboard_text.is_some());
        let _ = editor_frame(&mut studio, &ctx, vec![]);
        assert!(studio.editor_clipboard_text.is_none(), "the copy is flushed once");
    }

    #[test]
    fn text_fields_and_other_clipboard_owners_keep_their_shortcuts() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        let before = studio.project.clone();
        // A focused text field owns the clipboard.
        let mut text = String::from("search");
        let clip = studio.piano_clip(clip_id).unwrap().clone();
        let mut frame = |studio: &mut Studio, events: Vec<egui::Event>| {
            let modifiers = events
                .iter()
                .find_map(|event| match event {
                    egui::Event::Key { modifiers, .. } if modifiers.any() => Some(*modifiers),
                    _ => None,
                })
                .unwrap_or_default();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 750.0))),
                    modifiers,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::TopBottomPanel::top("search_field").show(ctx, |ui| {
                        ui.add(egui::TextEdit::singleline(&mut text)).request_focus();
                    });
                    studio.editor_shortcuts(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| studio.piano_editor(ui, &clip));
                },
            );
        };
        frame(&mut studio, vec![]);
        frame(
            &mut studio,
            vec![
                egui::Event::Cut,
                note_key(
                    egui::Key::X,
                    egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
                ),
            ],
        );
        assert_eq!(studio.project, before, "typing keeps its own cut");
        assert!(studio.piano_phrase.is_none());
        // A focused channel keeps Ctrl+C for the channel clipboard. The
        // text field above loses focus at the end of the next frame.
        studio.edit_focus = EditFocus::Channel;
        studio.piano_keyboard_focus = false;
        let _ = editor_frame(&mut studio, &ctx, vec![]);
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(
                egui::Key::C,
                egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            )],
        );
        assert!(studio.channel_clipboard.is_some());
        assert!(studio.piano_phrase.is_none());
        // Selected automation points keep the copy.
        let track_id = studio.project.tracks[0].id;
        let mut lane = daw_core::AutomationLane::new(AutomationTarget::Volume);
        lane.set_point(MusicalTime::from_ticks(PPQ), 0.5);
        studio.project.tracks[0].automation.push(lane);
        studio.edit_focus = EditFocus::Automation;
        studio.automation_selected = vec![(track_id, 0, 0)];
        studio.piano_keyboard_focus = true;
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(
                egui::Key::C,
                egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            )],
        );
        assert!(studio.automation_clipboard.is_some());
        assert!(studio.piano_phrase.is_none());
    }

    #[test]
    fn edit_menu_delete_follows_the_owner_even_on_an_empty_roll() {
        let (mut studio, clip, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip);
        let before = studio.project.clone();
        observe_frame(&mut studio);
        for _ in 0..2 {
            press_outside_editor(&mut studio, &ctx);
            studio.menu_action(Some("delete_selection"));
            assert!(
                studio.piano_clip(clip).is_some(),
                "menu deleted the parent clip"
            );
            assert_eq!(starts(&studio, clip), [4800]);
        }
        verify_one_undo(&mut studio, &before);
        studio.edit_focus = EditFocus::Channel;
        studio.menu_action(Some("delete_selection"));
        assert!(studio.piano_clip(clip).is_some());
        studio.select_arrangement_clip(studio.project.tracks[0].id, clip, false, false);
        studio.menu_action(Some("delete_selection"));
        assert!(studio.piano_clip(clip).is_none());
    }

    #[test]
    fn hover_cannot_reclaim_paste_after_explicit_arrangement_selection() {
        let (mut studio, clip, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip);
        assert!(studio.piano_copy());
        studio.piano_insertion = Some(7680);
        studio.select_arrangement_clip(studio.project.tracks[0].id, clip, false, false);
        let before = studio.project.clone();
        let pointer = egui::Event::PointerMoved(studio.detail_rect.center());
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![pointer, egui::Event::Paste("notes".into())],
        );
        assert!(
            studio.project == before,
            "hover redirected paste to the roll"
        );
        assert!(!studio.midi_detail_has_keys(&ctx));
    }

    #[test]
    fn arrangement_native_cut_and_paste_dispatch_once_with_or_without_keys() {
        for with_keys in [false, true] {
            let (mut studio, clip, ctx) = phrase_studio();
            studio.select_arrangement_clip(studio.project.tracks[0].id, clip, false, false);
            let mut cut = vec![egui::Event::Cut];
            let mut paste = vec![egui::Event::Paste("clip".into())];
            if with_keys {
                cut.push(note_key(egui::Key::X, egui::Modifiers::COMMAND));
                paste.push(note_key(egui::Key::V, egui::Modifiers::COMMAND));
            }
            let output = editor_frame(&mut studio, &ctx, cut);
            assert!(output.platform_output.commands.iter().any(|cmd| {
                matches!(cmd, egui::OutputCommand::CopyText(text) if text == "rusty clips · 1")
            }));
            assert!(studio.piano_clip(clip).is_none());
            assert_eq!(studio.clip_clipboard.len(), 1);
            let _ = editor_frame(&mut studio, &ctx, paste);
            assert_eq!(studio.project.tracks[0].clips.len(), 1);
        }
    }

    #[test]
    fn native_clipboard_and_menu_delete_respect_channel_and_automation_focus() {
        let (mut studio, clip, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip);
        let track = studio.project.tracks[0].id;
        studio.edit_focus = EditFocus::Channel;
        let before = studio.project.clone();
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Copy]);
        assert!(studio.channel_clipboard.is_some());
        studio.selected_track = None;
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Cut]);
        assert_eq!(studio.project, before);
        assert!(studio.clip_clipboard.is_empty());

        studio.selected_track = Some(track);
        let mut lane = daw_core::AutomationLane::new(AutomationTarget::Volume);
        lane.set_point(MusicalTime::from_ticks(PPQ), 0.5);
        studio.project.tracks[0].automation.push(lane);
        studio.apply_automation_edit(AutomationEdit::Select {
            track,
            lane: 0,
            points: vec![0],
        });
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Copy]);
        assert!(studio.automation_clipboard.is_some());
        studio.menu_action(Some("delete_selection"));
        assert!(studio.project.tracks[0].automation[0].points.is_empty());
        studio.menu_action(Some("delete_selection"));
        assert_eq!(starts(&studio, clip), [240, 960, 2880, 4800]);
    }

    #[test]
    fn quick_alt_arrow_uses_modifiers_at_press_even_if_released_in_frame() {
        let (mut studio, clip, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip);
        let before = studio.project.clone();
        let _ = ctx.run(
            egui::RawInput {
                modifiers: egui::Modifiers::NONE,
                events: vec![note_key(egui::Key::ArrowRight, egui::Modifiers::ALT)],
                ..Default::default()
            },
            |ctx| studio.editor_shortcuts(ctx),
        );
        assert_eq!(studio.piano_clip(clip).unwrap().start.ticks(), 0);
        assert_eq!(starts(&studio, clip), [480, 1200, 3120, 4800]);
        verify_one_undo(&mut studio, &before);
    }

    #[test]
    fn time_nudge_checks_all_owners_before_moving_into_a_vacated_tick() {
        let mut studio = studio_with_open_clips();
        let ClipKind::Midi(midi) = &mut studio.project.tracks[1].clips[0].kind else {
            unreachable!()
        };
        midi.notes[1] = test_note(60, 349, 240);
        studio.history = ProjectHistory::new(&studio.project);
        studio.piano_keyboard_focus = true;
        studio.select_note(FIRST, false);
        studio.select_note(SECOND, true);
        let before = studio.project.clone();
        let selection = studio.piano_selection.clone();
        key(&mut studio, egui::Key::ArrowRight, egui::Modifiers::ALT);
        assert!(studio.project == before, "collision wrote to the project");
        assert_eq!(studio.piano_selection, selection);
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|s| s.contains("already starts"))
        );
        observe_frame(&mut studio);
        assert_eq!(studio.history.undo_len(), 0);

        let adjacent = PianoNoteId {
            clip: SECOND.clip,
            index: 1,
        };
        studio.select_note(adjacent, true);
        key(&mut studio, egui::Key::ArrowRight, egui::Modifiers::ALT);
        assert_eq!(studio.piano_note(FIRST).unwrap().start.ticks(), 349);
        assert_eq!(studio.piano_note(SECOND).unwrap().start.ticks(), 349);
        assert_eq!(studio.piano_note(adjacent).unwrap().start.ticks(), 589);
        verify_one_undo(&mut studio, &before);
    }

    #[test]
    fn duplicate_incoming_notes_abort_the_entire_move_or_paste() {
        let mut studio = studio_with_open_clips();
        let ClipKind::Midi(midi) = &mut studio.project.tracks[1].clips[0].kind else {
            unreachable!()
        };
        midi.notes[1].pitch = 60;
        midi.notes[1].velocity = 22;
        studio.history = ProjectHistory::new(&studio.project);
        studio.piano_keyboard_focus = true;
        studio.select_note(FIRST, false);
        studio.select_note(SECOND, true);
        studio.select_note(
            PianoNoteId {
                clip: SECOND.clip,
                index: 1,
            },
            true,
        );
        let before = studio.project.clone();
        let selection = studio.piano_selection.clone();
        assert!(studio.piano_copy());
        studio.piano_insertion = Some(7680);
        assert!(!studio.piano_paste());
        assert!(studio.project == before);
        for (arrow, modifiers) in [
            (egui::Key::ArrowRight, egui::Modifiers::ALT),
            (egui::Key::ArrowUp, egui::Modifiers::NONE),
        ] {
            studio.error = None;
            key(&mut studio, arrow, modifiers);
            assert!(studio.project == before);
            assert!(
                studio
                    .error
                    .as_deref()
                    .is_some_and(|s| s.contains("already starts"))
            );
        }
        assert_eq!(studio.piano_selection, selection);
        observe_frame(&mut studio);
        assert_eq!(studio.history.undo_len(), 0);
    }

    #[test]
    fn transpose_collision_rejects_all_owners_but_allows_vacated_pitches() {
        use egui::{Key, Modifiers};
        for (arrow, modifiers, neighbor, shifted) in [
            (Key::ArrowUp, Modifiers::NONE, 61, 62),
            (Key::ArrowDown, Modifiers::NONE, 59, 58),
            (Key::ArrowUp, Modifiers::COMMAND, 72, 84),
            (Key::ArrowDown, Modifiers::COMMAND, 48, 36),
        ] {
            let mut studio = studio_with_open_clips();
            let ClipKind::Midi(midi) = &mut studio.project.tracks[1].clips[0].kind else {
                unreachable!()
            };
            midi.notes[1].pitch = neighbor;
            studio.history = ProjectHistory::new(&studio.project);
            studio.piano_keyboard_focus = true;
            studio.select_note(FIRST, false);
            studio.select_note(SECOND, true);
            let before = studio.project.clone();
            let selection = studio.piano_selection.clone();
            key(&mut studio, arrow, modifiers);
            assert!(studio.project == before, "collision wrote to the project");
            assert_eq!(studio.piano_selection, selection);
            assert!(
                studio
                    .error
                    .as_deref()
                    .is_some_and(|s| s.contains("already starts"))
            );
            observe_frame(&mut studio);
            assert_eq!(studio.history.undo_len(), 0);

            // The neighboring pitch is safe once it moves in the same gesture.
            let adjacent = PianoNoteId {
                clip: SECOND.clip,
                index: 1,
            };
            studio.select_note(adjacent, true);
            key(&mut studio, arrow, modifiers);
            assert_eq!(studio.piano_note(FIRST).unwrap().pitch, neighbor);
            assert_eq!(studio.piano_note(SECOND).unwrap().pitch, neighbor);
            assert_eq!(studio.piano_note(adjacent).unwrap().pitch, shifted);
            verify_one_undo(&mut studio, &before);
        }
    }

    #[test]
    fn transposing_outside_the_midi_range_is_rejected_without_a_write() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[0].kind else {
            unreachable!()
        };
        midi.notes = vec![test_note(120, 0, 480), test_note(127, 960, 480)];
        studio.history = ProjectHistory::new(&studio.project);
        prime_editor(&mut studio, &ctx);
        input_band_all(&mut studio, &ctx, clip_id);
        let before = studio.project.clone();
        studio.piano_keyboard_focus = true;
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(
                egui::Key::ArrowUp,
                egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            )],
        );
        assert_eq!(studio.project, before, "no partial write");
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("0–127")),
            "a visible reason is shown: {:?}",
            studio.error
        );
        observe_frame(&mut studio);
        assert_eq!(studio.history.undo_len(), 0);
        // A move that fits keeps the interval between both notes.
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::ArrowDown, egui::Modifiers::NONE)],
        );
        let notes = clip_notes(&studio, clip_id);
        assert_eq!(
            notes.iter().map(|note| note.pitch).collect::<Vec<_>>(),
            [119, 126]
        );
    }

    fn input_band_all(studio: &mut Studio, ctx: &egui::Context, _clip_id: u64) {
        let output = editor_frame(studio, ctx, vec![]);
        let rects = note_rects(&output);
        let band = rects.iter().copied().reduce(Rect::union).unwrap();
        drag_band(
            studio,
            ctx,
            Pos2::new(band.left() + 1.0, band.bottom() + 2.0),
            Pos2::new(band.right() + 4.0, band.top() - 2.0),
        );
    }

    #[test]
    fn multi_clip_selection_pastes_back_into_its_own_clips() {
        let mut studio = studio_with_open_clips();
        // Clip 4 starts one bar in, so its roll offset is PPQ. Give its first
        // note a different local tick to prove each clip keeps its offset.
        let ClipKind::Midi(midi) = &mut studio.project.tracks[1].clips[0].kind else {
            unreachable!()
        };
        midi.notes[0].start = MusicalTime::from_ticks(600);
        studio.history = ProjectHistory::new(&studio.project);
        let roll = open_roll(&studio);
        studio.sync_piano_selection(&roll);
        studio.piano_selection = [FIRST, SECOND].into_iter().collect();
        studio.piano_selected = Some(FIRST);
        studio.piano_span = None;
        studio.piano_keyboard_focus = true;
        let ghost = studio.piano_clip(GHOST.clip).unwrap().clone();
        let ctx = eg_test_context();
        let _ = editor_frame(&mut studio, &ctx, vec![]);
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Copy]);
        studio.piano_insertion = Some(5000);
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Paste("n".into())]);
        let notes_of = |studio: &Studio, id: u64| -> Vec<(i64, u8)> {
            clip_notes(studio, id)
                .iter()
                .map(|note| (note.start.ticks(), note.pitch))
                .collect()
        };
        // The shared ruler keeps each clip's offset: clip 2 keeps local 5000,
        // clip 4 keeps local 5491 so its +PPQ offset survives the paste.
        assert_eq!(
            notes_of(&studio, 2),
            [(109, 60), (109, 64), (PPQ, 67), (4 * PPQ, 73), (5000, 60)]
        );
        assert_eq!(
            notes_of(&studio, 4),
            [(109, 64), (600, 60), (PPQ, 67), (4 * PPQ, 73), (5491, 60)]
        );
        assert_eq!(studio.piano_clip(GHOST.clip).unwrap(), &ghost, "unopened clip untouched");
        // The multi-clip owner still supplies both new notes' identities.
        assert_eq!(studio.piano_selection.len(), 2);
        // Move only the first owner's note. The second owner still collides,
        // so retrying the paste must not commit even the unobstructed owner.
        let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[0].kind else {
            unreachable!()
        };
        midi.notes.last_mut().unwrap().pitch = 61;
        let before = studio.project.clone();
        assert!(!studio.piano_paste());
        assert_eq!(studio.project, before);
        assert!(studio.error.as_deref().is_some_and(|s| s.contains("already starts")));
    }

    #[test]
    fn edge_crossing_note_copies_intact_and_a_negative_destination_is_rejected() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[0].kind else {
            unreachable!()
        };
        midi.notes = vec![
            test_note(60, 0, 1000),
            test_note(64, 1200, 240),
            test_note(67, 6000, 240),
        ];
        studio.history = ProjectHistory::new(&studio.project);
        studio.piano_snap = false;
        prime_editor(&mut studio, &ctx);
        let output = editor_frame(&mut studio, &ctx, vec![]);
        let rects = note_rects(&output);
        assert_eq!(rects.len(), 3);
        let mut ordered = rects.clone();
        ordered.sort_by(|a, b| a.left().total_cmp(&b.left()));
        let px_tick = ordered[0].width() / 1000.0;
        let x_of = |tick: i64| ordered[0].left() + tick as f32 * px_tick;
        drag_band(
            &mut studio,
            &ctx,
            Pos2::new(x_of(500), ordered[0].bottom() + 2.0),
            Pos2::new(x_of(2000), ordered[1].top() - 2.0),
        );
        assert_eq!(studio.piano_selection.len(), 2, "the crossing note is hit");
        let span = studio.piano_span.unwrap();
        assert!(
            (500..=510).contains(&span.start),
            "SNAP off keeps the pointer's exact tick, got {}",
            span.start
        );
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Copy]);
        let phrase = studio.piano_phrase.as_ref().unwrap();
        assert_eq!(phrase.notes[0].offset, -span.start);
        let crossing_offset = phrase.notes[0].offset;
        let next_offset = phrase.notes[1].offset;
        // Paste far enough right: the edge-crossing note stays whole.
        studio.piano_insertion = Some(5000);
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Paste("n".into())]);
        let notes = clip_notes(&studio, clip_id);
        assert_eq!(
            notes.iter().map(|note| note.start.ticks()).collect::<Vec<_>>(),
            [0, 1200, 5000 + crossing_offset, 5000 + next_offset, 6000]
        );
        assert!(5000 + crossing_offset < 5000, "it still begins left of the line");
        let crossing = notes
            .iter()
            .find(|note| note.start.ticks() == 5000 + crossing_offset)
            .unwrap();
        assert_eq!(
            crossing.duration.ticks(),
            1000,
            "no silent truncation at the edge"
        );
        // A destination that would start before the clip is rejected whole.
        let before = studio.project.clone();
        studio.piano_insertion = Some(0);
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Paste("n".into())]);
        assert_eq!(studio.project, before, "no partial write");
        assert!(
            studio
                .error
                .as_deref()
                .is_some_and(|error| error.contains("before its clip's beginning"))
        );
    }

    #[test]
    fn frozen_tracks_never_take_note_clipboard_edits() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        studio.project.tracks[0].frozen = Some(daw_core::FrozenRender {
            path: PathBuf::from("freeze.wav"),
            frames: 0,
        });
        let _ = editor_frame(&mut studio, &ctx, vec![]);
        let before = studio.project.clone();
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Cut]);
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(
                egui::Key::X,
                egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            )],
        );
        assert_eq!(studio.project, before);
        assert!(studio.piano_clip(clip_id).is_some());
        assert!(studio.piano_phrase.is_none());
    }

    #[test]
    fn drum_rack_piano_roll_cuts_notes_and_the_step_view_keeps_its_own_owner() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.detail = Detail::Clip;
        studio.add_midi_track();
        let track_id = studio.selected_track.unwrap();
        let track = studio.project.track_mut(track_id).unwrap();
        track.instrument = Some(BuiltinInstrument::drum_rack(default_drum_rack()));
        let clip_id = track.clips[0].id;
        let ClipKind::Midi(midi) = &mut track.clips[0].kind else {
            unreachable!()
        };
        midi.notes = vec![test_note(36, 0, 120), test_note(38, PPQ, 120)];
        midi.step_view = Some(true);
        studio.selected_clip = Some(clip_id);
        studio.arrangement_selection = vec![clip_id];
        studio.history = ProjectHistory::new(&studio.project);
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        studio.detail_rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(1400.0, 750.0));
        studio.piano_keyboard_focus = true;
        let _ = editor_frame(&mut studio, &ctx, vec![note_key(egui::Key::X, egui::Modifiers::COMMAND)]);
        assert_eq!(starts(&studio, clip_id), [0, PPQ]);
        studio.set_clip_step_view(clip_id, false);
        // Piano roll on the drum rack clip: Ctrl+X cuts only the selected hit.
        let clip = studio.piano_clip(clip_id).unwrap().clone();
        let roll = studio.piano_roll(&clip);
        studio.sync_piano_selection(&roll);
        studio.piano_selection = roll.notes.keys().copied().take(1).collect();
        studio.piano_selected = studio.piano_selection.first().copied();
        studio.piano_span = None;
        studio.piano_keyboard_focus = true;
        let _ = editor_frame(&mut studio, &ctx, vec![]);
        observe_frame(&mut studio);
        let before = studio.project.clone();
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Cut]);
        assert_eq!(starts(&studio, clip_id), [PPQ], "notes cut, clip kept");
        observe_frame(&mut studio);
        assert_eq!(studio.history.undo_len(), 2, "one view switch and one cut");
        studio.history_step(false);
        assert_eq!(studio.project, before);
        // In STEPS the lower editor owns the keys, including raw Ctrl+X.
        studio.set_clip_step_view(clip_id, true);
        studio.piano_keyboard_focus = true;
        studio.piano_phrase = None;
        let notes_before = clip_notes(&studio, clip_id);
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Cut]);
        let _ = editor_frame(&mut studio, &ctx, vec![note_key(egui::Key::X, egui::Modifiers::COMMAND)]);
        assert!(studio.piano_clip(clip_id).is_some(), "raw Ctrl+X cut the drum clip");
        assert!(studio.clip_clipboard.is_empty());
        assert!(studio.piano_phrase.is_none());
        assert_eq!(clip_notes(&studio, clip_id), notes_before);
    }

    #[test]
    fn edit_menu_note_actions_use_the_piano_commands() {
        let (mut studio, clip_id, _ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        studio.menu_action(Some("copy_notes"));
        assert_eq!(studio.piano_phrase.as_ref().unwrap().notes.len(), 3);
        studio.piano_insertion = Some(7680);
        studio.menu_action(Some("paste_notes"));
        // This selection was made per note, so its span starts at the first
        // note; the paste still keeps the relative phrase timing.
        assert_eq!(
            starts(&studio, clip_id),
            [240, 960, 2880, 4800, 7680, 8400, 10320]
        );
        // The paste left its notes selected, so cut removes only them.
        studio.menu_action(Some("cut_notes"));
        assert_eq!(starts(&studio, clip_id), [240, 960, 2880, 4800]);
        assert!(studio.piano_clip(clip_id).is_some());
    }

    #[test]
    fn automation_delete_keeps_selected_notes_and_removes_points() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        studio.piano_keyboard_focus = false;
        let track_id = studio.project.tracks[0].id;
        let mut lane = daw_core::AutomationLane::new(AutomationTarget::Volume);
        lane.set_point(MusicalTime::from_ticks(PPQ), 0.5);
        studio.project.tracks[0].automation.push(lane);
        studio.apply_automation_edit(AutomationEdit::Select {
            track: track_id,
            lane: 0,
            points: vec![0],
        });
        assert_eq!(studio.edit_focus, EditFocus::Automation);
        let notes_before = clip_notes(&studio, clip_id);
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert_eq!(clip_notes(&studio, clip_id), notes_before);
        assert_eq!(studio.project.tracks[0].clips.len(), 1);
        assert!(studio.project.tracks[0].automation[0].points.is_empty());
        assert!(studio.automation_selected.is_empty());
        let after_first = studio.project.clone();
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert_eq!(studio.project, after_first, "held/repeated Delete stays in automation focus");
        assert!(studio.piano_clip(clip_id).is_some());
    }

    #[test]
    fn settings_devices_and_modified_delete_never_fall_through_to_the_clip() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        let before = studio.project.clone();
        studio.settings.open = true;
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(
                egui::Key::X,
                egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            )],
        );
        assert_eq!(studio.project, before, "raw cut must not cut the clip with settings open");
        studio.settings.open = false;
        studio.show_devices = true;
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert_eq!(studio.project, before, "raw delete must not delete the clip with devices open");
        studio.show_devices = false;
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Backspace, egui::Modifiers::SHIFT)],
        );
        assert_eq!(studio.project, before, "shift+backspace must not delete the parent clip");
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert!(studio.piano_clip(clip_id).is_some());
        assert_eq!(clip_notes(&studio, clip_id).len(), 1, "plain delete still edits selected notes");
    }

    #[test]
    fn clicking_settings_or_devices_does_not_expose_clip_delete() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        let before = studio.project.clone();
        press_outside_editor(&mut studio, &ctx);
        studio.settings.open = true;
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert_eq!(studio.project, before, "Settings click must not expose clip Delete");
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(
                egui::Key::X,
                egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            )],
        );
        assert_eq!(studio.project, before, "Settings click must not expose clip Cut");
        studio.settings.open = false;
        press_outside_editor(&mut studio, &ctx);
        studio.show_devices = true;
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert_eq!(studio.project, before, "Devices window must not expose clip Delete");
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(
                egui::Key::X,
                egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            )],
        );
        assert_eq!(studio.project, before, "Devices window must not expose clip Cut");
    }

    #[test]
    fn edit_menu_note_actions_restore_note_keyboard_focus() {
        // Edit -> copy notes leaves selected notes armed for Delete.
        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        let before = studio.project.clone();
        press_outside_editor(&mut studio, &ctx);
        studio.menu_action(Some("copy_notes"));
        assert!(studio.piano_keyboard_focus, "copy notes restores grid focus");
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert!(studio.piano_clip(clip_id).is_some(), "Delete must not remove the clip");
        assert_eq!(starts(&studio, clip_id), [4800], "only selected notes were deleted");
        assert_ne!(studio.project, before);

        // Edit -> paste notes leaves pasted notes armed for Delete.
        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        assert!(studio.piano_copy());
        studio.piano_insertion = Some(7680);
        press_outside_editor(&mut studio, &ctx);
        studio.menu_action(Some("paste_notes"));
        assert!(studio.piano_keyboard_focus, "paste notes restores grid focus");
        assert!(starts(&studio, clip_id).contains(&7680));
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert!(studio.piano_clip(clip_id).is_some());
        assert_eq!(starts(&studio, clip_id), [240, 960, 2880, 4800]);
    }

    #[test]
    fn recorded_session_capture_notes_refuse_piano_copy_cut_paste_and_transpose() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        assert!(studio.piano_copy());
        make_session_capture(&mut studio, clip_id);
        let before = studio.project.clone();
        let duration = studio.piano_clip(clip_id).unwrap().duration.ticks();
        studio.piano_insertion = Some(7680);
        assert!(!studio.piano_paste());
        assert_eq!(studio.project, before, "paste cannot edit or extend a captured clip");
        assert_eq!(studio.piano_clip(clip_id).unwrap().duration.ticks(), duration);
        assert!(studio.error.as_deref().is_some_and(|error| error.contains("recorded session clips")));
        studio.error = None;
        assert!(!studio.piano_cut());
        assert!(!studio.piano_copy());
        assert_eq!(studio.project, before);
        for event in [
            note_key(egui::Key::ArrowUp, egui::Modifiers::NONE),
            egui::Event::Cut,
            note_key(egui::Key::Delete, egui::Modifiers::NONE),
        ] {
            let _ = editor_frame(&mut studio, &ctx, vec![event]);
            assert_eq!(studio.project, before);
            assert!(studio.piano_clip(clip_id).is_some());
        }
    }

    #[test]
    fn mixed_owner_selection_with_recorded_capture_refuses_piano_edits() {
        let mut studio = studio_with_open_clips();
        studio.select_note(SECOND, false);
        assert!(studio.piano_copy(), "copy the ordinary clip before the mixed protected selection");
        make_session_capture(&mut studio, FIRST.clip);
        let before = studio.project.clone();
        studio.select_note(FIRST, false);
        studio.select_note(SECOND, true);
        studio.piano_keyboard_focus = true;
        let ctx = eg_test_context();
        install_midnight_ember_theme(&ctx);
        studio.detail_rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(1400.0, 750.0));
        assert!(studio.piano_editable_clip().is_none());
        studio.piano_insertion = Some(5000);
        assert!(!studio.piano_paste());
        assert_eq!(studio.project, before);
        for event in [
            note_key(egui::Key::ArrowUp, egui::Modifiers::NONE),
            egui::Event::Cut,
            note_key(egui::Key::Delete, egui::Modifiers::NONE),
        ] {
            let _ = editor_frame(&mut studio, &ctx, vec![event]);
            assert_eq!(studio.project, before);
        }
        assert!(studio.piano_clip(FIRST.clip).is_some());
        assert!(studio.piano_clip(SECOND.clip).is_some());
    }

    #[test]
    fn fold_hides_notes_from_keyboard_copy_and_cut() {
        let (mut studio, clip_id, ctx) = folded_phrase_studio();
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Copy]);
        let phrase = studio.piano_phrase.as_ref().expect("visible notes copied");
        assert_eq!(phrase.notes.iter().map(|entry| entry.note.pitch).collect::<Vec<_>>(), [62, 64]);
        assert_eq!(phrase.span, 3840);
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Cut]);
        assert_eq!(
            clip_notes(&studio, clip_id).iter().map(|note| note.pitch).collect::<Vec<_>>(),
            [66, 72],
            "the hidden folded note must not be cut"
        );
        assert!(studio.piano_clip(clip_id).is_some());
    }

    #[test]
    fn fold_hides_notes_from_edit_menu_cut() {
        let (mut studio, clip_id, _ctx) = folded_phrase_studio();
        studio.menu_action(Some("cut_notes"));
        assert_eq!(
            clip_notes(&studio, clip_id).iter().map(|note| note.pitch).collect::<Vec<_>>(),
            [66, 72],
            "edit menu cut must exclude folded pitches"
        );
        assert!(studio.piano_clip(clip_id).is_some());
    }

    #[test]
    fn additive_note_click_toggle_preserves_retained_span() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        studio.piano_edit_division = EditDivision::Quarter;
        studio.piano_snap = true;
        prime_editor(&mut studio, &ctx);
        let output = editor_frame(&mut studio, &ctx, vec![]);
        let mut rects = note_rects(&output);
        assert_eq!(rects.len(), 4);
        rects.sort_by(|a, b| a.left().total_cmp(&b.left()));
        let px_tick = rects[0].width() / 480.0;
        let x_of = |tick: i64| rects[0].left() + (tick - 240) as f32 * px_tick;
        let top = rects[2].top() - 2.0;
        let bottom = rects[0].bottom() + 2.0;
        drag_band(
            &mut studio,
            &ctx,
            Pos2::new(x_of(0) + 1.0, bottom),
            Pos2::new(x_of(3840) - 1.0, top),
        );
        assert_eq!(studio.piano_selection.len(), 3);
        assert_eq!(studio.piano_span, Some(PianoSpan { start: 0, end: 3840 }));
        let output = editor_frame(&mut studio, &ctx, vec![]);
        let mut rects = note_rects(&output);
        rects.sort_by(|a, b| a.left().total_cmp(&b.left()));
        let first_note = rects[0].center();
        let command = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
        click_at_with(&mut studio, &ctx, first_note, command);
        assert_eq!(studio.piano_selection.len(), 2, "ctrl-click removes one selected note");
        assert_eq!(
            studio.piano_span,
            Some(PianoSpan { start: 0, end: 3840 }),
            "removing a note with an additive click keeps the retained band"
        );
        click_at_with(&mut studio, &ctx, first_note, command);
        assert_eq!(studio.piano_selection.len(), 3, "ctrl-click adds it back");
        assert_eq!(
            studio.piano_span,
            Some(PianoSpan { start: 0, end: 3840 }),
            "re-adding the note keeps the original rests"
        );
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Copy]);
        let phrase = studio.piano_phrase.as_ref().expect("phrase copied");
        assert_eq!(phrase.span, 3840);
        assert_eq!(phrase.notes.len(), 3);
        studio.piano_insertion = Some(7680);
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Paste("notes".into())]);
        assert_eq!(
            starts(&studio, clip_id),
            [240, 960, 2880, 4800, 7920, 8640, 10560]
        );
    }

    #[test]
    fn velocity_select_all_clears_obsolete_band_span() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        studio.piano_span = Some(PianoSpan { start: 0, end: 3840 });
        let clip = studio.piano_clip(clip_id).unwrap().clone();
        let notes = studio.piano_roll(&clip).notes;
        let menu_frame = |studio: &mut Studio,
                          ctx: &egui::Context,
                          events: Vec<egui::Event>|
         -> egui::FullOutput {
            let modifiers = events
                .iter()
                .find_map(|event| match event {
                    egui::Event::Key { modifiers, .. }
                    | egui::Event::PointerButton { modifiers, .. }
                        if modifiers.any() =>
                    {
                        Some(*modifiers)
                    }
                    _ => None,
                })
                .unwrap_or_default();
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 750.0))),
                    modifiers,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    studio.editor_shortcuts(ctx);
                    egui::Window::new("velocity test")
                        .fixed_pos(Pos2::new(80.0, 80.0))
                        .show(ctx, |ui| {
                            let _ = studio.velocity_menu(ui, &notes);
                        });
                },
            )
        };
        let _ = menu_frame(&mut studio, &ctx, vec![]);
        let output = menu_frame(&mut studio, &ctx, vec![]);
        let button = text_shape_center(&output, "select all notes")
            .expect("velocity select-all button is visible");
        for events in [
            vec![egui::Event::PointerMoved(button)],
            vec![egui::Event::PointerButton {
                pos: button,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            vec![egui::Event::PointerButton {
                pos: button,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ] {
            let _ = menu_frame(&mut studio, &ctx, events);
        }
        assert!(studio.piano_span.is_none(), "select all must not keep the old band");
        assert!(studio.piano_keyboard_focus, "velocity menu select-all restores note focus");
        assert!(studio.piano_note_owned);
        assert_eq!(studio.edit_focus, EditFocus::Clips);
        assert_eq!(studio.piano_selection.len(), 4);
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Copy]);
        let phrase = studio.piano_phrase.as_ref().expect("all notes copied");
        assert_eq!(phrase.notes.len(), 4);
        assert_eq!(phrase.span, 5040, "extent follows all four selected notes");
        // Move the pointer outside without clicking, then Delete.
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![egui::Event::PointerMoved(Pos2::new(1450.0, 800.0))],
        );
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert!(studio.piano_clip(clip_id).is_some(), "Delete targets notes, not the clip");
        assert!(clip_notes(&studio, clip_id).is_empty());
    }

    #[test]
    fn edit_menu_undo_and_redo_restore_note_keyboard_focus() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        studio.piano_span = Some(PianoSpan { start: 0, end: 3840 });
        observe_frame(&mut studio);
        studio.menu_action(Some("cut_notes"));
        assert_eq!(starts(&studio, clip_id), [4800]);
        observe_frame(&mut studio);
        press_outside_editor(&mut studio, &ctx);
        studio.menu_action(Some("undo"));
        assert!(studio.piano_keyboard_focus, "menu undo restores note focus");
        assert_eq!(studio.piano_selection.len(), 3);
        assert_eq!(studio.piano_span, Some(PianoSpan { start: 0, end: 3840 }));
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert!(studio.piano_clip(clip_id).is_some());
        assert_eq!(starts(&studio, clip_id), [4800]);

        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        studio.piano_span = Some(PianoSpan { start: 0, end: 3840 });
        observe_frame(&mut studio);
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::ArrowUp, egui::Modifiers::NONE)],
        );
        observe_frame(&mut studio);
        press_outside_editor(&mut studio, &ctx);
        studio.menu_action(Some("undo"));
        assert!(studio.piano_keyboard_focus, "menu undo after transpose restores note focus");
        press_outside_editor(&mut studio, &ctx);
        studio.menu_action(Some("redo"));
        assert!(studio.piano_keyboard_focus, "menu redo restores note focus");
        assert_eq!(studio.piano_selection.len(), 3);
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert!(studio.piano_clip(clip_id).is_some());
        assert_eq!(starts(&studio, clip_id), [4800]);

        // Cut -> undo -> redo restores an EMPTY note selection; focus must
        // still belong to the editor so Delete/raw Cut cannot remove the clip.
        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        studio.piano_span = Some(PianoSpan { start: 0, end: 3840 });
        observe_frame(&mut studio);
        studio.menu_action(Some("cut_notes"));
        observe_frame(&mut studio);
        press_outside_editor(&mut studio, &ctx);
        studio.menu_action(Some("undo"));
        press_outside_editor(&mut studio, &ctx);
        studio.menu_action(Some("redo"));
        assert!(studio.piano_keyboard_focus, "menu redo after cut restores note focus");
        assert!(studio.piano_selection.is_empty());
        assert_eq!(starts(&studio, clip_id), [4800]);
        let after_redo = studio.project.clone();
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert_eq!(studio.project, after_redo);
        assert!(studio.piano_clip(clip_id).is_some());
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(
                egui::Key::X,
                egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            )],
        );
        assert_eq!(studio.project, after_redo);
        assert!(studio.piano_clip(clip_id).is_some());
    }

    #[test]
    fn channel_focus_delete_and_history_overlay_keep_clip_and_focus() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        observe_frame(&mut studio);
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::ArrowUp, egui::Modifiers::NONE)],
        );
        observe_frame(&mut studio);
        let track_id = studio.project.tracks[0].id;
        studio.open_channel(track_id);
        assert_eq!(studio.edit_focus, EditFocus::Channel);
        assert_eq!(studio.detail, Detail::Channel);
        press_outside_editor(&mut studio, &ctx);
        studio.menu_action(Some("undo"));
        assert_eq!(studio.edit_focus, EditFocus::Channel, "history must not override channel focus");
        let restored = studio.project.clone();
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert_eq!(studio.project, restored, "Channel Delete must not remove the clip");
        assert!(studio.piano_clip(clip_id).is_some());
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(
                egui::Key::X,
                egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            )],
        );
        assert_eq!(studio.project, restored, "Channel raw Ctrl+X must not cut the clip");

        let (mut studio, _clip_id, ctx) = phrase_studio();
        let track_id = studio.project.tracks[0].id;
        let mut lane = daw_core::AutomationLane::new(AutomationTarget::Volume);
        lane.set_point(MusicalTime::from_ticks(PPQ), 0.5);
        studio.project.tracks[0].automation.push(lane);
        studio.apply_automation_edit(AutomationEdit::Select {
            track: track_id,
            lane: 0,
            points: vec![0],
        });
        assert_eq!(studio.edit_focus, EditFocus::Automation);
        studio.piano_keyboard_focus = true;
        let pos = Pos2::new(40.0, 40.0);
        let prime_window = |ctx: &egui::Context| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 750.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::Window::new("history")
                        .fixed_pos(Pos2::new(20.0, 20.0))
                        .fixed_size(Vec2::new(100.0, 80.0))
                        .show(ctx, |ui| {
                            ui.label("row");
                        });
                },
            );
        };
        prime_window(&ctx);
        let press = |pos| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let _ = editor_frame(&mut studio, &ctx, press(pos));
        assert_eq!(
            studio.edit_focus,
            EditFocus::Automation,
            "floating history click must not steal automation focus"
        );
        assert!(!studio.piano_keyboard_focus, "floating window click clears editor focus");

        studio.edit_focus = EditFocus::Channel;
        studio.piano_keyboard_focus = true;
        prime_window(&ctx);
        let _ = editor_frame(&mut studio, &ctx, press(pos));
        assert_eq!(
            studio.edit_focus,
            EditFocus::Channel,
            "floating history click must not steal channel focus"
        );
        assert!(!studio.piano_keyboard_focus);
    }

    #[test]
    fn additive_note_click_toggle_keeps_edge_crossing_span() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[0].kind else {
            unreachable!()
        };
        midi.notes = vec![
            test_note(60, 0, 1000),
            test_note(64, 1200, 240),
            test_note(67, 6000, 240),
        ];
        studio.history = ProjectHistory::new(&studio.project);
        studio.piano_snap = false;
        prime_editor(&mut studio, &ctx);
        let output = editor_frame(&mut studio, &ctx, vec![]);
        let rects = note_rects(&output);
        assert_eq!(rects.len(), 3);
        let mut ordered = rects.clone();
        ordered.sort_by(|a, b| a.left().total_cmp(&b.left()));
        let px_tick = ordered[0].width() / 1000.0;
        let x_of = |tick: i64| ordered[0].left() + tick as f32 * px_tick;
        drag_band(
            &mut studio,
            &ctx,
            Pos2::new(x_of(500), ordered[0].bottom() + 2.0),
            Pos2::new(x_of(2000), ordered[1].top() - 2.0),
        );
        assert_eq!(studio.piano_selection.len(), 2);
        let span_before = studio.piano_span.expect("band span");
        assert!((500..=510).contains(&span_before.start));
        assert!((1990..=2010).contains(&span_before.end));
        let output = editor_frame(&mut studio, &ctx, vec![]);
        let mut ordered = note_rects(&output);
        ordered.sort_by(|a, b| a.left().total_cmp(&b.left()));
        let first_note = ordered[0].center();
        let command = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
        click_at_with(&mut studio, &ctx, first_note, command);
        assert_eq!(studio.piano_selection.len(), 1);
        assert_eq!(studio.piano_span, Some(span_before));
        click_at_with(&mut studio, &ctx, first_note, command);
        assert_eq!(studio.piano_selection.len(), 2);
        assert_eq!(studio.piano_span, Some(span_before));
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Copy]);
        let phrase = studio.piano_phrase.as_ref().expect("phrase copied");
        assert_eq!(phrase.span, span_before.end - span_before.start);
        assert_eq!(phrase.notes.iter().map(|entry| entry.offset).collect::<Vec<_>>(), [-span_before.start, 1200 - span_before.start]);
        studio.piano_insertion = Some(5000);
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Paste("notes".into())]);
        assert_eq!(
            starts(&studio, clip_id),
            [0, 1200, 5000 - span_before.start, 5000 + 1200 - span_before.start, 6000]
        );
    }

    #[test]
    fn time_nudge_translates_retained_phrase_span() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        studio.piano_edit_division = EditDivision::Quarter;
        studio.piano_snap = true;
        prime_editor(&mut studio, &ctx);
        let output = editor_frame(&mut studio, &ctx, vec![]);
        let mut rects = note_rects(&output);
        assert_eq!(rects.len(), 4);
        rects.sort_by(|a, b| a.left().total_cmp(&b.left()));
        let px_tick = rects[0].width() / 480.0;
        let x_of = |tick: i64| rects[0].left() + (tick - 240) as f32 * px_tick;
        drag_band(
            &mut studio,
            &ctx,
            Pos2::new(x_of(0) + 1.0, rects[0].bottom() + 2.0),
            Pos2::new(x_of(3840) - 1.0, rects[2].top() - 2.0),
        );
        assert_eq!(studio.piano_span, Some(PianoSpan { start: 0, end: 3840 }));
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::ArrowRight, egui::Modifiers::ALT)],
        );
        assert_eq!(starts(&studio, clip_id), [1200, 1920, 3840, 4800]);
        assert_eq!(studio.piano_span, Some(PianoSpan { start: 960, end: 4800 }));
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Copy]);
        assert_eq!(studio.piano_phrase.as_ref().unwrap().span, 3840);
        studio.piano_insertion = Some(7680);
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Paste("notes".into())]);
        assert_eq!(
            starts(&studio, clip_id),
            [1200, 1920, 3840, 4800, 7920, 8640, 10560]
        );
    }

    #[test]
    fn additive_separate_note_outside_band_expands_retained_span() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        studio.piano_edit_division = EditDivision::Quarter;
        studio.piano_snap = true;
        prime_editor(&mut studio, &ctx);
        let output = editor_frame(&mut studio, &ctx, vec![]);
        let mut rects = note_rects(&output);
        rects.sort_by(|a, b| a.left().total_cmp(&b.left()));
        let px_tick = rects[0].width() / 480.0;
        let x_of = |tick: i64| rects[0].left() + (tick - 240) as f32 * px_tick;
        drag_band(
            &mut studio,
            &ctx,
            Pos2::new(x_of(0) + 1.0, rects[0].bottom() + 2.0),
            Pos2::new(x_of(3840) - 1.0, rects[2].top() - 2.0),
        );
        assert_eq!(studio.piano_span, Some(PianoSpan { start: 0, end: 3840 }));
        let output = editor_frame(&mut studio, &ctx, vec![]);
        let mut rects = note_rects(&output);
        rects.sort_by(|a, b| a.left().total_cmp(&b.left()));
        assert_eq!(rects.len(), 4);
        click_at_with(
            &mut studio,
            &ctx,
            rects[3].center(),
            egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        );
        assert_eq!(studio.piano_selection.len(), 4);
        assert_eq!(
            studio.piano_span,
            Some(PianoSpan { start: 0, end: 5280 }),
            "a separate note beyond the band expands the phrase to include its full body"
        );
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Copy]);
        let phrase = studio.piano_phrase.as_ref().expect("phrase copied");
        assert_eq!(phrase.span, 5280);
        assert_eq!(phrase.notes.len(), 4);
        studio.piano_insertion = Some(7680);
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Paste("notes".into())]);
        assert_eq!(
            starts(&studio, clip_id),
            [240, 960, 2880, 4800, 7920, 8640, 10560, 12480]
        );
    }

    #[test]
    fn left_nudge_cannot_shorten_the_retained_phrase() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        studio.piano_edit_division = EditDivision::Sixteenth;
        studio.piano_snap = true;
        prime_editor(&mut studio, &ctx);
        let output = editor_frame(&mut studio, &ctx, vec![]);
        let mut rects = note_rects(&output);
        rects.sort_by(|a, b| a.left().total_cmp(&b.left()));
        let px_tick = rects[0].width() / 480.0;
        let x_of = |tick: i64| rects[0].left() + (tick - 240) as f32 * px_tick;
        drag_band(
            &mut studio,
            &ctx,
            Pos2::new(x_of(0) + 1.0, rects[0].bottom() + 2.0),
            Pos2::new(x_of(3840) - 1.0, rects[2].top() - 2.0),
        );
        assert_eq!(studio.piano_span, Some(PianoSpan { start: 0, end: 3840 }));
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::ArrowLeft, egui::Modifiers::ALT)],
        );
        assert_eq!(starts(&studio, clip_id), [240, 960, 2880, 4800]);
        assert_eq!(studio.piano_span, Some(PianoSpan { start: 0, end: 3840 }));
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::ArrowRight, egui::Modifiers::ALT)],
        );
        assert_eq!(starts(&studio, clip_id), [480, 1200, 3120, 4800]);
        assert_eq!(studio.piano_span, Some(PianoSpan { start: 240, end: 4080 }));
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Copy]);
        assert_eq!(studio.piano_phrase.as_ref().unwrap().span, 3840);
        studio.piano_insertion = Some(7680);
        let _ = editor_frame(&mut studio, &ctx, vec![egui::Event::Paste("notes".into())]);
        assert_eq!(
            starts(&studio, clip_id),
            [480, 1200, 3120, 4800, 7920, 8640, 10560]
        );
    }

    #[test]
    fn channel_tab_and_shift_tab_take_channel_ownership() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        let _ = detail_frame(&mut studio, &ctx, vec![]);
        let _ = detail_frame(&mut studio, &ctx, vec![]);
        let output = detail_frame(&mut studio, &ctx, vec![]);
        let tab = text_shape_center(&output, "CHANNEL").expect("CHANNEL tab is painted");
        for events in [
            vec![egui::Event::PointerMoved(tab)],
            vec![egui::Event::PointerButton {
                pos: tab,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            vec![egui::Event::PointerButton {
                pos: tab,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ] {
            let _ = detail_frame(&mut studio, &ctx, events);
        }
        assert_eq!(studio.detail, Detail::Channel);
        assert_eq!(studio.edit_focus, EditFocus::Channel);
        let before = studio.project.clone();
        let _ = detail_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert_eq!(studio.project, before, "CHANNEL tab Delete must not remove the clip");
        assert!(studio.piano_clip(clip_id).is_some());
        let _ = detail_frame(
            &mut studio,
            &ctx,
            vec![note_key(
                egui::Key::X,
                egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            )],
        );
        assert_eq!(studio.project, before, "CHANNEL tab raw Ctrl+X must not cut the clip");
        assert!(studio.piano_clip(clip_id).is_some());

        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        studio.detail = Detail::Clip;
        studio.edit_focus = EditFocus::Clips;
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Tab, egui::Modifiers::SHIFT)],
        );
        assert_eq!(studio.detail, Detail::DrumSequencer);
        let before = studio.project.clone();
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert_eq!(studio.project, before, "Drum Sequencer focus must keep the melodic clip");
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Tab, egui::Modifiers::SHIFT)],
        );
        assert_eq!(studio.detail, Detail::Channel);
        assert_eq!(studio.edit_focus, EditFocus::Channel);
        let before = studio.project.clone();
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert_eq!(studio.project, before, "Shift+Tab Delete must not remove the clip");
        assert!(studio.piano_clip(clip_id).is_some());
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(
                egui::Key::X,
                egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
            )],
        );
        assert_eq!(studio.project, before);
        assert!(studio.piano_clip(clip_id).is_some());
    }

    #[test]
    fn history_window_chrome_keeps_note_owned_focus() {
        use std::hash::{Hash, Hasher};
        let (mut studio, clip_id, ctx) = phrase_studio();
        select_phrase_notes(&mut studio, clip_id);
        studio.history_panel_open = true;
        let history_frame = |studio: &mut Studio,
                             ctx: &egui::Context,
                             events: Vec<egui::Event>|
         -> egui::FullOutput {
            let modifiers = events
                .iter()
                .find_map(|event| match event {
                    egui::Event::Key { modifiers, .. }
                    | egui::Event::PointerButton { modifiers, .. }
                        if modifiers.any() =>
                    {
                        Some(*modifiers)
                    }
                    _ => None,
                })
                .unwrap_or_default();
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 750.0))),
                    modifiers,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    studio.editor_shortcuts(ctx);
                    studio.history_panel(ctx);
                },
            )
        };
        let _ = history_frame(&mut studio, &ctx, vec![]);
        let _ = history_frame(&mut studio, &ctx, vec![]);
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        "history".hash(&mut hasher);
        let step = (hasher.finish() % 6) as f32 * 28.0;
        let pos = Pos2::new(380.0 + step + 8.0, 140.0 + step + 8.0);
        let _ = history_frame(
            &mut studio,
            &ctx,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(studio.piano_keyboard_focus, "history chrome click keeps note focus");
        assert_eq!(studio.edit_focus, EditFocus::Clips);
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![egui::Event::PointerMoved(Pos2::new(1450.0, 800.0))],
        );
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert!(studio.piano_clip(clip_id).is_some());
        assert_eq!(starts(&studio, clip_id), [4800]);
    }

    #[test]
    fn pitch_only_tools_preserve_retained_phrase_span() {
        for tool in [PianoTool::Invert(60), PianoTool::Transpose(1)] {
            let (mut studio, clip_id, _ctx) = phrase_studio();
            let ClipKind::Midi(midi) = &mut studio.project.tracks[0].clips[0].kind else {
                unreachable!()
            };
            for note in &mut midi.notes {
                note.duration = MusicalTime::from_ticks(240);
            }
            studio.history = ProjectHistory::new(&studio.project);
            select_phrase_notes(&mut studio, clip_id);
            studio.piano_span = Some(PianoSpan { start: 0, end: 3840 });
            let starts_before = starts(&studio, clip_id);
            studio.accept_piano_tool(clip_id, PianoToolDialog::Transform(tool));
            assert_eq!(starts(&studio, clip_id), starts_before, "pitch-only timing unchanged");
            assert_eq!(
                studio.piano_span,
                Some(PianoSpan { start: 0, end: 3840 }),
                "pitch-only {tool:?} keeps the phrase boundary"
            );
            assert!(studio.piano_copy());
            let phrase = studio.piano_phrase.as_ref().expect("phrase copied");
            assert_eq!(phrase.span, 3840);
            assert_eq!(phrase.notes.len(), 3);
            studio.piano_insertion = Some(7680);
            assert!(studio.piano_paste());
            assert_eq!(
                starts(&studio, clip_id),
                [240, 960, 2880, 4800, 7920, 8640, 10560]
            );
        }
    }

    #[test]
    fn neutral_chrome_never_redirects_note_delete_or_cut_to_the_clip() {
        for event in [
            note_key(egui::Key::Delete, egui::Modifiers::NONE),
            note_key(egui::Key::X, egui::Modifiers::COMMAND),
            egui::Event::Cut,
        ] {
            let (mut studio, clip_id, ctx) = phrase_studio();
            prime_editor(&mut studio, &ctx);
            select_phrase_notes(&mut studio, clip_id);
            // Stop and dismissed menus clear pointer focus without selecting
            // an Arrangement object. Test both a selection and the empty roll.
            for _ in 0..2 {
                press_outside_editor(&mut studio, &ctx);
                let _ = editor_frame(&mut studio, &ctx, vec![event.clone()]);
                assert!(studio.piano_clip(clip_id).is_some(), "{event:?} removed the clip");
                assert_eq!(starts(&studio, clip_id), [4800]);
            }
        }
    }

    #[test]
    fn arrangement_clip_undo_keeps_clip_delete_ownership() {
        let (mut studio, clip_id, ctx) = phrase_studio();
        let track_id = studio.project.tracks[0].id;
        studio.select_arrangement_clip(track_id, clip_id, false, false);
        studio.piano_selection.clear();
        studio.piano_span = None;
        studio.piano_selected = None;
        assert!(!studio.piano_note_owned);
        observe_frame(&mut studio);
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::ArrowRight, egui::Modifiers::NONE)],
        );
        assert_ne!(studio.piano_clip(clip_id).unwrap().start.ticks(), 0);
        observe_frame(&mut studio);
        press_outside_editor(&mut studio, &ctx);
        studio.menu_action(Some("undo"));
        assert_eq!(studio.piano_clip(clip_id).unwrap().start.ticks(), 0);
        assert!(!studio.piano_keyboard_focus, "Arrangement undo stays clip-owned");
        let _ = editor_frame(
            &mut studio,
            &ctx,
            vec![note_key(egui::Key::Delete, egui::Modifiers::NONE)],
        );
        assert!(studio.piano_clip(clip_id).is_none(), "Delete removes the selected Arrangement clip");
    }

    #[test]
    fn quantize_preferences_round_trip_in_an_isolated_profile() {
        let dir = std::env::temp_dir().join(format!("rusty-piano-quantize-{}", std::process::id()));
        let settings = AppSettings::load(Some(dir.clone()));
        for json in [r#"{"strength":70}"#, r#"{"strength":70,"division":"1/2"}"#, r#"{"strength":70,"division":42}"#] {
            settings.save(PianoQuantizePrefs::FILE, json).unwrap();
            let old = PianoQuantizePrefs::load(Some(&dir));
            assert_eq!(old.division, EditDivision::Sixteenth);
            assert_eq!(old.strength, 70);
        }
        let prefs = PianoQuantizePrefs {
            division: EditDivision::TwoFiftySixth,
            strength: 70,
            swing: 64,
            part: QuantizePart::Both,
            humanize_ms: 3.5,
        };
        prefs.save(&settings).unwrap();
        let loaded = PianoQuantizePrefs::load(Some(&dir));
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(loaded, prefs);
    }
}
