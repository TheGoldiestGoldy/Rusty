// SPDX-License-Identifier: GPL-3.0-or-later
// Document-level undo/redo for every project edit.
//
// History is a list of `ProjectSnapshot`s. A snapshot shares each track
// (behind an `Arc`) with the previous one unless that track changed, so 100
// small edits on a big project store the big project once plus the edited
// tracks. The live project is compared with the last snapshot only at check
// points (a frame with input, a released gesture, or every 250 ms while
// something else edits it), never on idle frames, and the comparison
// allocates nothing unless a track really changed.
//
// A continuous slider/drag or text-entry gesture still creates ONE entry
// when pointer and text focus are released. Every entry stores the editor
// selection, so undoing a delete restores the deleted clip.
//
// History depth is bounded by memory (HISTORY_MEMORY_LIMIT), not by count.

use super::*;

const HISTORY_MEMORY_LIMIT: usize = 256 * 1024 * 1024;
/// How often a frame without input still checks for programmatic edits.
pub(super) const HISTORY_IDLE_CHECK: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct EditorSelection {
    pub(super) track: Option<u64>,
    pub(super) clip: Option<u64>,
    pub(super) piano_note: Option<PianoNoteId>,
    pub(super) piano_notes: BTreeSet<PianoNoteId>,
    pub(super) piano_span: Option<PianoSpan>,
    pub(super) piano_note_owned: bool,
    pub(super) clips: Vec<u64>,
}

#[derive(Clone)]
pub(super) struct HistorySnapshot {
    pub(super) project: ProjectSnapshot,
    pub(super) selection: EditorSelection,
    /// Approximate memory this entry holds that its neighbour does not.
    pub(super) bytes: usize,
    /// Short description of the edit that produced the state this entry
    /// restores ("Move 3 notes", "Add DELAY").
    pub(super) label: String,
}

pub(super) struct ProjectHistory {
    pub(super) last: ProjectSnapshot,
    last_selection: EditorSelection,
    pub(super) pending: Option<HistorySnapshot>,
    // A held fader still owns its write after passing through the start value.
    pub(super) gesture_faders: BTreeSet<(u64, AutomationTarget)>,
    pub(super) mapped_controls: BTreeSet<(u64, AutomationTarget)>,
    pub(super) pending_piano_notes: Vec<BTreeMap<u64, bool>>,
    pub(super) undo: std::collections::VecDeque<HistorySnapshot>,
    pub(super) redo: Vec<HistorySnapshot>,
    pub(super) bytes: usize,
    memory_limit: usize,
    /// Bumped on every detected edit, undo and redo. Saves and autosaves
    /// compare revisions instead of whole projects.
    pub(super) revision: u64,
    pub(super) checked: Instant,
}

impl ProjectHistory {
    pub(super) fn new(project: &Project) -> Self {
        Self {
            last: ProjectSnapshot::new(project),
            last_selection: EditorSelection::default(),
            gesture_faders: BTreeSet::new(),
            mapped_controls: BTreeSet::new(),
            pending_piano_notes: Vec::new(),
            pending: None,
            undo: Default::default(),
            redo: Vec::new(),
            bytes: 0,
            memory_limit: HISTORY_MEMORY_LIMIT,
            revision: 0,
            checked: Instant::now(),
        }
    }

    /// Bring `last` up to date with the live project. The first change
    /// after a commit remembers the state it started from.
    pub(super) fn sync(&mut self, project: &mut Project) {
        self.checked = Instant::now();
        if let Some(next) = self.last.next(project) {
            if self.pending.is_none() {
                self.pending = Some(HistorySnapshot {
                    project: self.last.clone(),
                    selection: self.last_selection.clone(),
                    bytes: 0,
                    label: String::new(),
                });
            }
            if let Some(start) = &self.pending {
                if start.project.master().volume != next.master().volume {
                    self.gesture_faders
                        .insert((MASTER_CHANNEL_KEY, AutomationTarget::MasterVolume));
                }
                for (a, b) in start.project.tracks().zip(next.tracks()) {
                    if a.id != b.id || std::ptr::eq(a, b) {
                        continue;
                    }
                    if a.volume != b.volume {
                        self.gesture_faders.insert((a.id, AutomationTarget::Volume));
                    }
                    if a.pan != b.pan {
                        self.gesture_faders.insert((a.id, AutomationTarget::Pan));
                    }
                }
            }
            self.last = next;
            self.revision += 1;
        }
    }

