// SPDX-License-Identifier: GPL-3.0-or-later
// Drum step sequencer (marathon 09): an FL-style step grid over the
// selected MIDI clip's notes, shown instead of the piano roll on DRUM RACK
// tracks. It is a VIEW, not a new data type: every cell reads and writes the
// clip's notes, so PIANO shows the same notes. Probability and timing are
// playback settings on the note, with nominal positions kept on the grid.
//
// Edits change the project at once (so a paint stroke shows as it goes)
// and reach the sound through `restart_for_edit`, the path piano-roll note
// edits use, when the pointer lifts. Each completed grid paint stroke owns
// its note history boundary, even when two clicks arrive in one UI frame.

use super::*;

/// Width of the pad name column (name, half-fill ON and OFF keys, M key).
const STEP_HEADER_W: f32 = 232.0;
/// Height of the velocity strip under the rows.
const STEP_VEL_H: f32 = 54.0;
/// Gap between the last row and the velocity strip.
const STEP_VEL_GAP: f32 = 8.0;
/// Velocity of a new step and of an accented step.
const STEP_VELOCITY: u8 = 100;
const STEP_ACCENT: u8 = 127;

/// What one cell of the grid shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum StepCell {
    Empty,
    /// A note starts exactly on the step.
    On {
        velocity: u8,
        muted: bool,
        performance: daw_core::StepPerformance,
    },
    /// Only notes off the step start (recordings, swing commits). `offset`
    /// is where the first one starts, 0..1 across the cell.
    OffGrid {
        offset: f32,
    },
}

/// One edit on one cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum StepOp {
    /// Add a note at the step start unless the pad already has one in it.
    Set(u8),
    /// Delete every note of the pad starting in the step.
    Clear,
    /// Shift-click: empty adds an accent, an on-step note toggles accent,
    /// an off-grid note is deleted.
    Accent,
}

/// A press-drag on the grid: the first cell decides set or clear.
#[derive(Clone, Debug)]
pub(super) struct StepPaint {
    pub(super) clip: u64,
    track: u64,
    before: ProjectSnapshot,
    selection_before: EditorSelection,
    op: StepOp,
    visited: BTreeSet<(usize, usize)>,
    last_cell: (usize, usize),
    pub(super) changed: bool,
}

/// Grid geometry of the last drawn frame (screen space), for tests and for
/// mapping the pointer to cells.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct StepGeometry {
    pub(super) origin: Pos2,
    cell_w: f32,
    pub(super) row_h: f32,
    pub(super) rows: usize,
    pub(super) steps: usize,
    pub(super) step_ticks: i64,
    vel_top: f32,
    /// Row of each pad, for tests that point at a drum. 255 is not shown.
    #[cfg(test)]
    pub(super) row_of_pad: [u8; DRUM_PADS],
}

impl StepGeometry {
    /// The cell of a pad's step, wherever its row is.
    #[cfg(test)]
    pub(super) fn cell_center(&self, pad: usize, step: usize) -> Pos2 {
        let row = self.row_of_pad[pad];
        assert_ne!(row, u8::MAX, "pad {pad} is not shown");
        Pos2::new(
            self.origin.x + (step as f32 + 0.5) * self.cell_w,
            self.origin.y + (row as f32 + 0.5) * self.row_h,
        )
    }

    /// The cell under `pos`, if it is inside the rows.
    pub(super) fn cell_at(&self, pos: Pos2) -> Option<(usize, usize)> {
        let x = pos.x - self.origin.x;
        let y = pos.y - self.origin.y;
        if x < 0.0 || y < 0.0 || self.cell_w <= 0.0 || self.row_h <= 0.0 {
            return None;
        }
        let (row, step) = ((y / self.row_h) as usize, (x / self.cell_w) as usize);
        (row < self.rows && step < self.steps).then_some((row, step))
    }

    /// The step whose velocity bar is under `pos` in the velocity strip.
    fn vel_step_at(&self, x: f32) -> Option<usize> {
        let x = x - self.origin.x;
        let step = (x / self.cell_w.max(1.0)).floor();
        (x >= 0.0 && (step as usize) < self.steps).then_some(step as usize)
    }
}

#[derive(Debug)]
pub(super) struct StepUi {
    pub(super) duration: StepDivision,
    pub(super) lanes: StepLanes,
    /// Pad slot whose velocities the strip shows.
    pub(super) selected_pad: usize,
    /// Bars that fit the view: the 1-4 page keys.
    pub(super) page_bars: u32,
    pub(super) paint: Option<StepPaint>,
    /// Velocity strip drag: (clip, changed anything).
    pub(super) vel_drag: Option<(u64, bool)>,
    pub(super) vel_before: Option<(u64, ProjectSnapshot, EditorSelection)>,
    /// Pad row held for audition, as (graph node, note).
    pub(super) audition: Option<(u32, u8)>,
    pub(super) performance_cell: Option<(u64, u8, i64)>,
    pub(super) performance_draft: Option<daw_core::StepPerformance>,
    pub(super) geometry: StepGeometry,
    /// Current tab choice for the selected clip, independent of its saved preference.
    pub(super) editor_choice: Option<(u64, bool)>,
}

impl Default for StepUi {
    fn default() -> Self {
        Self {
            duration: StepDivision::default(),
            lanes: StepLanes::default(),
            selected_pad: 0,
            page_bars: 2,
            paint: None,
            vel_drag: None,
            vel_before: None,
            audition: None,
            performance_cell: None,
            performance_draft: None,
            geometry: StepGeometry::default(),
            editor_choice: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum StepDivision {
    Quarter,
    Eighth,
    #[default]
    Sixteenth,
    ThirtySecond,
}

impl StepDivision {
    pub(super) const FILE: &str = "drum-step-grid";
    pub(super) const ALL: [Self; 4] = [
        Self::Quarter,
        Self::Eighth,
        Self::Sixteenth,
        Self::ThirtySecond,
    ];

    fn edit_division(self) -> EditDivision {
        match self {
            Self::Quarter => EditDivision::Quarter,
            Self::Eighth => EditDivision::Eighth,
            Self::Sixteenth => EditDivision::Sixteenth,
            Self::ThirtySecond => EditDivision::ThirtySecond,
        }
    }

    fn from_legacy_arrange_grid(grid: ArrangeGrid) -> Self {
        match grid {
            ArrangeGrid::Quarter => Self::Quarter,
            ArrangeGrid::Eighth => Self::Eighth,
            ArrangeGrid::ThirtySecond => Self::ThirtySecond,
            _ => Self::Sixteenth,
        }
    }

    pub(super) fn ticks(self) -> i64 {
        self.edit_division().ticks()
    }

    pub(super) fn label(self) -> &'static str {
        self.edit_division().label()
    }

    pub(super) fn load(settings: &AppSettings, legacy: ArrangeGrid) -> (Self, Result<(), String>) {
        if let Some(text) = read_pref(settings.config_dir.as_deref(), Self::FILE) {
            let division = EditDivision::parse(text.trim());
            let step = Self::ALL
                .into_iter()
                .find(|step| Some(step.edit_division()) == division)
                .unwrap_or_default();
            (step, Ok(()))
        } else {
            let step = Self::from_legacy_arrange_grid(legacy);
            (step, step.save(settings))
        }
    }

    pub(super) fn save(self, settings: &AppSettings) -> Result<(), String> {
        settings.save(Self::FILE, self.label())
    }
}

/// Compound meters count dotted beats, so 6/8 is two groups of three eighths.
fn step_group_ticks(meter: TimeSignature) -> i64 {
    let beat = 4 * PPQ / i64::from(meter.denominator);
    if meter.denominator >= 8 && meter.numerator >= 6 && meter.numerator.is_multiple_of(3) {
        3 * beat
    } else {
        beat
    }
}

/// STEP cycles bar colours independently of the song's track palette.
pub(super) fn step_bar_color(clip_bar: u64) -> Color32 {
    const PALETTE: [Color32; 6] = [
        EG_EMBER,
        EG_COBALT,
        Color32::from_rgb(95, 211, 165),
        EG_AMBER,
        Color32::from_rgb(171, 130, 238),
        Color32::from_rgb(232, 105, 141),
    ];
    PALETTE[(clip_bar % PALETTE.len() as u64) as usize]
}

/// A rotary pad level with the STEP keyboard and wheel contract.
/// Double-click returns to `reset`, the drum's place in the kit's mix.
fn step_pad_gain_knob(
    ui: &mut egui::Ui,
    voice: &str,
    gain: &mut f32,
    reset: impl FnOnce() -> f32,
    diameter: f32,
) {
    let (_, mut response) =
        ui.allocate_exact_size(Vec2::splat(diameter + 6.0), Sense::click_and_drag());
    let mut next = *gain;
    if response.clicked() || response.drag_started() {
        focus_by_click(ui.ctx(), response.id);
    }
    if response.double_clicked() {
        next = reset();
    } else if response.dragged() {
        next -= response.drag_delta().y
            * if ui.input(|input| input.modifiers.shift) {
                0.001
            } else {
                0.006
            };
    }
    if response.has_focus() {
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            )
        });
        let before = next;
        ui.input_mut(|input| {
            input.events.retain(|event| {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                else {
                    return true;
                };
                if modifiers.command || modifiers.ctrl {
                    return true;
                }
                let arrow = if modifiers.shift { 0.01 } else { 0.05 };
                match key {
                    egui::Key::ArrowUp | egui::Key::ArrowRight => next += arrow,
                    egui::Key::ArrowDown | egui::Key::ArrowLeft => next -= arrow,
                    egui::Key::PageUp => next += 0.10,
                    egui::Key::PageDown => next -= 0.10,
                    egui::Key::Home => next = 0.0,
                    egui::Key::End => next = 1.0,
                    _ => return true,
                }
                false
            });
        });
        if next != before {
            focus_by_keys(ui.ctx());
        }
    }
    next = eg_wheel_nudge_by(ui, &response, next, 0.02, 0.01);
    if next != *gain {
        *gain = next.clamp(0.0, 2.0);
        response.mark_changed();
    }
    let label = format!("{voice} volume {:.0}%", *gain * 100.0);
    response.widget_info(|| egui::WidgetInfo::slider(true, f64::from(*gain) * 100.0, &label));
    eg_paint_knob(ui, &response, *gain * 0.5, diameter, false, EG_EMBER, false);
    response.on_hover_text(label);
}

