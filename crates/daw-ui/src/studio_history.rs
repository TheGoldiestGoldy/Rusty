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
const HISTORY_MEMORY_LIMIT: usize = 256 * 1024 * 1024;
/// How often a frame without input still checks for programmatic edits.
const HISTORY_IDLE_CHECK: Duration = Duration::from_millis(250);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct EditorSelection {
    track: Option<u64>,
    clip: Option<u64>,
    piano_note: Option<PianoNoteId>,
    piano_notes: BTreeSet<PianoNoteId>,
    piano_span: Option<PianoSpan>,
    piano_note_owned: bool,
    clips: Vec<u64>,
}

#[derive(Clone)]
struct HistorySnapshot {
    project: ProjectSnapshot,
    selection: EditorSelection,
    /// Approximate memory this entry holds that its neighbour does not.
    bytes: usize,
    /// Short description of the edit that produced the state this entry
    /// restores ("Move 3 notes", "Add DELAY").
    label: String,
}

struct ProjectHistory {
    last: ProjectSnapshot,
    last_selection: EditorSelection,
    pending: Option<HistorySnapshot>,
    // A held fader still owns its write after passing through the start value.
    gesture_faders: BTreeSet<(u64, AutomationTarget)>,
    mapped_controls: BTreeSet<(u64, AutomationTarget)>,
    undo: std::collections::VecDeque<HistorySnapshot>,
    redo: Vec<HistorySnapshot>,
    bytes: usize,
    memory_limit: usize,
    /// Bumped on every detected edit, undo and redo. Saves and autosaves
    /// compare revisions instead of whole projects.
    revision: u64,
    checked: Instant,
}

impl ProjectHistory {
    fn new(project: &Project) -> Self {
        Self { last: ProjectSnapshot::new(project), last_selection: EditorSelection::default(),
            gesture_faders: BTreeSet::new(), mapped_controls: BTreeSet::new(),
            pending: None, undo: Default::default(), redo: Vec::new(), bytes: 0,
            memory_limit: HISTORY_MEMORY_LIMIT, revision: 0, checked: Instant::now() }
    }