    /// Per-frame entry point: checks only when a check could find something.
    pub(super) fn observe_frame(
        &mut self,
        project: &mut Project,
        selection: EditorSelection,
        gesture_active: bool,
        had_input: bool,
    ) {
        if had_input
            || self.pending.is_some() && !gesture_active
            || self.checked.elapsed() >= HISTORY_IDLE_CHECK
        {
            self.observe(project, selection, gesture_active);
        }
    }

    /// Selection-only changes never create history; they only update the
    /// selection that the next edit will restore.
    pub(super) fn observe(
        &mut self,
        project: &mut Project,
        selection: EditorSelection,
        gesture_active: bool,
    ) {
        self.sync(project);
        self.last_selection = selection;
        if !gesture_active {
            self.commit();
        }
    }

    /// Keep disjoint pending piano transactions separate; transactions that
    /// share a clip remain one ownership group until their history boundary.
    pub(super) fn note_piano_edit(&mut self, mut affected: BTreeMap<u64, bool>) {
        let mut index = 0;
        while index < self.pending_piano_notes.len() {
            if self.pending_piano_notes[index]
                .keys()
                .any(|id| affected.contains_key(id))
            {
                for (id, duration) in self.pending_piano_notes.remove(index) {
                    affected
                        .entry(id)
                        .and_modify(|previous| *previous |= duration)
                        .or_insert(duration);
                }
                index = 0;
            } else {
                index += 1;
            }
        }
        if !affected.is_empty() {
            self.pending_piano_notes.push(affected);
        }
    }

    /// Finish note edits on the affected clips as one gesture while other
    /// pending project fields remain owned by their existing gestures.
    /// A true map value includes a clip-length change from the same gesture.
    pub(super) fn finish_pending_note_gesture(
        &mut self,
        source: &ProjectSnapshot,
        clips: &BTreeMap<u64, bool>,
    ) {
        let Some(pending) = &mut self.pending else {
            return;
        };
        let mut projected = pending.project.clone();
        for track in source.tracks() {
            for source_clip in track.all_clips() {
                let Some(&include_duration) = clips.get(&source_clip.id) else {
                    continue;
                };
                let ClipKind::Midi(source_midi) = &source_clip.kind else {
                    continue;
                };
                let Some(existing) = projected
                    .tracks()
                    .find(|candidate| candidate.id == track.id)
                    .and_then(|candidate| {
                        candidate.all_clips().find(|clip| clip.id == source_clip.id)
                    })
                else {
                    continue;
                };
                let ClipKind::Midi(existing_midi) = &existing.kind else {
                    continue;
                };
                if existing_midi.notes == source_midi.notes
                    && (!include_duration || existing.duration == source_clip.duration)
                {
                    continue;
                }
                let Some(clip) = projected
                    .track_mut(track.id)
                    .and_then(|track| track.all_clips_mut().find(|clip| clip.id == source_clip.id))
                else {
                    continue;
                };
                let ClipKind::Midi(midi) = &mut clip.kind else {
                    continue;
                };
                if midi.notes != source_midi.notes {
                    midi.notes.clone_from(&source_midi.notes);
                }
                if include_duration {
                    clip.duration = source_clip.duration;
                }
            }
        }
        if projected.same_as(&pending.project) {
            return;
        }
        let before = pending.clone();
        pending.project = projected.clone();
        self.record_edit(before, Some(&projected));
    }