/// Whether `note` is a `pitch` note starting inside `[start, start + len)`
/// and inside the clip.
fn note_in_step(note: &MidiNote, pitch: u8, start: i64, len: i64, clip_ticks: i64) -> bool {
    let at = note.start.ticks();
    note.pitch == pitch && at >= start && at < start + len && at < clip_ticks
}

fn step_cell(notes: &[MidiNote], pitch: u8, start: i64, len: i64, clip_ticks: i64) -> StepCell {
    let mut first_off: Option<i64> = None;
    for note in notes
        .iter()
        .filter(|n| note_in_step(n, pitch, start, len, clip_ticks))
    {
        if note.start.ticks() == start {
            return StepCell::On {
                velocity: note.velocity,
                muted: note.muted,
                performance: note.step,
            };
        }
        first_off = Some(first_off.map_or(note.start.ticks(), |t| t.min(note.start.ticks())));
    }
    match first_off {
        Some(at) => StepCell::OffGrid {
            offset: (at - start) as f32 / len.max(1) as f32,
        },
        None => StepCell::Empty,
    }
}

/// Apply `op` to one cell. Returns whether the notes changed. Notes outside
/// the cell are never touched (an off-grid note is deleted, never moved).
fn apply_step_op(
    notes: &mut Vec<MidiNote>,
    pitch: u8,
    start: i64,
    len: i64,
    clip_ticks: i64,
    op: StepOp,
) -> bool {
    if start < 0 || start >= clip_ticks || len <= 0 {
        return false;
    }
    let cell = step_cell(notes, pitch, start, len, clip_ticks);
    let add = |notes: &mut Vec<MidiNote>, velocity: u8| {
        notes.push(MidiNote {
            expression: None,
            step: Default::default(),
            pitch,
            start: MusicalTime::from_ticks(start),
            duration: MusicalTime::from_ticks(len),
            velocity,
            muted: false,
        });
        true
    };
    let clear = |notes: &mut Vec<MidiNote>| {
        let before = notes.len();
        notes.retain(|n| !note_in_step(n, pitch, start, len, clip_ticks));
        notes.len() != before
    };
    match (op, cell) {
        (StepOp::Set(velocity), StepCell::Empty) => add(notes, velocity),
        (StepOp::Set(_), _) => false,
        (StepOp::Clear, _) => clear(notes),
        (StepOp::Accent, StepCell::Empty) => add(notes, STEP_ACCENT),
        (StepOp::Accent, StepCell::OffGrid { .. }) => clear(notes),
        (StepOp::Accent, StepCell::On { velocity, .. }) => {
            let next = if velocity == STEP_ACCENT {
                STEP_VELOCITY
            } else {
                STEP_ACCENT
            };
            for note in notes
                .iter_mut()
                .filter(|n| n.pitch == pitch && n.start.ticks() == start)
            {
                note.velocity = next;
            }
            true
        }
    }
}

/// Half fill: whether `pitch` is exactly every other step of the clip, the
/// even steps (`odd == false`: steps 1, 3, 5...) or the odd ones (steps 2, 4,
/// 6...), each as one on-grid hit and nothing else.
fn half_fill_matches(
    notes: &[MidiNote],
    pitch: u8,
    step_ticks: i64,
    clip_ticks: i64,
    odd: bool,
) -> bool {
    if step_ticks <= 0 || clip_ticks <= 0 {
        return false;
    }
    let steps = ((clip_ticks - 1) / step_ticks + 1) as usize;
    // One pass over the notes: count hits per step; any off-grid or doubled
    // hit inside the clip means the pad is not a clean half fill.
    let mut hits = vec![0u8; steps];
    for note in notes
        .iter()
        .filter(|n| n.pitch == pitch && n.start.ticks() < clip_ticks)
    {
        let tick = note.start.ticks();
        if tick < 0 || tick % step_ticks != 0 {
            return false;
        }
        let slot = &mut hits[(tick / step_ticks) as usize];
        *slot = slot.saturating_add(1);
    }
    hits.iter()
        .enumerate()
        .all(|(step, &count)| count == u8::from((step % 2 == 1) == odd))
}

/// Half fill: replace the pad's notes in the clip with every other step
/// (one hit of `velocity` per lit step). Pressing the same fill again
/// clears the pad. Returns whether the notes changed.
fn apply_half_fill(
    notes: &mut Vec<MidiNote>,
    pitch: u8,
    step_ticks: i64,
    clip_ticks: i64,
    odd: bool,
    velocity: u8,
) -> bool {
    if step_ticks <= 0 || clip_ticks <= 0 {
        return false;
    }
    let clear = half_fill_matches(notes, pitch, step_ticks, clip_ticks, odd);
    let before = notes.clone();
    notes.retain(|n| n.pitch != pitch || n.start.ticks() >= clip_ticks);
    if !clear {
        let steps = (clip_ticks - 1) / step_ticks + 1;
        for step in (0..steps).filter(|step| (step % 2 == 1) == odd) {
            notes.push(MidiNote {
                expression: None,
                pitch,
                start: MusicalTime::from_ticks(step * step_ticks),
                duration: MusicalTime::from_ticks(step_ticks),
                velocity,
                muted: false,
                step: Default::default(),
            });
        }
    }
    *notes != before
}

/// A repeat replaces one plain on-grid hit with ordinary MIDI notes.
fn repeatable_step(
    notes: &[MidiNote],
    pitch: u8,
    tick: i64,
    step_ticks: i64,
    clip_ticks: i64,
) -> Option<usize> {
    let start = tick - tick.rem_euclid(step_ticks);
    let mut hits = notes
        .iter()
        .enumerate()
        .filter(|(_, note)| note_in_step(note, pitch, start, step_ticks, clip_ticks));
    let (index, note) = hits.next()?;
    (tick == start
        && note.start.ticks() == start
        && note.step == Default::default()
        && !note.muted
        && hits.next().is_none())
    .then_some(index)
}

