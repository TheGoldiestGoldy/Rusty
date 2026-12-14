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
    strength: u8,
    swing: u8,
    part: QuantizePart,
    humanize_ms: f32,
}

impl Default for PianoQuantizePrefs {
    fn default() -> Self {
        let settings = QuantizeSettings::default();
        Self {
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
    Delete(BTreeSet<PianoNoteId>),
    Replace(PianoNoteId, Vec<MidiNote>),
    Positions(Vec<(PianoNoteId, i64, u8)>),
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
    fn apply(self, clip: &mut Clip) -> (bool, Vec<PianoNoteId>) {
        let ClipKind::Midi(midi) = &mut clip.kind else {
            return (false, Vec::new());
        };
        let note_id = |index| PianoNoteId {
            clip: clip.id,
            index,
        };
        let before = self.indices.iter().map(|&index| &midi.notes[index]);
        if before.clone().eq(self.output.iter()) {
            return (false, self.indices.into_iter().map(note_id).collect());
        }
        let edited_end = if self.indices.len() == self.output.len() {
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
        clip.duration = MusicalTime::from_ticks(clip_ticks_after_note_edit(
            clip.duration.ticks(),
            edited_end,
        ));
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

    fn piano_note(&self, id: PianoNoteId) -> Option<MidiNote> {
        let ClipKind::Midi(midi) = &self.piano_clip(id.clip)?.kind else {
            return None;
        };
        midi.notes.get(id.index).copied()
    }

    /// Gather the complete edit before writing anything. An error on one
    /// owner leaves every owner alone; a successful edit restarts once.
    fn apply_piano_edit(&mut self, roll: &PianoRoll, edit: PianoEdit) -> bool {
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
                for (id, delta, pitch) in positions
                    .into_iter()
                    .filter(|(id, ..)| roll.notes.contains_key(id))
                {
                    if let Some(mut note) = self.piano_note(id) {
                        note_tools::shift_note(&mut note, delta, i16::from(pitch));
                        let patch = patches.entry(id.clip).or_default();
                        patch.indices.push(id.index);
                        patch.output.push(note);
                    }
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
                match self.piano_transform(roll, tool) {
                    Ok(prepared) => patches = prepared,
                    Err(error) => {
                        self.error = Some(error.into());
                        return false;
                    }
                }
                !self.piano_selection.is_empty()
            }
            PianoEdit::Controller(_) => unreachable!("controller edit handled above"),
        };
        let mut changed = false;
        let mut selection = BTreeSet::new();
        for clip in self
            .project
            .tracks
            .iter_mut()
            .flat_map(Track::all_clips_mut)
        {
            if let Some(patch) = patches.remove(&clip.id) {
                let (modified, ids) = patch.apply(clip);
                changed |= modified;
                selection.extend(ids);
            }
        }
        if changed {
            if update_selection {
                self.piano_selected = selection.first().copied();
                self.piano_selection = selection;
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
                        grid_ticks: self.piano_grid.ticks(),
                        strength_percent: prefs.strength,
                        swing_percent: prefs.swing,
                        part: prefs.part,
                        humanize_after_ms: prefs.humanize_ms,
                        tempo_bpm: tempo,
                        seed: id,
                    },
                    roll.clip_offset(id),
                    tempo_at,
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
                .is_some_and(|pos| self.detail_rect.contains(pos));
        }
        if self.detail != Detail::Clip
            || ctx.wants_keyboard_input()
            || self.settings.open
            || self.show_devices
        {
            return false;
        }
        let modifiers = ctx.input(|i| i.modifiers);
        let held = |key| ctx.input(|i| i.key_pressed(key));
        // Delete retains the established selected-note behavior even when
        // the pointer has moved away from the editor.
        let delete = !modifiers.any() && (held(Key::Delete) || held(Key::Backspace));
        let pointed = ctx
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|pos| self.detail_rect.contains(pos));
        if !(self.piano_keyboard_focus || pointed || delete && self.piano_selected.is_some()) {
            return false;
        }
        let Some((_, clip)) = self.selected_clip_pair() else {
            return false;
        };
        if !matches!(clip.kind, ClipKind::Midi(_))
            || self.clip_shows_steps(clip) && !self.piano_multi_clip()
        {
            return false;
        }
        let clip_id = clip.id;
        if self.view == View::Arrangement && self.selected_arrangement_clips().any(|(track, clip)| {
            track.frozen.is_some() && matches!(clip.kind, ClipKind::Midi(_))
        }) {
            return false;
        }
        let arrow = if held(Key::ArrowLeft) || held(Key::ArrowDown) {
            -1
        } else if held(Key::ArrowRight) || held(Key::ArrowUp) {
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
        .position(held);
        let command = modifiers.command && !modifiers.alt;
        let nudge = arrow != 0 && (command || (modifiers.alt && !modifiers.command));
        let plain = !modifiers.any();
        if plain && held(Key::Escape) && self.piano_stamp.is_some() {
            self.piano_stamp = None;
            return true;
        }
        if plain && held(Key::Q) {
            self.open_piano_tool(
                clip_id,
                PianoToolDialog::Transform(PianoTool::Quantize(self.piano_quantize)),
            );
            return true;
        }
        let select_all = command && !modifiers.shift && held(Key::A);
        let duplicate = plain && held(Key::D);
        if !(select_all || delete || duplicate || nudge || plain && velocity.is_some()) {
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
            return true;
        }
        let edit = if delete {
            PianoEdit::Delete(self.piano_selection.clone())
        } else if duplicate {
            PianoEdit::Duplicate
        } else if nudge && command {
            PianoEdit::Positions(self.piano_positions(&roll, 0, |pitch| {
                (i64::from(pitch) + arrow * 12).clamp(0, 127) as u8
            }))
        } else if nudge {
            let step = if modifiers.shift {
                1
            } else {
                self.effective_piano_division().ticks()
            };
            PianoEdit::Positions(self.piano_positions(&roll, arrow * step, |pitch| pitch))
        } else if let Some(index) = velocity.filter(|_| plain) {
            let value = note_tools::velocity_percent((index as u8 + 1) * 10);
            PianoEdit::Velocities(self.piano_selection.iter().map(|&id| (id, value)).collect())
        } else {
            return false;
        };
        self.apply_piano_edit(&roll, edit);
        true
    }

    fn open_piano_tool(&mut self, active: u64, tool: PianoToolDialog) {
        self.piano_tool_dialog = Some((active, tool));
    }

    fn piano_tools_menu(&mut self, ui: &mut egui::Ui, active: u64) -> Option<PianoEdit> {
        let grid = self.piano_grid;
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
                ("length to grid", "set target note lengths to the current grid step.", PianoTool::Length(grid.ticks())),
                ("length ×2", "double the target note lengths.", PianoTool::ScaleLength(2, 1)),
                ("length ×½", "halve the target note lengths.", PianoTool::ScaleLength(1, 2)),
                ("reverse", "reverse target notes within their phrase's time span.", PianoTool::Reverse),
                ("glue", "merge touching or overlapping target notes of the same pitch.", PianoTool::Glue),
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
        let grid = self.piano_grid;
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
                    piano_tool_controls(ui, tool, grid);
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

fn piano_tool_controls(ui: &mut egui::Ui, tool: &mut PianoTool, grid: PianoGrid) {
    match tool {
        PianoTool::Quantize(prefs) => {
            piano_tool_heading(ui, "QUANTIZE");
            ui.label(format!("grid {}", grid.label()))
                .help("GRID", "uses the piano roll grid.");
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
    use super::*;

    const FIRST: PianoNoteId = PianoNoteId { clip: 2, index: 0 };
    const SECOND: PianoNoteId = PianoNoteId { clip: 4, index: 0 };
    const GHOST: PianoNoteId = PianoNoteId { clip: 6, index: 0 };
    const TRIMMED: PianoNoteId = PianoNoteId { clip: 4, index: 3 };

    fn test_note(pitch: u8, tick: i64, length: i64) -> MidiNote {
        MidiNote {
            step: Default::default(),
            pitch,
            start: MusicalTime::from_ticks(tick),
            duration: MusicalTime::from_ticks(length),
            velocity: 100,
            muted: false,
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
        studio.piano_grid = PianoGrid::Quarter;
        studio.project.tracks[1].clips[0].start = MusicalTime::from_ticks(PPQ / 2);
        let roll = open_roll(&studio);
        assert_eq!(roll.placement_tick(PPQ / 4, PPQ, true), None);
        assert_eq!(roll.placement_tick(3 * PPQ / 4, PPQ, true), Some(PPQ / 2));
        assert_eq!(roll.placement_tick(5 * PPQ / 4, PPQ, true), Some(PPQ / 2));
        studio.select_note(FIRST, false);
        studio.select_note(SECOND, true);
        assert!(studio.apply_piano_edit(
            &roll,
            PianoEdit::Transform(PianoTool::Quantize(PianoQuantizePrefs::default()))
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
            assert_eq!(note.start.ticks(), 108 + studio.piano_grid.ticks());
            assert_eq!(note.pitch, 72);
            assert_eq!(note.velocity, 89);
        }
        let before = studio.project.clone();
        key(&mut studio, Key::D, Modifiers::NONE);
        let expected = 108 + studio.piano_grid.ticks() + PPQ + PPQ / 2;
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
    fn precision_piano_entry_points_use_the_effective_division() {
        use egui::{Key, Modifiers};
        let mut studio = studio_with_open_clips();
        studio.project.tracks[1].clips[0].start = MusicalTime::from_ticks(137);
        let roll = open_roll(&studio);
        // Offset 137, q60: a click at roll tick 145 lands on line 180 (local 43);
        // SNAP off keeps the exact tick (local 8); a click before 137 is ignored.
        assert_eq!(roll.placement_tick(145, 60, true), Some(43));
        assert_eq!(roll.placement_tick(145, 60, false), Some(8));
        assert_eq!(roll.placement_tick(136, 60, true), None);
        assert_eq!(roll.placement_tick(136, 60, false), None);
        assert_eq!(roll.placement_tick(250, 60, true), Some(240 - 137));
        // Alt-arrow moves by the effective division, in both modes, and the
        // legacy field used by quantize and rate tools stays where it was.
        studio.piano_keyboard_focus = true;
        studio.select_note(FIRST, false);
        let legacy = studio.piano_grid;
        for division in EditDivision::ALL {
            studio.choose_piano_division(division);
            let before = studio.piano_note(FIRST).unwrap().start.ticks();
            key(&mut studio, Key::ArrowRight, Modifiers::ALT);
            assert_eq!(studio.piano_note(FIRST).unwrap().start.ticks() - before, division.ticks());
        }
        studio.piano_grid = legacy;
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

    #[test]
    fn quantize_preferences_round_trip_in_an_isolated_profile() {
        let dir = std::env::temp_dir().join(format!("rusty-piano-quantize-{}", std::process::id()));
        let settings = AppSettings::load(Some(dir.clone()));
        let prefs = PianoQuantizePrefs {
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