    /// Record a completed STEP paint independently of another held gesture.
    /// Project only the changed clip's MIDI notes onto the pending baseline,
    /// as for disjoint MIDI-mapped writes; leave unrelated tempo/text/controls
    /// pending. If another gesture already owns these notes, keep coalescing
    /// through the ordinary history observer instead of overwriting it.
    pub(super) fn finish_step_note_stroke(
        &mut self,
        project: &mut Project,
        track_id: u64,
        clip_id: u64,
        stroke_start: &ProjectSnapshot,
        selection_before: EditorSelection,
        selection: EditorSelection,
    ) {
        fn notes(snapshot: &ProjectSnapshot, track_id: u64, clip_id: u64) -> Option<&[MidiNote]> {
            let track = snapshot.tracks().find(|track| track.id == track_id)?;
            let clip = track.all_clips().find(|clip| clip.id == clip_id)?;
            let ClipKind::Midi(midi) = &clip.kind else {
                return None;
            };
            Some(&midi.notes)
        }
        self.sync(project);
        let Some(pending) = &mut self.pending else {
            return;
        };
        let Some(before_notes) = notes(stroke_start, track_id, clip_id) else {
            return;
        };
        let Some(after_notes) = notes(&self.last, track_id, clip_id) else {
            return;
        };
        if before_notes == after_notes
            || notes(&pending.project, track_id, clip_id) != Some(before_notes)
        {
            return;
        }
        let mut projected = pending.project.clone();
        let Some(track) = projected.track_mut(track_id) else {
            return;
        };
        let Some(clip) = track.all_clips_mut().find(|clip| clip.id == clip_id) else {
            return;
        };
        let ClipKind::Midi(midi) = &mut clip.kind else {
            return;
        };
        midi.notes = after_notes.to_vec();
        let mut before = pending.clone();
        before.selection = selection_before;
        pending.project = projected.clone();
        self.record_edit(before, Some(&projected));
        self.observe(project, selection, true);
    }

    pub(super) fn commit(&mut self) {
        self.gesture_faders.clear();
        self.pending_piano_notes.clear();
        let Some(before) = self.pending.take() else {
            return;
        };
        self.record_edit(before, None);
    }

    fn record_edit(&mut self, mut before: HistorySnapshot, projected: Option<&ProjectSnapshot>) {
        let after = projected.unwrap_or(&self.last);
        // A gesture that ends where it started leaves no entry.
        if after.same_as(&before.project) {
            return;
        }
        before.bytes = before.project.unshared_bytes(Some(after));
        before.label = before.project.change_label(after);
        self.push_undo(before);
        self.redo.clear();
    }

    fn push_undo(&mut self, entry: HistorySnapshot) {
        self.bytes += entry.bytes;
        self.undo.push_back(entry);
        while self.bytes > self.memory_limit && self.undo.len() > 1 {
            let dropped = self.undo.pop_front().expect("len > 1");
            self.bytes -= dropped.bytes;
        }
    }

    pub(super) fn step(
        &mut self,
        project: &mut Project,
        selection: EditorSelection,
        redo: bool,
    ) -> Option<EditorSelection> {
        self.observe(project, selection.clone(), false);
        let target = if redo {
            self.redo.pop()?
        } else {
            let entry = self.undo.pop_back()?;
            self.bytes -= entry.bytes;
            entry
        };
        let current = HistorySnapshot {
            bytes: self.last.unshared_bytes(Some(&target.project)),
            project: self.last.clone(),
            selection,
            // The edit being undone/redone is the one this state returns to.
            label: target.label.clone(),
        };
        if redo {
            self.push_undo(current);
        } else {
            self.redo.push(current);
        }
        target.project.restore_into(project, &self.last);
        self.last = target.project;
        self.last_selection = target.selection.clone();
        self.revision += 1;
        Some(target.selection)
    }