/// Set the velocity of every `pitch` note starting in the step.
fn set_step_velocity(
    notes: &mut [MidiNote],
    pitch: u8,
    start: i64,
    len: i64,
    clip_ticks: i64,
    velocity: u8,
) -> bool {
    let mut changed = false;
    for note in notes
        .iter_mut()
        .filter(|n| note_in_step(n, pitch, start, len, clip_ticks))
    {
        if note.velocity != velocity {
            note.velocity = velocity;
            changed = true;
        }
    }
    changed
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DrumEntry {
    ChooseClip,
    Multiple,
    Frozen(u64),
    Captured,
    Ready { track: u64, clip: u64 },
}

impl Studio {
    /// The DRUM RACK track holding `clip_id`, if the clip is on one.
    fn drum_track_of_clip(&self, clip_id: u64) -> Option<u64> {
        let track = self
            .project
            .tracks
            .iter()
            .find(|track| track.all_clips().any(|clip| clip.id == clip_id))?;
        (self.native_kind(track.id) == Some(NativeKind::DrumRack)).then_some(track.id)
    }

    /// Whether the clip opens in STEPS: its saved choice, else STEPS on a
    /// DRUM RACK track.
    fn clip_shows_steps(&self, clip: &Clip) -> bool {
        let ClipKind::Midi(midi) = &clip.kind else {
            return false;
        };
        self.drum_track_of_clip(clip.id).is_some() && midi.step_view.unwrap_or(true)
    }

    pub(super) fn set_clip_step_view(&mut self, clip_id: u64, steps: bool) {
        if let Some(clip) = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|track| track.all_clips_mut())
            .find(|clip| clip.id == clip_id)
            && let ClipKind::Midi(midi) = &mut clip.kind
            && midi.step_view != Some(steps)
        {
            midi.step_view = Some(steps);
            self.dirty = true;
        }
    }

    pub(super) fn drum_entry(&self) -> DrumEntry {
        if self.view == View::Arrangement && self.selected_arrangement_clips().take(2).count() > 1 {
            return DrumEntry::Multiple;
        }
        let Some((track, clip)) = self.selected_clip_pair() else {
            return DrumEntry::ChooseClip;
        };
        if !matches!(clip.kind, ClipKind::Midi(_))
            || self.native_kind(track.id) != Some(NativeKind::DrumRack)
        {
            return DrumEntry::ChooseClip;
        }
        if self.view == View::Arrangement && track.frozen.is_some() {
            return DrumEntry::Frozen(track.id);
        }
        if self.piano_selection_has_captured() {
            return DrumEntry::Captured;
        }
        DrumEntry::Ready {
            track: track.id,
            clip: clip.id,
        }
    }

    pub(super) fn clip_detail_shows_steps(&self) -> bool {
        !(self.view == View::Session && self.show_clip_envelopes)
            && matches!(self.drum_entry(), DrumEntry::Ready { .. })
            && self.selected_clip_pair().is_some_and(|(_, clip)| {
                self.step_ui
                    .editor_choice
                    .filter(|(id, _)| *id == clip.id)
                    .map_or_else(|| self.clip_shows_steps(clip), |(_, steps)| steps)
            })
    }

    pub(super) fn drum_sequencer(&mut self, ui: &mut egui::Ui) {
        let entry = self.drum_entry();
        if let DrumEntry::Ready { track, .. } = entry
            && let Some((_, clip)) = self.selected_clip_pair()
        {
            self.step_editor(ui, track, &clip.clone());
            return;
        }
        ui.vertical_centered(|ui| {
            match entry {
                DrumEntry::Frozen(track) => {
                    ui.heading("drum track frozen");
                    ui.label("unfreeze the track in arrangement to edit this clip.");
                    if ui.button("show track").clicked() {
                        self.open_channel(track);
                    }
                }
                DrumEntry::Captured => {
                    ui.heading("recorded session clip");
                    ui.label("choose an editable drum clip to use the sequencer.");
                }
                DrumEntry::Multiple | DrumEntry::ChooseClip => {
                    if entry == DrumEntry::Multiple {
                        ui.heading("choose one drum clip");
                        ui.label("select one clip to edit its steps.");
                    } else {
                        ui.heading("open a drum clip");
                    }
                    if !self.drum_clip_picker(ui, entry == DrumEntry::Multiple) && entry == DrumEntry::ChooseClip {
                        if self.view == View::Session {
                            ui.label("load drum rack on a MIDI track, then add a MIDI clip to an empty slot.");
                        } else {
                            ui.label("drag drum rack from the library to empty track space, then select its MIDI clip.");
                        }
                    }
                }
                DrumEntry::Ready { .. } => {}
            }
        });
    }

    fn drum_clip_picker(&mut self, ui: &mut egui::Ui, selected_only: bool) -> bool {
        let meter = daw_core::meter::MeterTimeline::new(
            self.project.time_signature,
            &self.project.meter_changes,
        );
        let mut choices = Vec::new();
        let mut add = |track: &Track, clip: &Clip, scene: Option<(usize, u64)>| {
            if !matches!(clip.kind, ClipKind::Midi(_))
                || clip.session_capture.is_some()
                || selected_only && !self.arrangement_clip_selected(clip.id)
            {
                return;
            }
            let placement = scene.map_or_else(
                || {
                    let tick = clip.start.ticks();
                    let (bar, start, signature) = meter.bar_at_tick(tick);
                    let beat = 4 * PPQ / i64::from(signature.denominator);
                    let offset = tick - start;
                    format!("bar {}.{}.{:03}", bar + 1, offset / beat + 1, offset % beat)
                },
                |(index, _)| format!("scene {}", index + 1),
            );
            choices.push((
                track.id,
                clip.id,
                scene.map(|(_, id)| id),
                format!("{} · {placement}", track.name),
            ));
        };
        for track in &self.project.tracks {
            if self.native_kind(track.id) != Some(NativeKind::DrumRack) {
                continue;
            }
            if self.view == View::Arrangement {
                for clip in &track.clips {
                    add(track, clip, None);
                }
            } else if let Some(session) = &self.project.session {
                for (index, &scene) in session.scenes.iter().enumerate() {
                    if let Some(clip) = track.session_slots.get(&scene) {
                        add(track, clip, Some((index, scene)));
                    }
                }
            }
        }
        if choices.is_empty() {
            return false;
        }
        let mut chosen = None;
        let width = ui.available_width().min(224.0);
        ui.allocate_ui_with_layout(
            Vec2::new(width, 26.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                egui::ComboBox::from_id_salt("drum_clip_picker")
                    .width(width)
                    .selected_text("choose a drum clip")
                    .show_ui(ui, |ui| {
                        eg_menu_body(ui);
                        for (track, clip, scene, label) in choices {
                            if ui.selectable_label(false, label).clicked() {
                                chosen = Some((track, clip, scene));
                                ui.close();
                            }
                        }
                    });
            },
        );
        if let Some((track, clip, scene)) = chosen {
            if let Some(scene) = scene {
                self.selected_track = Some(track);
                self.selected_clip = Some(clip);
                self.session_slot = Some((track, scene));
                self.piano_selected = None;
            } else {
                self.select_arrangement_clip(track, clip, false, false);
            }
            self.select_detail_tab(Detail::DrumSequencer, false);
        }
        true
    }

    /// Reject changes to the clip owned by an active MIDI overdub take.
    fn step_overdub_blocks_edit(&mut self, clip_id: u64) -> bool {
        let blocked = self.midi_take.as_ref().is_some_and(|take| {
            take.overdub_clip == Some(clip_id)
                || self.session_record_target.is_some_and(|target| {
                    target.track == take.track_id && target.overdub == Some(clip_id)
                })
        });
        if blocked {
            self.error =
                Some("can't edit steps while overdubbing this clip. stop recording first.".into());
            return true;
        }
        if self.history.structural_blocked {
            self.error = Some("finish the current edit before changing steps.".into());
            return true;
        }
        if self.piano_lanes.preview_refused {
            self.error = Some("retry or cancel the waiting note edit first.".into());
            return true;
        }
        false
    }

    fn step_history_has_capacity(&mut self, track_id: u64, new_notes: usize) -> bool {
        if !self.history.pending_piano_history() {
            return true;
        }
        let Some(track) = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
        else {
            return false;
        };
        let estimated = daw_core::snapshot::track_bytes(track)
            .saturating_mul(2)
            .saturating_add(new_notes.saturating_mul(std::mem::size_of::<MidiNote>()))
            .saturating_add(512);
        if self.history.note_stroke_fits(estimated) {
            true
        } else {
            self.error = Some("finish the current edit before adding more note history.".into());
            false
        }
    }

    /// Run one STEP edit as its own undo step, after any conflicting note
    /// gesture. `new_notes` bounds how many notes the edit can add.
    fn recorded_step_edit(
        &mut self,
        clip_id: u64,
        new_notes: usize,
        edit: impl FnOnce(&mut Self) -> bool,
    ) -> bool {
        let Some(track_id) = self
            .project
            .tracks
            .iter()
            .find(|track| track.all_clips().any(|clip| clip.id == clip_id))
            .map(|track| track.id)
        else {
            return false;
        };
        if self.step_overdub_blocks_edit(clip_id)
            || !self.finish_conflicting_note_gestures(clip_id)
            || !self.step_history_has_capacity(track_id, new_notes)
        {
            return false;
        }
        let selection_before = self.editor_selection();
        self.history
            .observe(&mut self.project, selection_before.clone(), true);
        let before = self.history.last.clone();
        if !edit(self) {
            return false;
        }
        let selection = self.editor_selection();
        self.history.finish_step_note_stroke(
            &mut self.project,
            track_id,
            clip_id,
            &before,
            selection_before,
            selection,
        );
        true
    }

    /// Apply one cell edit to the live project. Deleting notes shifts note
    /// indices, so the piano-roll selection is cleared.
    fn step_edit(&mut self, clip_id: u64, pitch: u8, start: i64, len: i64, op: StepOp) -> bool {
        if self.step_overdub_blocks_edit(clip_id) {
            return false;
        }
        let Some(target) = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|track| track.all_clips_mut())
            .find(|c| c.id == clip_id)
        else {
            return false;
        };
        let clip_ticks = target.duration.ticks();
        let ClipKind::Midi(midi) = &mut target.kind else {
            return false;
        };
        let changed = apply_step_op(&mut midi.notes, pitch, start, len, clip_ticks, op);
        if changed {
            self.piano_selected = None;
            self.piano_selection.clear();
            self.dirty = true;
        }
        changed
    }

    fn step_half_fill(&mut self, clip_id: u64, pitch: u8, step_ticks: i64, odd: bool) -> bool {
        if self.step_overdub_blocks_edit(clip_id) {
            return false;
        }
        let Some(target) = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|track| track.all_clips_mut())
            .find(|c| c.id == clip_id)
        else {
            return false;
        };
        let clip_ticks = target.duration.ticks();
        let ClipKind::Midi(midi) = &mut target.kind else {
            return false;
        };
        let changed = apply_half_fill(
            &mut midi.notes,
            pitch,
            step_ticks,
            clip_ticks,
            odd,
            STEP_VELOCITY,
        );
        if changed {
            self.piano_selected = None;
            self.piano_selection.clear();
            self.dirty = true;
        }
        changed
    }

    fn step_set_velocity(
        &mut self,
        clip_id: u64,
        pitch: u8,
        start: i64,
        len: i64,
        velocity: u8,
    ) -> bool {
        if self.step_overdub_blocks_edit(clip_id) {
            return false;
        }
        let Some(target) = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|track| track.all_clips_mut())
            .find(|c| c.id == clip_id)
        else {
            return false;
        };
        let clip_ticks = target.duration.ticks();
        let ClipKind::Midi(midi) = &mut target.kind else {
            return false;
        };
        let changed = set_step_velocity(&mut midi.notes, pitch, start, len, clip_ticks, velocity);
        if changed {
            self.dirty = true;
        }
        changed
    }

    fn set_step_performance(
        &mut self,
        clip_id: u64,
        pitch: u8,
        tick: i64,
        performance: daw_core::StepPerformance,
    ) {
        if self.step_overdub_blocks_edit(clip_id) {
            return;
        }
        let Some(clip) = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|track| track.all_clips_mut())
            .find(|clip| clip.id == clip_id)
        else {
            return;
        };
        let ClipKind::Midi(midi) = &mut clip.kind else {
            return;
        };
        if let Some(note) = midi
            .notes
            .iter_mut()
            .find(|note| note.pitch == pitch && note.start.ticks() == tick)
            && note.step != performance
        {
            note.step = performance;
            self.dirty = true;
            self.restart_for_edit();
        }
    }

    fn repeat_step_hit(
        &mut self,
        clip_id: u64,
        pitch: u8,
        tick: i64,
        step_ticks: i64,
        count: i64,
    ) -> bool {
        if self.step_overdub_blocks_edit(clip_id) {
            return false;
        }
        let Some(clip) = self
            .project
            .tracks
            .iter_mut()
            .flat_map(|track| track.all_clips_mut())
            .find(|clip| clip.id == clip_id)
        else {
            return false;
        };
        let clip_ticks = clip.duration.ticks();
        let ClipKind::Midi(midi) = &mut clip.kind else {
            return false;
        };
        let Some(index) = repeatable_step(&midi.notes, pitch, tick, step_ticks, clip_ticks) else {
            return false;
        };
        let span = step_ticks.min(clip_ticks - tick);
        if !(2..=4).contains(&count) || span < count {
            return false;
        }
        let note = midi.notes[index].clone();
        midi.notes.splice(
            index..=index,
            (0..count).map(|part| {
                let from = span * part / count;
                let to = span * (part + 1) / count;
                let duration = note.duration.ticks().clamp(1, to - from);
                let expression = note
                    .expression
                    .as_ref()
                    .map(|expression| expression.cropped(from, from.saturating_add(duration)));
                MidiNote {
                    start: MusicalTime::from_ticks(tick + from),
                    duration: MusicalTime::from_ticks(duration),
                    expression,
                    ..note.clone()
                }
            }),
        );
        self.piano_selected = None;
        self.piano_selection.clear();
        self.dirty = true;
        self.restart_for_edit();
        true
    }

    fn step_performance_menu(
        &mut self,
        ui: &mut egui::Ui,
        clip: u64,
        notes: &[MidiNote],
        step_ticks: i64,
    ) {
        let Some((id, pitch, tick)) = self.step_ui.performance_cell.filter(|cell| cell.0 == clip)
        else {
            eg_menu_note(ui, "add a hit before editing its probability or timing.");
            return;
        };
        let Some(note) = notes
            .iter()
            .find(|note| note.pitch == pitch && note.start.ticks() == tick)
        else {
            return;
        };
        let clip_ticks = self
            .project
            .tracks
            .iter()
            .flat_map(|track| track.all_clips())
            .find(|candidate| candidate.id == id)
            .map_or(0, |clip| clip.duration.ticks());
        if repeatable_step(notes, pitch, tick, step_ticks, clip_ticks).is_some() {
            let mut repeat = None;
            eg_menu_fields(ui, |ui| {
                ui.label("repeat");
                for count in 2..=4 {
                    if ui
                        .add_enabled(
                            clip_ticks - tick >= count,
                            EgMenuItem::new(format!("{count}×")).framed(),
                        )
                        .clicked()
                    {
                        repeat = Some(count);
                    }
                }
            });
            if let Some(count) = repeat {
                self.recorded_step_edit(id, count as usize, |studio| {
                    studio.repeat_step_hit(id, pitch, tick, step_ticks, count)
                });
                self.step_ui.performance_draft = None;
                ui.close();
                return;
            }
        }
        let mut performance = self.step_ui.performance_draft.unwrap_or(note.step);
        let mut percent = f64::from(performance.offset_ticks) * 100.0 / step_ticks as f64;
        eg_menu_fields(ui, |ui| {
            ui.add(
                egui::DragValue::new(&mut performance.probability)
                    .range(0..=100)
                    .prefix("probability ")
                    .suffix(" %"),
            );
        });
        let timing = eg_menu_fields(ui, |ui| {
            ui.add(
                egui::DragValue::new(&mut percent)
                    .range(-49.0..=49.0)
                    .clamp_existing_to_range(false)
                    .speed(1.0)
                    .fixed_decimals(0)
                    .prefix("timing ")
                    .suffix(" % of step"),
            )
        });
        if timing.changed() {
            performance.offset_ticks = (percent * step_ticks as f64 / 100.0).round() as i16;
        }
        let apply = ui.add(EgMenuItem::new("apply")).clicked();
        let reset = ui.add(EgMenuItem::new("reset")).clicked();
        if apply || reset {
            let performance = if reset {
                Default::default()
            } else {
                performance
            };
            self.recorded_step_edit(id, 0, |studio| {
                studio.set_step_performance(id, pitch, tick, performance);
                true
            });
            self.step_ui.performance_draft = None;
            ui.close();
        } else {
            self.step_ui.performance_draft = Some(performance);
        }
    }

    /// The clip-relative tick the transport is playing in `clip`, from the
    /// same sources the piano roll and the Session slots use.
    pub(super) fn step_playhead_tick(&self, clip: &Clip) -> Option<i64> {
        if !self.playing {
            return None;
        }
        let clip_ticks = clip.duration.ticks();
        if self.playback_view == View::Session {
            let meter = self.session_meters.get(&clip.id)?;
            if !meter.state().0 {
                return None;
            }
            let tick = (meter.progress(self.playhead_frame) as f64 * clip_ticks as f64) as i64;
            return Some(tick.clamp(0, clip_ticks.saturating_sub(1)));
        }
        let tick = self.playback_tick_at(self.playhead_frame) - clip.start.ticks();
        (0..clip_ticks).contains(&tick).then_some(tick)
    }

    fn set_step_division(&mut self, duration: StepDivision) {
        self.step_ui.duration = duration;
        if let Err(error) = duration.save(&self.settings) {
            self.error = Some(format!("could not remember step size: {error}"));
        }
    }

    fn save_step_drum_count(&mut self) {
        if let Err(error) = self.step_ui.lanes.count.save(&self.settings) {
            self.error = Some(format!("could not remember the drum count: {error}"));
        }
    }

    fn step_meter_timeline(
        &self,
        track_id: u64,
        clip: &Clip,
    ) -> (daw_core::meter::MeterTimeline, i64, f64) {
        use daw_core::meter::MeterTimeline;
        let scene = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| {
                track
                    .session_slots
                    .iter()
                    .find(|(_, slot)| slot.id == clip.id)
            })
            .map(|(&scene, _)| scene);
        let origin = if scene.is_some() {
            0
        } else {
            clip.start.ticks()
        };
        let tempo = self
            .project
            .tempo_map
            .bpm_at(MusicalTime::from_ticks(origin))
            .unwrap_or(120.0);
        let initial_meter = self.project.time_signature;
        let changes = &self.project.meter_changes;
        if let Some(scene) = scene {
            let setting = self
                .project
                .session
                .as_ref()
                .and_then(|session| session.scene_setting(scene));
            let meter = setting
                .and_then(|setting| setting.time_signature)
                .unwrap_or_else(|| daw_core::meter::meter_at(changes, initial_meter, 0));
            let tempo = setting
                .and_then(|setting| setting.tempo)
                .map_or(tempo, |tempo| tempo.bpm());
            (MeterTimeline::new(meter, &[]), origin, tempo)
        } else {
            (MeterTimeline::new(initial_meter, changes), origin, tempo)
        }
    }

    /// The step grid for a MIDI clip on a DRUM RACK track.
    fn step_editor(&mut self, ui: &mut egui::Ui, track_id: u64, clip: &Clip) {
        let ClipKind::Midi(midi) = &clip.kind else {
            return;
        };
        let notes = midi.notes.clone();
        let clip_ticks = clip.duration.ticks().max(1);
        let fallback = DrumRackState::default();
        let rack = self
            .project
            .tracks
            .iter()
            .find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.drum_rack.clone())
            .unwrap_or(fallback);
        let editing = self.step_ui.paint.is_some()
            || self.step_ui.vel_drag.is_some()
            || self.step_ui.audition.is_some();
        let mut bank = self.drum_ui.bank;
        let (meters, origin, bpm) = self.step_meter_timeline(track_id, clip);
        let (first_bar, first_bar_start, meter) = meters.bar_at_tick(origin);
        let mut duration = self.step_ui.duration;
        let mut kit_choice = None;
        let mut bank_picked = false;
        let mut count_picked = false;
        let mut mute_pad: Option<usize> = None;
        let mut half_fill: Option<(usize, bool)> = None;
        let mut pad_gain_change = None;

        // ---- toolbar
        ui.horizontal_wrapped(|ui| {
            eg_heading(ui, "STEP SEQUENCER", eg_display(13.0), EG_PHOSPHOR);
            ui.add_enabled_ui(!editing, |ui| {
                let pads = editable_bank(&rack, bank);
                let free = !self.audio_take_active();
                kit_choice = ui.add_enabled_ui(free, |ui| drum_kit_picker(ui, ("step-kit", track_id),
                    &rack, bank, &pads, self.factory.library.as_deref())).inner;
                bank_picked = drum_bank_picker(ui, ("step-bank", track_id), &mut bank);
                count_picked = self.step_ui.lanes.picker(ui);
            });
            ui.add_space(EG_GRID);
            ui.add_enabled_ui(!editing, |ui| {
                egui::ComboBox::from_label("STEP")
                    .selected_text(duration.label())
                    .show_ui(ui, |ui| { eg_menu_body(ui);
                        for step in StepDivision::ALL {
                            ui.selectable_value(&mut duration, step, step.label());
                        }
                    })
                    .response
                    .help("STEP SIZE", "choose the length of one drum step.");
            });
            ui.add_space(EG_GRID);
            ui.label(egui::RichText::new("VIEW").font(eg_mono(9.0)).color(EG_ASH));
            for bars in 1..=4_u32 {
                if eg_key(ui, ("step-page", bars), Vec2::new(22.0, 22.0), &bars.to_string(),
                    self.step_ui.page_bars == bars, EgKeyStyle::Toggle)
                    .help("BARS IN VIEW", format!("fit {bars} bar{} across the view. scroll sideways for the rest of the clip.",
                        if bars == 1 { "" } else { "s" })).clicked() {
                    self.step_ui.page_bars = bars;
                }
            }
            ui.label(egui::RichText::new("BARS").font(eg_mono(9.0)).color(EG_ASH));
            ui.add_space(EG_GRID);
            self.clip_groove_section(ui, clip);
        });
        ui.horizontal(|ui| {
            let count = notes.iter().filter(|n| visible_note_span(n, clip_ticks).is_some()).count();
            ui.label(egui::RichText::new(format!("{count:02} NOTES")).font(eg_mono(8.5)).color(EG_ASH))
                .help("NOTES", "number of notes in this clip.");
            ui.label(egui::RichText::new(format!("{bpm:.1} bpm · {}/{}", meter.numerator, meter.denominator))
                .font(eg_mono(8.5)).color(EG_ASH))
                .help("CLIP TEMPO AND METER", "tempo and meter at the start of this clip.");
            ui.label(egui::RichText::new("CLICK TO TOGGLE · DRAG TO PAINT · SHIFT-CLICK ACCENTS · CLICK A PAD NAME TO HEAR IT · DRAG THE VELOCITY BARS")
                .font(eg_mono(8.5)).color(EG_SMOKE));
        });

        self.drum_ui.bank = bank;
        if bank_picked {
            self.note_pad_selection_navigation();
        }
        if count_picked {
            self.save_step_drum_count();
        }
        if let Some(choice) = kit_choice {
            self.load_drum_kit(track_id, bank, &choice);
        }
        let bank_pads = editable_bank(&rack, bank);
        let lanes = self
            .step_ui
            .lanes
            .update(clip.id, bank, &bank_pads, &notes, editing)
            .to_vec();
        // One entry per row, top to bottom. `lanes` gives the row's pad slot.
        let pads: Vec<(u8, String, bool)> = lanes
            .iter()
            .map(|&slot| {
                let pad = &bank_pads[slot];
                (pad.note, pad_display_name(pad, slot), pad.muted)
            })
            .collect();
        let rows = pads.len();
        if rows == 0 {
            return;
        }

        if duration != self.step_ui.duration {
            self.set_step_division(duration);
        }
        let step_ticks = self.step_ui.duration.ticks();
        let steps = ((clip_ticks - 1) / step_ticks + 1) as usize;

        // ---- sizes
        let grid_h =
            (ui.available_height() - STEP_VEL_H - STEP_VEL_GAP - 14.0).max(rows as f32 * 22.0);
        let row_h = (grid_h / rows as f32).clamp(22.0, 32.0);
        let view_w = (ui.available_width() - STEP_HEADER_W).max(120.0);
        let page_end = meters
            .start_tick(first_bar + u64::from(self.step_ui.page_bars))
            .unwrap_or(i64::MAX);
        let page_steps = ((page_end - first_bar_start) / step_ticks).max(1) as f32;
        let cell_w = (view_w / page_steps).floor().max(8.0);
        let canvas_h = rows as f32 * row_h + STEP_VEL_GAP + STEP_VEL_H;
        let playhead = self
            .step_playhead_tick(clip)
            .map(|tick| (tick / step_ticks) as usize);
        let selected_row = lanes
            .iter()
            .position(|&slot| slot == self.step_ui.selected_pad)
            .unwrap_or(0);

        let draw_rows = |ui: &mut egui::Ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            // ---- pad names
            let (header, _) =
                ui.allocate_exact_size(Vec2::new(STEP_HEADER_W, canvas_h), Sense::hover());
            let painter = ui.painter_at(header);
            painter.rect_filled(header, 0.0, EG_VOID);
            for (row, (note, name, muted)) in pads.iter().enumerate() {
                let slot = lanes[row];
                let y = header.top() + row as f32 * row_h;
                let name_rect = Rect::from_min_size(
                    Pos2::new(header.left(), y),
                    Vec2::new(STEP_HEADER_W - 146.0, row_h - 1.0),
                );
                let response = ui.interact(name_rect, egui::Id::new(("step_pad", track_id, slot)), Sense::click_and_drag())
                    .help("PAD", format!("pad {} · {name} · note {note}. click to hear it and to show its velocities.", slot + 1));
                let selected = row == selected_row;
                painter.rect_filled(
                    name_rect,
                    0.0,
                    if selected { EG_EMBER_LO } else { EG_CARBON },
                );
                painter.rect_filled(
                    Rect::from_min_size(name_rect.min, Vec2::new(3.0, name_rect.height())),
                    0.0,
                    if selected { EG_EMBER } else { EG_LINE2 },
                );
                let short: String = name.to_uppercase().chars().take(14).collect();
                painter.text(
                    Pos2::new(name_rect.left() + 8.0, name_rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    short,
                    eg_mono(9.0),
                    if *muted {
                        EG_SMOKE
                    } else if selected {
                        EG_BONE
                    } else {
                        EG_ASH
                    },
                );
                if response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed())
                {
                    self.step_ui.selected_pad = slot;
                    if self.step_ui.audition.is_none() {
                        self.step_ui.audition =
                            self.start_audition_note_velocity(track_id, *note, STEP_VELOCITY);
                    }
                }
                let initial_gain = bank_pads[slot].gain;
                let mut gain = initial_gain;
                let mut knob_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("step-pad-gain", slot))
                        .max_rect(Rect::from_min_size(
                            Pos2::new(header.right() - 140.0, y),
                            Vec2::splat(row_h),
                        )),
                );
                let reset = || pad_reset_gain(&bank_pads[slot]);
                step_pad_gain_knob(&mut knob_ui, name, &mut gain, reset, row_h - 6.0);
                if gain != initial_gain {
                    pad_gain_change = Some((slot, gain));
                }
                painter.text(
                    Pos2::new(header.right() - 94.0, y + row_h * 0.5),
                    egui::Align2::RIGHT_CENTER,
                    format!("{:.0}%", gain * 100.0),
                    eg_mono(7.5),
                    EG_ASH,
                );
                let mut key_ui =
                    ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(
                        Pos2::new(header.right() - 24.0, y + 1.0),
                        Vec2::new(22.0, row_h - 2.0),
                    )));
                let pitch = *note;
                for (odd, label, x) in [(false, "ON", 90.0_f32), (true, "OFF", 58.0)] {
                    let width = if odd { 30.0 } else { 28.0 };
                    let mut half_ui =
                        ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(
                            Pos2::new(header.right() - x, y + 1.0),
                            Vec2::new(width, row_h - 2.0),
                        )));
                    let lit = half_fill_matches(&notes, pitch, step_ticks, clip_ticks, odd);
                    let (title, body) = if odd {
                        (
                            "HALF FILL · OFF-BEAT",
                            format!(
                                "fill {name} on every other step, 2 4 6 8 (1 off, 1 on). replaces this pad's notes. click again to clear."
                            ),
                        )
                    } else {
                        (
                            "HALF FILL · ON-BEAT",
                            format!(
                                "fill {name} on every other step, 1 3 5 7 (1 on, 1 off). replaces this pad's notes. click again to clear."
                            ),
                        )
                    };
                    if eg_key(
                        &mut half_ui,
                        ("step-half", slot, odd),
                        Vec2::new(width, (row_h - 3.0).max(10.0)),
                        label,
                        lit,
                        EgKeyStyle::Toggle,
                    )
                    .help(title, body)
                    .clicked()
                    {
                        half_fill = Some((row, odd));
                    }
                }
                if eg_key(
                    &mut key_ui,
                    ("step-mute", slot),
                    Vec2::new(22.0, (row_h - 3.0).max(10.0)),
                    "M",
                    *muted,
                    EgKeyStyle::Toggle,
                )
                .help(
                    "MUTE PAD",
                    "silence or restore this pad (the same mute as the drum rack's pad menu).",
                )
                .clicked()
                {
                    mute_pad = Some(slot);
                }
            }
            let vel_rect = Rect::from_min_size(
                Pos2::new(
                    header.left(),
                    header.top() + rows as f32 * row_h + STEP_VEL_GAP,
                ),
                Vec2::new(STEP_HEADER_W - 4.0, STEP_VEL_H),
            );
            painter.rect_filled(vel_rect, 0.0, EG_CARBON);
            eg_label(
                &painter,
                vel_rect.left_top() + Vec2::new(8.0, 10.0),
                egui::Align2::LEFT_CENTER,
                "VELOCITY",
                EG_ASH,
            );
            let selected_name: String = pads[selected_row]
                .1
                .to_uppercase()
                .chars()
                .take(14)
                .collect();
            painter.text(
                vel_rect.left_top() + Vec2::new(8.0, 26.0),
                egui::Align2::LEFT_CENTER,
                selected_name,
                eg_mono(9.0),
                EG_EMBER,
            );
            help_at(
                ui,
                vel_rect,
                "VELOCITY",
                "velocities of the selected pad's steps. drag across the bars to set them.",
            );

            // ---- grid + velocity strip
            let scroll = egui::ScrollArea::horizontal()
                .id_salt(("step_scroll", clip.id))
                .scroll_source(
                    egui::scroll_area::ScrollSource::SCROLL_BAR
                        | egui::scroll_area::ScrollSource::MOUSE_WHEEL,
                )
                .auto_shrink([false, true]);
            scroll.show(ui, |ui| {
                let width = steps as f32 * cell_w;
                let (rect, response) = ui.allocate_exact_size(Vec2::new(width, canvas_h), Sense::click_and_drag());
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 0.0, EG_VOID);
                let geometry = StepGeometry {
                    origin: rect.min, cell_w, row_h, rows, steps, step_ticks,
                    vel_top: rect.top() + rows as f32 * row_h + STEP_VEL_GAP,
                    #[cfg(test)]
                    row_of_pad: std::array::from_fn(|pad| lanes.iter()
                        .position(|&slot| slot == pad).map_or(u8::MAX, |row| row as u8)),
                };
                self.step_ui.geometry = geometry;
                help_at(ui, Rect::from_min_size(rect.min, Vec2::new(width, rows as f32 * row_h)), "STEP GRID",
                    "click a step to add or remove a hit. drag to paint. shift-click accents. right-click a hit for probability and timing.");
                let visible = ui.clip_rect();
                let first = ((visible.left() - rect.left()) / cell_w).floor().max(0.0) as usize;
                let last = (((visible.right() - rect.left()) / cell_w).ceil() as usize).min(steps);
                // Resolve each visible column once, then use its colour for all
                // pad rows and velocity marks. The clip's first bar is stable
                // when the viewport, bank or subdivision changes.
                let colors: Vec<_> = (first..last).map(|step| {
                    let x = rect.left() + step as f32 * cell_w;
                    let tick = origin.saturating_add(step as i64 * step_ticks);
                    let (bar, bar_start, meter) = meters.bar_at_tick(tick);
                    if (tick - bar_start) / step_group_ticks(meter) % 2 == 1 {
                        painter.rect_filled(Rect::from_min_size(Pos2::new(x, rect.top()),
                            Vec2::new(cell_w, rows as f32 * row_h)), 0.0, EG_CARBON);
                    }
                    step_bar_color(bar.saturating_sub(first_bar))
                }).collect();
                for (row, (pitch, _, pad_muted)) in pads.iter().enumerate() {
                    let y = rect.top() + row as f32 * row_h;
                    painter.line_segment([Pos2::new(rect.left(), y + row_h - 0.5), Pos2::new(rect.right(), y + row_h - 0.5)],
                        Stroke::new(1.0_f32, EG_LINE));
                    for (step, &bar_color) in (first..last).zip(&colors) {
                        let start = step as i64 * step_ticks;
                        let cell = Rect::from_min_size(Pos2::new(rect.left() + step as f32 * cell_w, y),
                            Vec2::new(cell_w, row_h)).shrink(2.0);
                        match step_cell(&notes, *pitch, start, step_ticks, clip_ticks) {
                            StepCell::Empty => {
                                painter.rect_stroke(cell, 2.0, Stroke::new(1.0_f32, bar_color.gamma_multiply(0.18)), egui::StrokeKind::Inside);
                            }
                            StepCell::On { velocity, muted, performance } => {
                                let color = if muted || *pad_muted {
                                    bar_color.gamma_multiply(0.24)
                                } else {
                                    bar_color.gamma_multiply(0.55 + 0.45 * f32::from(velocity) / 127.0)
                                };
                                painter.rect_filled(cell, 2.0, color);
                                if velocity == STEP_ACCENT && !muted {
                                    eg_crop_marks(&painter, cell.expand(1.0), EG_BONE);
                                }
                                if performance.probability < 100 {
                                    painter.circle_filled(cell.left_bottom() + Vec2::new(4.0, -4.0), 2.0, EG_BONE);
                                }
                                if performance.offset_ticks != 0 {
                                    let fraction = (f32::from(performance.offset_ticks) / step_ticks as f32).clamp(-0.49, 0.49);
                                    let x = cell.center().x + fraction * cell.width();
                                    painter.line_segment([Pos2::new(x, cell.top()), Pos2::new(x, cell.top() + 5.0)],
                                        Stroke::new(1.0_f32, EG_VOID));
                                }
                            }
                            StepCell::OffGrid { offset } => {
                                painter.rect_filled(cell, 2.0, bar_color.gamma_multiply(0.34));
                                let tx = cell.left() + offset.clamp(0.0, 1.0) * cell.width();
                                painter.line_segment([Pos2::new(tx, cell.top() + 1.0), Pos2::new(tx, cell.bottom() - 1.0)],
                                    Stroke::new(2.0_f32, EG_BONE));
                            }
                        }
                    }
                }
                // Clip end: beyond it nothing plays.
                let end_x = rect.left() + clip_ticks as f32 / step_ticks as f32 * cell_w;
                if end_x < rect.right() {
                    painter.rect_filled(Rect::from_min_max(Pos2::new(end_x, rect.top()), rect.max), 0.0,
                        Color32::from_black_alpha(150));
                }
                // ---- velocity strip for the selected row
                let strip = Rect::from_min_max(Pos2::new(rect.left(), geometry.vel_top), rect.max);
                painter.rect_filled(strip, 0.0, EG_CARBON);
                let pitch = pads[selected_row].0;
                for (step, &bar_color) in (first..last).zip(&colors) {
                    let start = step as i64 * step_ticks;
                    let velocity = notes.iter().find(|n| note_in_step(n, pitch, start, step_ticks, clip_ticks))
                        .map(|n| n.velocity);
                    let x = rect.left() + step as f32 * cell_w;
                    if let Some(velocity) = velocity {
                        let h = (strip.height() - 6.0) * f32::from(velocity) / 127.0;
                        let bar = Rect::from_min_max(Pos2::new(x + cell_w * 0.3, strip.bottom() - 3.0 - h),
                            Pos2::new(x + cell_w * 0.7, strip.bottom() - 3.0));
                        painter.rect_filled(bar, 1.0, bar_color.gamma_multiply(0.55 + 0.45 * f32::from(velocity) / 127.0));
                    } else {
                        painter.circle_filled(Pos2::new(x + cell_w * 0.5, strip.bottom() - 4.0), 1.0, EG_LINE2);
                    }
                }

                // Place bar dividers above the note cells so meter boundaries
                // inside a step stay visible. A clipped first bar still gets a label.
                let from = origin.saturating_add(first as i64 * step_ticks);
                let to = origin.saturating_add(clip_ticks.min(last as i64 * step_ticks));
                let (visible_bar, _, _) = meters.bar_at_tick(from);
                let mut bar = visible_bar;
                while let Some(tick) = meters.start_tick(bar).filter(|&tick| tick < to) {
                    let x = rect.left() + (tick - origin) as f32 / step_ticks as f32 * cell_w;
                    let label_x = x.max(visible.left()).max(rect.left());
                    let clip_bar = bar.saturating_sub(first_bar);
                    if x >= rect.left() && x >= visible.left() {
                        painter.line_segment([Pos2::new(x + 0.75, rect.top()), Pos2::new(x + 0.75, rect.bottom())],
                            Stroke::new(1.5_f32, EG_LINE2));
                    }
                    painter.text(Pos2::new(label_x + 3.0, geometry.vel_top - STEP_VEL_GAP * 0.5),
                        egui::Align2::LEFT_CENTER, format!("{:02}", clip_bar + 1), eg_mono(7.5), step_bar_color(clip_bar));
                    bar += 1;
                }
                if let Some(step) = playhead.filter(|step| (first..last).contains(step)) {
                    let x = rect.left() + step as f32 * cell_w;
                    let column = Rect::from_min_size(Pos2::new(x, rect.top()),
                        Vec2::new(cell_w, rows as f32 * row_h));
                    painter.rect_stroke(column, 0.0, Stroke::new(1.0_f32, EG_BONE), egui::StrokeKind::Inside);
                    eg_playhead_cap(&painter, x + cell_w * 0.5, rect.top() + 2.0);
                }

                // ---- input
                let pointer = ui.input(|i| i.pointer.interact_pos());
                if !editing {
                    if response.secondary_clicked() {
                        self.step_ui.performance_draft = None;
                        self.step_ui.performance_cell = pointer.and_then(|pos| geometry.cell_at(pos))
                            .and_then(|(row, step)| {
                                let pitch = pads[row].0;
                                let start = step as i64 * step_ticks;
                                notes.iter().filter(|note| note_in_step(note, pitch, start, step_ticks, clip_ticks))
                                    .min_by_key(|note| note.start.ticks())
                                    .map(|note| (clip.id, pitch, note.start.ticks()))
                            });
                    }
                    eg_context_menu(&response, "step", "", |ui| self.step_performance_menu(ui, clip.id, &notes, step_ticks));
                }
                let events = ui.input(|input| input.events.clone());
                let press_rect = rect.intersect(visible);
                for event in events {
                    let pos = match event {
                        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers }
                            if response.enabled() && press_rect.contains(pos)
                                && ui.ctx().layer_id_at(pos) == Some(response.layer_id) =>
                        {
                            self.finish_step_gestures(false);
                            if let Some((row, step)) = geometry.cell_at(pos) {
                                if self.step_overdub_blocks_edit(clip.id) {
                                    continue;
                                }
                                if !self.finish_conflicting_note_gestures(clip.id)
                                    || !self.step_history_has_capacity(
                                        track_id,
                                        geometry.rows.saturating_mul(geometry.steps),
                                    )
                                {
                                    continue;
                                }
                                let selection_before = self.editor_selection();
                                let pitch = pads[row].0;
                                let start = step as i64 * step_ticks;
                                // The painting snapshot belongs to the frame, not
                                // this press. A previous click may already have
                                // changed this cell in the same event batch.
                                let Some(live) = self.piano_clip(clip.id) else { continue };
                                let ClipKind::Midi(live_midi) = &live.kind else { continue };
                                let op = if modifiers.shift {
                                    StepOp::Accent
                                } else if step_cell(&live_midi.notes, pitch, start, step_ticks, clip_ticks) == StepCell::Empty {
                                    StepOp::Set(STEP_VELOCITY)
                                } else {
                                    StepOp::Clear
                                };
                                let before = self.history.last.clone();
                                self.step_ui.selected_pad = lanes[row];
                                let changed = self.step_edit(clip.id, pitch, start, step_ticks, op);
                                self.step_ui.paint = Some(StepPaint {
                                    clip: clip.id, track: track_id, before, selection_before,
                                    op, visited: [(row, step)].into_iter().collect(),
                                    last_cell: (row, step), changed,
                                });
                            } else if strip.contains(pos) {
                                if self.step_overdub_blocks_edit(clip.id)
                                    || !self.finish_conflicting_note_gestures(clip.id)
                                    || !self.step_history_has_capacity(track_id, 0)
                                {
                                    continue;
                                }
                                let selection = self.editor_selection();
                                self.history.observe(&mut self.project, selection.clone(), true);
                                self.step_ui.vel_before =
                                    Some((track_id, self.history.last.clone(), selection));
                                self.step_ui.vel_drag = Some((clip.id, false));
                            }
                            Some((pos, false))
                        }
                        egui::Event::PointerMoved(pos) => Some((pos, false)),
                        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, .. } => Some((pos, true)),
                        egui::Event::PointerGone | egui::Event::WindowFocused(false)
                            | egui::Event::Key { key: egui::Key::Escape, pressed: true, .. } =>
                        {
                            self.finish_step_gestures(false);
                            None
                        }
                        _ => None,
                    };
                    let Some((pos, released)) = pos else { continue };
                    // Capture still receives movement and release outside the viewport.
                    // Paint only rows under the visible part of the canvas.
                    if first < last && (press_rect.top()..press_rect.bottom()).contains(&pos.y) {
                        let clamped = Pos2::new(
                            pos.x.clamp(rect.left() + first as f32 * cell_w + 0.1,
                                rect.left() + last as f32 * cell_w - 0.1),
                            pos.y,
                        );
                        if let Some((row, step)) = geometry.cell_at(clamped)
                            && let Some(paint) = self.step_ui.paint.as_mut()
                                .filter(|paint| paint.clip == clip.id && paint.op != StepOp::Accent)
                        {
                            let (previous_row, previous_step) = paint.last_cell;
                            let start = if row == previous_row { previous_step } else { step };
                            let op = paint.op;
                            paint.last_cell = (row, step);
                            let crossed = (start.min(step).max(first)..=start.max(step).min(last - 1))
                                .filter(|step| paint.visited.insert((row, *step)))
                                .collect::<Vec<_>>();
                            let mut changed = false;
                            for step in crossed {
                                changed |= self.step_edit(clip.id, pads[row].0, step as i64 * step_ticks, step_ticks, op);
                            }
                            if let Some(paint) = self.step_ui.paint.as_mut() {
                                paint.changed |= changed;
                            }
                        }
                    }
                    if self.step_ui.vel_drag.is_some_and(|(id, _)| id == clip.id)
                        && let Some(step) = geometry.vel_step_at(pos.x)
                    {
                        let velocity = velocity_from_lane_y(pos.y, strip.top() + 3.0, strip.bottom() - 3.0);
                        let changed = self.step_set_velocity(clip.id, pitch, step as i64 * step_ticks, step_ticks, velocity);
                        if let Some((_, any)) = self.step_ui.vel_drag.as_mut() {
                            *any |= changed;
                        }
                    }
                    if released {
                        self.finish_step_gestures(false);
                    }
                }
                if !response.is_pointer_button_down_on()
                    && (self.step_ui.paint.is_some() || self.step_ui.vel_drag.is_some())
                {
                    self.finish_step_gestures(false);
                }
            });
        };
        egui::ScrollArea::vertical()
            .id_salt(("step_rows", clip.id))
            .max_height(ui.available_height().max(1.0))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.style_mut().always_scroll_the_only_direction = false;
                ui.horizontal_top(draw_rows);
            });

        if let Some((slot, gain)) = pad_gain_change {
            self.edit_drum_rack(track_id, false, |rack| {
                if let Some(pad) = rack.pad_mut(bank, slot) {
                    pad.gain = gain;
                }
            });
            if bank == DrumBank::A
                && let Some(uid) = self
                    .project
                    .tracks
                    .iter()
                    .find(|track| track.id == track_id)
                    .and_then(|track| track.instrument.as_ref())
                    .map(|instrument| instrument.uid)
                && let Some(info) = daw_core::rack_params::DrumField::Gain.info(slot)
            {
                self.automation_knob_change(
                    track_id,
                    AutomationTarget::DeviceParam {
                        device_uid: uid,
                        param: info.index,
                    },
                    info.normalize(gain),
                );
            }
        }
        if let Some((row, odd)) = half_fill {
            let step_ticks = self.step_ui.duration.ticks();
            let max_notes = usize::try_from(clip.duration.ticks().max(0) / step_ticks.max(1))
                .unwrap_or(usize::MAX)
                .saturating_add(1);
            if self.recorded_step_edit(clip.id, max_notes, |studio| {
                studio.step_half_fill(clip.id, pads[row].0, step_ticks, odd)
            }) {
                self.step_ui.selected_pad = lanes[row];
                self.restart_for_edit();
            }
        }
        if let Some(slot) = mute_pad {
            self.edit_drum_rack(track_id, false, |rack| {
                if let Some(pad) = rack.pad_mut(bank, slot) {
                    pad.muted = !pad.muted;
                }
            });
        }
        // A stroke also ends when it is cancelled (Escape) or loses the
        // pointer (the pointer leaves the window), not only on release.
        let (pointer_down, cancelled, pointer_gone) = ui.input(|i| {
            (
                i.pointer.primary_down(),
                i.key_pressed(egui::Key::Escape),
                i.events
                    .iter()
                    .any(|event| matches!(event, egui::Event::PointerGone)),
            )
        });
        self.finish_step_gestures(pointer_down && !cancelled && !pointer_gone);
    }

    /// When the pointer lifts: stop the audition and send a finished paint
    /// or velocity stroke to the sound, once.
    pub(super) fn finish_step_gestures(&mut self, pointer_down: bool) {
        if pointer_down {
            return;
        }
        if let Some(held) = self.step_ui.audition.take() {
            self.stop_audition_note(held);
        }
        let painted = self.step_ui.paint.take().is_some_and(|paint| {
            if paint.changed {
                let selection = self.editor_selection();
                self.history.finish_step_note_stroke(
                    &mut self.project,
                    paint.track,
                    paint.clip,
                    &paint.before,
                    paint.selection_before,
                    selection,
                );
            }
            paint.changed
        });
        let velocity = self.step_ui.vel_drag.take();
        let velocity_before = self.step_ui.vel_before.take();
        let velocity_changed = velocity.is_some_and(|(clip, changed)| {
            if changed && let Some((track, before, selection_before)) = velocity_before {
                let selection = self.editor_selection();
                self.history.finish_step_note_stroke(
                    &mut self.project,
                    track,
                    clip,
                    &before,
                    selection_before,
                    selection,
                );
            }
            changed
        });
        if painted || velocity_changed {
            self.dirty = true;
            self.restart_for_edit();
        }
    }
}

#[cfg(test)]
#[path = "studio_step_sequencer_tests.rs"]
mod step_sequencer_tests;