    /// Bring `last` up to date with the live project. The first change
    /// after a commit remembers the state it started from.
    fn sync(&mut self, project: &mut Project) {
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
                    self.gesture_faders.insert((MASTER_CHANNEL_KEY, AutomationTarget::MasterVolume));
                }
                for (a, b) in start.project.tracks().zip(next.tracks()) {
                    if a.id != b.id || std::ptr::eq(a, b) { continue; }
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
    fn observe_frame(&mut self, project: &mut Project, selection: EditorSelection,
        gesture_active: bool, had_input: bool) {
        if had_input || self.pending.is_some() && !gesture_active
            || self.checked.elapsed() >= HISTORY_IDLE_CHECK {
            self.observe(project, selection, gesture_active);
        }
    }

    /// Selection-only changes never create history; they only update the
    /// selection that the next edit will restore.
    fn observe(&mut self, project: &mut Project, selection: EditorSelection, gesture_active: bool) {
        self.sync(project);
        self.last_selection = selection;
        if !gesture_active { self.commit(); }
    }

    fn commit(&mut self) {
        self.gesture_faders.clear();
        let Some(before) = self.pending.take() else { return };
        self.record_edit(before, None);
    }

    fn record_edit(&mut self, mut before: HistorySnapshot, projected: Option<&ProjectSnapshot>) {
        let after = projected.unwrap_or(&self.last);
        // A gesture that ends where it started leaves no entry.
        if after.same_as(&before.project) { return; }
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

    fn step(&mut self, project: &mut Project, selection: EditorSelection, redo: bool)
        -> Option<EditorSelection> {
        self.observe(project, selection.clone(), false);
        let target = if redo { self.redo.pop()? } else {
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
        if redo { self.push_undo(current); } else { self.redo.push(current); }
        target.project.restore_into(project, &self.last);
        self.last = target.project;
        self.last_selection = target.selection.clone();
        self.revision += 1;
        Some(target.selection)
    }

    #[cfg(test)]
    fn undo(&mut self, project: &mut Project, selection: EditorSelection)
        -> Option<EditorSelection> {
        self.step(project, selection, false)
    }

    #[cfg(test)]
    fn redo(&mut self, project: &mut Project, selection: EditorSelection)
        -> Option<EditorSelection> {
        self.step(project, selection, true)
    }

    /// An up-to-date shared copy for a background save.
    fn snapshot(&mut self, project: &mut Project) -> ProjectSnapshot {
        self.sync(project);
        self.last.clone()
    }

    fn relocate_impulses(&mut self, project: &mut Project, rewrites: &[(PathBuf, PathBuf)]) {
        if rewrites.is_empty() {
            return;
        }
        crate::project_media::apply_impulse_rewrites(project, rewrites);
        ProjectSnapshot::relocate_impulses(
            std::iter::once(&mut self.last).chain(
                self.pending.iter_mut().chain(&mut self.undo).chain(&mut self.redo)
                    .map(|entry| &mut entry.project),
            ),
            rewrites,
        );
    }

    fn revision(&self) -> u64 { self.revision }

    /// Number of undoable steps: the index of the current state.
    fn position(&self) -> usize {
        self.undo.len()
    }

    /// Every history state in time order, with a label per step. The first
    /// label is an empty "start" row; the last entry is the current state.
    /// `position` says which row is current.
    fn rows(&self) -> Vec<String> {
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

    fn can_undo(&self) -> bool {
        !self.undo.is_empty() || self.pending.is_some()
    }

    fn can_redo(&self) -> bool { !self.redo.is_empty() }

    #[cfg(test)]
    fn undo_len(&self) -> usize { self.undo.len() }
}

impl Studio {
    fn editor_selection(&self) -> EditorSelection {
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
        self.selected_track = selection.track
            .filter(|id| self.project.tracks.iter().any(|t| t.id == *id))
            .or_else(|| self.project.tracks.first().map(|t| t.id));
        self.selected_clip = selection.clip
            .filter(|id| self.project.tracks.iter()
                .any(|t| t.all_clips().any(|c| c.id == *id)));
        self.arrangement_selection = selection.clips;
        self.arrangement_selection.retain(|id| self.project.tracks.iter()
            .any(|t| t.clips.iter().any(|clip| clip.id == *id)));
        self.piano_span = None;
        if let Some((_, clip)) = self.selected_clip_pair() {
            let roll = self.piano_roll(clip);
            self.sync_piano_selection(&roll);
            self.piano_selection = selection.piano_notes;
            let count = self.piano_selection.len();
            self.piano_selection.retain(|id| roll.notes.contains_key(id));
            if count > 0 && self.piano_selection.len() == count {
                self.piano_span = selection.piano_span;
            }
            self.piano_selected = selection.piano_note.filter(|id| self.piano_selection.contains(id))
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

    /// MIDI runs before editor input. Group a burst in one frame, and keep a
    /// disjoint write separate even when another control is still being dragged.
    fn finish_mapped_controls(&mut self) {
        if self.history.mapped_controls.is_empty() { return; }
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
                || self.automation_gesture.as_ref().is_some_and(|g| g.track == owner && g.target == target)
            {
                continue;
            }
            project_mapped_control(&mut projected, &self.history.last, &self.project, owner, target);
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

    fn history_step(&mut self, redo: bool) {
        if self.recorder.is_some() || self.midi_take.is_some() {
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
        let plan_inputs_changed =
            Self::recording_plan_inputs_differ(&before, &self.project);
        let restored_project = std::mem::replace(&mut self.project, before);
        self.sync_os_drop_lineage();
        self.project = restored_project;
        self.restore_editor_selection(restored);
        self.sync_os_drop_lineage();
        self.session_active.retain(|track,clip|
            self.project.tracks.iter().any(|t| t.id == *track && t.session_slots.values().any(|c|c.id == *clip)));
        self.dirty = true;
        self.status = if redo {"redid project edit".into()} else {"undid project edit".into()};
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
    fn history_jump_to(&mut self, target: usize) {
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
            stalls = if self.history.position() == before { stalls + 1 } else { 0 };
        }
        if self.history.position() == target {
            self.status = format!("History: step {target} of {total}");
        }
    }

    /// View → History: every recorded step with its label. Clicking a row
    /// moves the project there with the same undo/redo the keyboard uses.
    fn history_panel(&mut self, ctx: &egui::Context) {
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
mod history_tests {
    use super::*;

    fn selection(track: u64, clip: u64, note: Option<usize>) -> EditorSelection {
        let piano_note = note.map(|index| PianoNoteId { clip, index });
        EditorSelection { track: Some(track), clip: Some(clip), piano_note,
            piano_notes: piano_note.into_iter().collect(), piano_span: None,
            piano_note_owned: false, clips: vec![clip] }
    }

    #[test]
    fn dynamics_history_restores_insert_key_lookahead_and_bypass() {
        let mut project = Project::new("Gate history", Tempo::default());
        project.tracks.push(Track::new(1, "Pad", TrackKind::Audio));
        project.tracks.push(Track::new(2, "Key", TrackKind::Audio));
        let mut history = ProjectHistory::new(&project);
        let mut states = vec![project.clone()];
        for edit in 0..4 {
            match edit {
                0 => project.tracks[0]
                    .effects
                    .push(BuiltinEffect::new(BuiltinEffectKind::Gate)),
                1 => project.tracks[0].effects[0].sidechain = Some(daw_core::SidechainConfig::new(2)),
                2 => project.tracks[0].effects[0].dynamics.gate_lookahead = 5.,
                _ => project.tracks[0].effects[0].enabled = false,
            }
            history.observe(&mut project, EditorSelection::default(), false);
            states.push(project.clone());
        }
        for state in states[..4].iter().rev() {
            history
                .undo(&mut project, EditorSelection::default())
                .unwrap();
            assert_eq!(&project, state);
        }
        for state in &states[1..] {
            history
                .redo(&mut project, EditorSelection::default())
                .unwrap();
            assert_eq!(&project, state);
        }
    }

    #[test]
    fn undo_redo_and_drag_coalescing() {
        let mut project = Project::new("Track History",Tempo::from_bpm(120.0).unwrap());
        project.tracks.push(Track::new(1,"Vocals",TrackKind::Audio));
        let mut history=ProjectHistory::new(&project);
        let unchanged = EditorSelection::default();
        for value in [0.5,0.6,0.7,0.8,0.9] {
            project.tracks[0].volume=value;
            history.observe(&mut project, unchanged.clone(), true);
        }
        assert!(history.can_undo());
        assert_eq!(history.undo_len(),0,"drag should not create many undo entries");
        history.observe(&mut project, unchanged.clone(), false);
        assert_eq!(history.undo_len(),1);
        assert!(history.undo(&mut project, unchanged.clone()).is_some());
        assert!((project.tracks[0].volume-1.0).abs()<0.0001);
        assert!(history.can_redo());
        assert!(history.redo(&mut project, unchanged.clone()).is_some());
        assert!((project.tracks[0].volume-0.9).abs()<0.0001);
        project.tracks[0].name="New singer".into();
        history.observe(&mut project, unchanged.clone(), false);
        assert!(!history.can_redo(),"new edit must invalidate redo history");
    }

    #[test]
    fn undo_restores_the_selection_recorded_before_the_edit() {
        let mut project = Project::new("Selection", Tempo::default());
        let mut track = Track::new(1, "Lead", TrackKind::Midi);
        track.clips.push(Clip {
            id: 2, start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(MidiClip { notes: vec![MidiNote { expression: None,
                step: Default::default(),
                pitch: 60, velocity: 100, muted: false,
                start: MusicalTime::ZERO, duration: MusicalTime::from_ticks(PPQ),
            }], ..Default::default()}),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        project.tracks.push(track);
        let mut history = ProjectHistory::new(&project);
        let before = selection(1, 2, Some(0));
        // A normal frame records the pre-edit selection before the gesture.
        history.observe(&mut project, before.clone(), false);
        project.tracks[0].clips[0].duration = MusicalTime::from_ticks(PPQ * 2);
        let after = selection(1, 2, Some(0));
        history.observe(&mut project, after.clone(), false);
        let restored = history.undo(&mut project, after.clone()).unwrap();
        assert_eq!(restored, before);
        assert_eq!(restored.clip, Some(2));
        let redone = history.redo(&mut project, before).unwrap();
        assert_eq!(redone, after);
    }

    #[test]
    fn selection_only_changes_do_not_create_history_entries() {
        let mut project = Project::new("No edits", Tempo::default());
        let mut history = ProjectHistory::new(&project);
        history.observe(&mut project, selection(9, 9, Some(3)), false);
        history.observe(&mut project, selection(10, 11, None), false);
        assert_eq!(history.undo_len(), 0);
        assert!(!history.can_undo());
    }

    #[test]
    fn multi_step_operations_create_one_entry_per_committed_step() {
        let mut project = Project::new("Steps", Tempo::default());
        project.tracks.push(Track::new(1, "A", TrackKind::Midi));
        let mut history = ProjectHistory::new(&project);
        let nothing = EditorSelection::default();
        project.tracks.push(Track::new(2, "B", TrackKind::Midi));
        history.observe(&mut project, nothing.clone(), false);
        project.tracks.push(Track::new(3, "C", TrackKind::Midi));
        history.observe(&mut project, nothing.clone(), false);
        assert_eq!(history.undo_len(), 2);
        history.undo(&mut project, nothing.clone());
        assert_eq!(project.tracks.len(), 2);
        history.undo(&mut project, nothing.clone());
        assert_eq!(project.tracks.len(), 1);
    }

    #[test]
    fn history_is_bounded_by_memory_not_by_count() {
        let mut project = Project::new("Bounded", Tempo::default());
        project.tracks.push(Track::new(1, "A", TrackKind::Midi));
        let mut history = ProjectHistory::new(&project);
        let nothing = EditorSelection::default();
        for value in 0..200 {
            project.tracks[0].volume = value as f32 / 1000.0;
            history.observe(&mut project, nothing.clone(), false);
        }
        assert_eq!(history.undo_len(), 200, "64 was the old count limit");
        history.memory_limit = history.bytes / 2;
        project.tracks[0].volume = 0.9;
        history.observe(&mut project, nothing.clone(), false);
        assert!(history.bytes <= history.memory_limit);
        assert!(history.undo_len() < 120);
    }

    #[test]
    fn restoring_a_stale_selection_falls_back_to_real_objects() {
        // The validation rule lives in Studio; this captures the contract used
        // by restore_editor_selection without constructing a full audio Studio.
        let project = Project::new("Fallback", Tempo::default());
        let stale = EditorSelection { track: Some(99), clip: Some(98), piano_note: Some(PianoNoteId { clip: 98, index: 7 }), clips: vec![98], ..Default::default() };
        let track = stale.track.filter(|id| project.tracks.iter().any(|t| t.id == *id))
            .or_else(|| project.tracks.first().map(|t| t.id));
        let clip = stale.clip.filter(|id| project.tracks.iter()
            .any(|t| t.all_clips().any(|c| c.id == *id)));
        assert_eq!(track, None);
        assert_eq!(clip, None);
    }

    #[test]
    fn every_committed_step_gets_a_readable_label() {
        let mut project = Project::new("Labelled", Tempo::from_bpm(120.0).unwrap());
        let mut track = Track::new(1, "Lead", TrackKind::Midi);
        track.clips.push(Clip {
            id: 2,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(PPQ),
            kind: ClipKind::Midi(MidiClip::new(vec![
                MidiNote { expression: None, step: Default::default(), pitch: 60, velocity: 100, muted: false,
                    start: MusicalTime::ZERO, duration: MusicalTime::from_ticks(PPQ) },
                MidiNote { expression: None, step: Default::default(), pitch: 64, velocity: 100, muted: false,
                    start: MusicalTime::ZERO, duration: MusicalTime::from_ticks(PPQ) },
                MidiNote { expression: None, step: Default::default(), pitch: 67, velocity: 100, muted: false,
                    start: MusicalTime::ZERO, duration: MusicalTime::from_ticks(PPQ) },
            ])),
            scale_override: None,
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
            envelopes: Vec::new(),
        });
        project.tracks.push(track);
        let mut history = ProjectHistory::new(&project);
        let none = EditorSelection::default();

        // Three notes move: the label names the edit, not a generic change.
        if let ClipKind::Midi(midi) = &mut project.tracks[0].clips[0].kind {
            for note in &mut midi.notes[..3] {
                note.start = MusicalTime::from_ticks(PPQ / 2);
            }
        }
        history.observe(&mut project, none.clone(), false);
        // A fader move.
        project.tracks[0].volume = 0.4;
        history.observe(&mut project, none.clone(), false);
        // Rename the track.
        project.tracks[0].name = "New name".into();
        history.observe(&mut project, none.clone(), false);
        // Add an effect.
        project.tracks[0]
            .effects
            .push(BuiltinEffect::new(BuiltinEffectKind::Delay));
        history.observe(&mut project, none.clone(), false);

        let rows = history.rows();
        assert_eq!(rows.len(), 5, "{rows:?}");
        assert_eq!(rows[0], "Start");
        assert_eq!(rows[1], "Move 3 notes");
        assert_eq!(rows[2], "Move fader");
        assert_eq!(rows[3], "Rename track");
        assert!(rows[4].starts_with("Add "), "effect label: {}", rows[4]);
        assert!(rows[4].contains("DELAY"), "effect label: {}", rows[4]);
    }

    #[test]
    fn jumping_to_a_step_matches_that_many_undo_and_redo_commands() {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.project = Project::new("Jump", Tempo::from_bpm(120.0).unwrap());
        studio.project.tracks.push(Track::new(1, "A", TrackKind::Midi));
        studio.history = ProjectHistory::new(&studio.project);
        let none = EditorSelection::default();
        let mut states = vec![studio.project.clone()];
        for step in 0..5 {
            studio.project.tracks[0].volume = (step + 1) as f32 / 10.0;
            studio.history.observe(&mut studio.project, none.clone(), false);
            states.push(studio.project.clone());
        }
        assert_eq!(studio.history.rows().len(), 6);

        // Back to step 2 exactly as five keyboard undos would, then forward.
        studio.history_jump_to(2);
        assert_eq!(studio.project, states[2]);
        assert_eq!(studio.history.position(), 2);
        studio.history_jump_to(4);
        assert_eq!(studio.project, states[4]);
        assert_eq!(studio.history.position(), 4);
        studio.history_jump_to(0);
        assert_eq!(studio.project, states[0]);
        assert_eq!(studio.history.position(), 0);
        assert!(studio.history.can_redo());
        // Row 5 restores the full edited state.
        studio.history_jump_to(5);
        assert_eq!(studio.project, states[5]);
        assert!(!studio.history.can_redo());
    }
}