    #[cfg(test)]
    pub(super) fn undo(
        &mut self,
        project: &mut Project,
        selection: EditorSelection,
    ) -> Option<EditorSelection> {
        self.step(project, selection, false)
    }

    #[cfg(test)]
    pub(super) fn redo(
        &mut self,
        project: &mut Project,
        selection: EditorSelection,
    ) -> Option<EditorSelection> {
        self.step(project, selection, true)
    }

    /// An up-to-date shared copy for a background save.
    pub(super) fn snapshot(&mut self, project: &mut Project) -> ProjectSnapshot {
        self.sync(project);
        self.last.clone()
    }

    pub(super) fn relocate_impulses(
        &mut self,
        project: &mut Project,
        rewrites: &[(PathBuf, PathBuf)],
    ) {
        if rewrites.is_empty() {
            return;
        }
        crate::project_media::apply_impulse_rewrites(project, rewrites);
        ProjectSnapshot::relocate_impulses(
            std::iter::once(&mut self.last).chain(
                self.pending
                    .iter_mut()
                    .chain(&mut self.undo)
                    .chain(&mut self.redo)
                    .map(|entry| &mut entry.project),
            ),
            rewrites,
        );
    }

    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    /// Number of undoable steps: the index of the current state.
    pub(super) fn position(&self) -> usize {
        self.undo.len()
    }

    /// Every history state in time order, with a label per step. The first
    /// label is an empty "start" row; the last entry is the current state.
    /// `position` says which row is current.
    pub(super) fn rows(&self) -> Vec<String> {
        let mut rows = Vec::with_capacity(self.undo.len() + self.redo.len() + 1);
        rows.push("Start".to_string());
        for entry in &self.undo {
            rows.push(entry.label.clone());
        }
        // The redo stack's last entry is the next redo, so reversing it gives
        // time order (nearest future first).
        for entry in self.redo.iter().rev() {
            rows.push(entry.label.clone());
        }
        rows
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty() || self.pending.is_some()
    }

    pub(super) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    #[cfg(test)]
    pub(super) fn undo_len(&self) -> usize {
        self.undo.len()
    }
}

impl Studio {
    pub(super) fn editor_selection(&self) -> EditorSelection {
        EditorSelection {
            track: self.selected_track,
            clip: self.selected_clip,
            piano_note: self.piano_selected,
            piano_notes: self.piano_selection.clone(),
            piano_span: self.piano_span,
            piano_note_owned: self.piano_note_owned,
            clips: self.arrangement_selection.clone(),
        }
    }

    /// Restore a historical selection only when the referenced objects still
    /// exist. Never leave a stale clip ID or piano-note index selected.
    fn restore_editor_selection(&mut self, selection: EditorSelection) {
        self.selected_track = selection
            .track
            .filter(|id| self.project.tracks.iter().any(|t| t.id == *id))
            .or_else(|| self.project.tracks.first().map(|t| t.id));
        self.selected_clip = selection.clip.filter(|id| {
            self.project
                .tracks
                .iter()
                .any(|t| t.all_clips().any(|c| c.id == *id))
        });
        self.arrangement_selection = selection.clips;
        self.arrangement_selection.retain(|id| {
            self.project
                .tracks
                .iter()
                .any(|t| t.clips.iter().any(|clip| clip.id == *id))
        });
        self.piano_span = None;
        if let Some((_, clip)) = self.selected_clip_pair() {
            let roll = self.piano_roll(clip);
            self.sync_piano_selection(&roll);
            self.piano_selection = selection.piano_notes;
            let count = self.piano_selection.len();
            self.piano_selection
                .retain(|id| roll.notes.contains_key(id));
            if count > 0 && self.piano_selection.len() == count {
                self.piano_span = selection.piano_span;
            }
            self.piano_selected = selection
                .piano_note
                .filter(|id| self.piano_selection.contains(id))
                .or_else(|| self.piano_selection.first().copied());
        } else {
            self.piano_selected = None;
            self.piano_selection.clear();
            self.piano_selection_clips.clear();
            self.piano_insertion = None;
        }
        let owned = selection.piano_note_owned
            && self.edit_focus == EditFocus::Clips
            && self.midi_detail_open();
        self.piano_note_owned = owned;
        self.piano_keyboard_focus = owned;
    }

    /// Complete a conflicting piano preview before the STEP editor changes
    /// note indices. Keep each completed multi-clip edit atomic in history.
    pub(super) fn finish_conflicting_note_gestures(&mut self, clip_id: u64) {
        let selection = self.editor_selection();
        self.history.observe(&mut self.project, selection, true);
        let previous = self.history.last.clone();
        let prior_piano = std::mem::take(&mut self.history.pending_piano_notes);
        let affected = self.finish_piano_gestures(clip_id);
        self.history.sync(&mut self.project);
        // Only the just-completed preview could have added ownership while
        // finish_piano_gestures ran. Its whole transaction is recorded below.
        self.history.pending_piano_notes.clear();
        for group in prior_piano {
            if group.contains_key(&clip_id) || affected.keys().any(|id| group.contains_key(id)) {
                self.history.finish_pending_note_gesture(&previous, &group);
            } else {
                self.history.pending_piano_notes.push(group);
            }
        }
        if !affected.is_empty() {
            let completed = self.history.last.clone();
            self.history
                .finish_pending_note_gesture(&completed, &affected);
        }
        let completed = self.history.last.clone();
        self.history
            .finish_pending_note_gesture(&completed, &BTreeMap::from([(clip_id, false)]));
    }

    /// MIDI runs before editor input. Group a burst in one frame, and keep a
    /// disjoint write separate even when another control is still being dragged.
    pub(super) fn finish_mapped_controls(&mut self) {
        if self.history.mapped_controls.is_empty() {
            return;
        }
        let controls = std::mem::take(&mut self.history.mapped_controls);
        let selection = self.editor_selection();
        let Some(start) = &mut self.history.pending else {
            self.history.observe(&mut self.project, selection, false);
            return;
        };
        // Project only the mapped fields onto the gesture baseline. Pushing
        // the live project here would capture an intermediate drag value.
        let mut projected = start.project.clone();
        for (owner, target) in controls {
            if self.history.gesture_faders.contains(&(owner, target))
                || self
                    .automation_gesture
                    .as_ref()
                    .is_some_and(|g| g.track == owner && g.target == target)
            {
                continue;
            }
            project_mapped_control(
                &mut projected,
                &self.history.last,
                &self.project,
                owner,
                target,
            );
        }
        if !projected.same_as(&start.project) {
            let before = start.clone();
            start.project = projected.clone();
            self.history.record_edit(before, Some(&projected));
        }
        // Keep the gesture open and make subsequent comparisons see this
        // frame's MIDI values, including same-target writes and net-zero edits.
        self.history.observe(&mut self.project, selection, true);
    }

    pub(super) fn history_step(&mut self, redo: bool) {
        if self.audio_take_present() || self.midi_take_present() {
            self.error = Some("finish recording before undo or redo".into());
            return;
        }
        let selection = self.editor_selection();
        let before = self.project.clone();
        let restored = self.history.step(&mut self.project, selection, redo);
        let Some(restored) = restored else { return };
        let only_effect_params_differ = self.only_effect_params_differ(&before);
        // Observe the outgoing pre-restore state even when no poll saw it
        // (e.g. a rendered edit followed by Ctrl+Z), then the restored state.
        // Multi-step History jumps repeat this per successful restore, so an
        // intermediate state cannot be skipped by an equal final state. Only
        // successful restores reach this point; no-op/refused paths return
        // above and no History step is added.
        let plan_inputs_changed = Self::recording_plan_inputs_differ(&before, &self.project);
        let restored_project = self.maintain_project(|project| std::mem::replace(project, before));
        self.sync_os_drop_lineage();
        // Bringing the restored project back is the edit.
        let before = self.edit_project(|project| std::mem::replace(project, restored_project));
        self.forget_values_before_history_step(&before);
        self.restore_editor_selection(restored);
        self.sync_os_drop_lineage();
        self.session_active.retain(|track, clip| {
            self.project
                .tracks
                .iter()
                .any(|t| t.id == *track && t.session_slots.values().any(|c| c.id == *clip))
        });
        self.status = if redo {
            "redid project edit".into()
        } else {
            "undid project edit".into()
        };
        if plan_inputs_changed {
            self.note_recording_plan_changed();
        }
        // Automation point indices refer to the pre-undo lanes.
        self.automation_selected.clear();
        self.sync_native_handles();
        // Comparison slots belong to the pre-undo device state.
        self.forget_preset_comparisons();
        // The restored project's plug-in state is the truth now: values the
        // running workers moved must not be captured back over it.
        self.forget_moved_plugin_params();
        if only_effect_params_differ {
            // Knob-only undo: the live banks and routes take the old
            // values, no rebuild.
            self.push_all_effect_params();
            self.push_mixer_routes();
        } else {
            self.restart_for_edit();
        }
    }

    /// Jump to history row `target` (0 = the start) with ordinary undo/redo
    /// steps. A history panel click is never a separate snapshot stack.
    pub(super) fn history_jump_to(&mut self, target: usize) {
        let total = self.history.position() + self.history.redo.len();
        if target > total {
            return;
        }
        // A step first commits any pending gesture, which can cancel the
        // first undo's effect on `position()`; only two stalls in a row mean
        // the move is impossible.
        let mut guard = 0;
        let mut stalls = 0;
        while self.history.position() != target && guard < 10_000 && stalls < 2 {
            let before = self.history.position();
            // history_step synchronizes OS-drop lineage after every successful
            // restore, so each intermediate jump state advances target epochs.
            self.history_step(self.history.position() < target);
            guard += 1;
            stalls = if self.history.position() == before {
                stalls + 1
            } else {
                0
            };
        }
        if self.history.position() == target {
            self.status = format!("History: step {target} of {total}");
        }
    }

    /// View → History: every recorded step with its label. Clicking a row
    /// moves the project there with the same undo/redo the keyboard uses.
    pub(super) fn history_panel(&mut self, ctx: &egui::Context) {
        if !self.history_panel_open {
            return;
        }
        let rows = self.history.rows();
        let position = self.history.position();
        let mut open = true;
        let mut chosen = None;
        let history_response = eg_window("history")
            .open(&mut open)
            .default_size(Vec2::new(300.0, 360.0))
            .resizable(true)
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("click a step to jump there. it runs the same undo and redo as ctrl+z and ctrl+shift+z.")
                    .font(eg_mono(10.0)).color(EG_ASH));
                ui.add_space(6.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    for (index, label) in rows.iter().enumerate() {
                        let text = if index == 0 {
                            "start".to_string()
                        } else if index == position {
                            format!("{index} · {label} · now")
                        } else if index > position {
                            format!("{index} · {label} · redo")
                        } else {
                            format!("{index} · {label}")
                        };
                        if ui.selectable_label(index == position, text).clicked() && index != position {
                            chosen = Some(index);
                        }
                    }
                });
            });
        // Clicking the History window chrome or its current row clears the
        // raw pointer editor focus, but a note-owned editor keeps ownership.
        if history_response.is_some_and(|response| response.response.contains_pointer())
            && ctx.input(|input| input.pointer.any_pressed())
            && self.piano_note_owned
            && self.edit_focus == EditFocus::Clips
            && self.midi_detail_open()
        {
            self.piano_keyboard_focus = true;
        }
        if let Some(target) = chosen {
            self.history_jump_to(target);
        } else if !open {
            self.history_panel_open = false;
        }
    }
}

#[cfg(test)]
#[path = "studio_history_tests.rs"]
mod history_tests;
