// SPDX-License-Identifier: GPL-3.0-or-later
// Drum step sequencer (marathon 09): an FL-style step grid over the
// selected MIDI clip's notes, shown instead of the piano roll on DRUM RACK
// tracks. It is a VIEW, not a new data type: every cell reads and writes the
// clip's notes, so PIANO shows the same notes. Probability and timing are
// playback settings on the note, with nominal positions kept on the grid.
//
// Edits change the project at once (so a paint stroke shows as it goes)
// and reach the sound through `restart_for_edit`, the path piano-roll note
// edits use, when the pointer lifts. One press-drag-release is one undo
// step because the history coalesces while a pointer is down.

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
enum StepCell {
    Empty,
    /// A note starts exactly on the step.
    On { velocity: u8, muted: bool, performance: daw_core::StepPerformance },
    /// Only notes off the step start (recordings, swing commits). `offset`
    /// is where the first one starts, 0..1 across the cell.
    OffGrid { offset: f32 },
}

/// One edit on one cell.
#[derive(Clone, Copy, Debug, PartialEq)]
enum StepOp {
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
struct StepPaint {
    clip: u64,
    op: StepOp,
    visited: BTreeSet<(usize, usize)>,
    last_cell: (usize, usize),
    changed: bool,
}

/// Grid geometry of the last drawn frame (screen space), for tests and for
/// mapping the pointer to cells.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct StepGeometry {
    origin: Pos2,
    cell_w: f32,
    row_h: f32,
    rows: usize,
    steps: usize,
    step_ticks: i64,
    vel_top: f32,
}

impl StepGeometry {
    #[cfg(test)]
    fn cell_center(&self, row: usize, step: usize) -> Pos2 {
        Pos2::new(
            self.origin.x + (step as f32 + 0.5) * self.cell_w,
            self.origin.y + (row as f32 + 0.5) * self.row_h,
        )
    }

    /// The cell under `pos`, if it is inside the rows.
    fn cell_at(&self, pos: Pos2) -> Option<(usize, usize)> {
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
struct StepUi {
    duration: StepDivision,
    selected_row: usize,
    /// Bars that fit the view: the 1-4 page keys.
    page_bars: u32,
    paint: Option<StepPaint>,
    /// Velocity strip drag: (clip, changed anything).
    vel_drag: Option<(u64, bool)>,
    /// Pad row held for audition, as (graph node, note).
    audition: Option<(u32, u8)>,
    performance_cell: Option<(u64, u8, i64)>,
    performance_draft: Option<daw_core::StepPerformance>,
    geometry: StepGeometry,
    /// Current tab choice for the selected clip, independent of its saved preference.
    editor_choice: Option<(u64, bool)>,
}

impl Default for StepUi {
    fn default() -> Self {
        Self {
            duration: StepDivision::default(),
            selected_row: 0,
            page_bars: 2,
            paint: None,
            vel_drag: None,
            audition: None,
            performance_cell: None,
            performance_draft: None,
            geometry: StepGeometry::default(),
            editor_choice: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum StepDivision {
    Quarter,
    Eighth,
    #[default]
    Sixteenth,
    ThirtySecond,
}

impl StepDivision {
    const FILE: &str = "drum-step-grid";
    const ALL: [Self; 4] = [Self::Quarter, Self::Eighth, Self::Sixteenth, Self::ThirtySecond];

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

    fn ticks(self) -> i64 {
        self.edit_division().ticks()
    }

    fn label(self) -> &'static str {
        self.edit_division().label()
    }

    fn load(settings: &AppSettings, legacy: ArrangeGrid) -> (Self, Result<(), String>) {
        if let Some(text) = read_pref(settings.config_dir.as_deref(), Self::FILE) {
            let division = EditDivision::parse(text.trim());
            let step = Self::ALL.into_iter()
                .find(|step| Some(step.edit_division()) == division)
                .unwrap_or_default();
            (step, Ok(()))
        } else {
            let step = Self::from_legacy_arrange_grid(legacy);
            (step, step.save(settings))
        }
    }

    fn save(self, settings: &AppSettings) -> Result<(), String> {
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
fn step_bar_color(clip_bar: u64) -> Color32 {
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
fn step_pad_gain_knob(ui: &mut egui::Ui, voice: &str, gain: &mut f32, diameter: f32) {
    let (_, mut response) = ui.allocate_exact_size(Vec2::splat(diameter + 6.0), Sense::click_and_drag());
    let mut next = *gain;
    if response.clicked() || response.drag_started() {
        response.request_focus();
    }
    if response.double_clicked() {
        next = 1.0;
    } else if response.dragged() {
        next -= response.drag_delta().y * if ui.input(|input| input.modifiers.shift) { 0.001 } else { 0.006 };
    }
    if response.has_focus() {
        ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, egui::EventFilter {
            horizontal_arrows: true, vertical_arrows: true, ..Default::default()
        }));
        ui.input_mut(|input| {
            let mods = if input.modifiers.shift { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE };
            let arrow = if mods.shift { 0.01 } else { 0.05 };
            for (key, delta) in [(egui::Key::ArrowUp, arrow), (egui::Key::ArrowRight, arrow),
                (egui::Key::ArrowDown, -arrow), (egui::Key::ArrowLeft, -arrow),
                (egui::Key::PageUp, 0.10), (egui::Key::PageDown, -0.10)]
            {
                if input.consume_key(mods, key) {
                    next += delta;
                }
            }
            if input.consume_key(mods, egui::Key::Home) {
                next = 0.0;
            }
            if input.consume_key(mods, egui::Key::End) {
                next = 1.0;
            }
        });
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
    for note in notes.iter().filter(|n| note_in_step(n, pitch, start, len, clip_ticks)) {
        if note.start.ticks() == start {
            return StepCell::On { velocity: note.velocity, muted: note.muted, performance: note.step };
        }
        first_off = Some(first_off.map_or(note.start.ticks(), |t| t.min(note.start.ticks())));
    }
    match first_off {
        Some(at) => StepCell::OffGrid { offset: (at - start) as f32 / len.max(1) as f32 },
        None => StepCell::Empty,
    }
}

/// Apply `op` to one cell. Returns whether the notes changed. Notes outside
/// the cell are never touched (an off-grid note is deleted, never moved).
fn apply_step_op(notes: &mut Vec<MidiNote>, pitch: u8, start: i64, len: i64, clip_ticks: i64, op: StepOp) -> bool {
    if start < 0 || start >= clip_ticks || len <= 0 {
        return false;
    }
    let cell = step_cell(notes, pitch, start, len, clip_ticks);
    let add = |notes: &mut Vec<MidiNote>, velocity: u8| {
        notes.push(MidiNote { expression: None,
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
            let next = if velocity == STEP_ACCENT { STEP_VELOCITY } else { STEP_ACCENT };
            for note in notes.iter_mut().filter(|n| n.pitch == pitch && n.start.ticks() == start) {
                note.velocity = next;
            }
            true
        }
    }
}

/// Half fill: whether `pitch` is exactly every other step of the clip, the
/// even steps (`odd == false`: steps 1, 3, 5...) or the odd ones (steps 2, 4,
/// 6...), each as one on-grid hit and nothing else.
fn half_fill_matches(notes: &[MidiNote], pitch: u8, step_ticks: i64, clip_ticks: i64, odd: bool) -> bool {
    if step_ticks <= 0 || clip_ticks <= 0 {
        return false;
    }
    let steps = ((clip_ticks - 1) / step_ticks + 1) as usize;
    // One pass over the notes: count hits per step; any off-grid or doubled
    // hit inside the clip means the pad is not a clean half fill.
    let mut hits = vec![0u8; steps];
    for note in notes.iter().filter(|n| n.pitch == pitch && n.start.ticks() < clip_ticks) {
        let tick = note.start.ticks();
        if tick < 0 || tick % step_ticks != 0 {
            return false;
        }
        let slot = &mut hits[(tick / step_ticks) as usize];
        *slot = slot.saturating_add(1);
    }
    hits.iter().enumerate().all(|(step, &count)| count == u8::from((step % 2 == 1) == odd))
}

/// Half fill: replace the pad's notes in the clip with every other step
/// (one hit of `velocity` per lit step). Pressing the same fill again
/// clears the pad. Returns whether the notes changed.
fn apply_half_fill(notes: &mut Vec<MidiNote>, pitch: u8, step_ticks: i64, clip_ticks: i64, odd: bool, velocity: u8) -> bool {
    if step_ticks <= 0 || clip_ticks <= 0 {
        return false;
    }
    let clear = half_fill_matches(notes, pitch, step_ticks, clip_ticks, odd);
    let before = notes.clone();
    notes.retain(|n| n.pitch != pitch || n.start.ticks() >= clip_ticks);
    if !clear {
        let steps = (clip_ticks - 1) / step_ticks + 1;
        for step in (0..steps).filter(|step| (step % 2 == 1) == odd) {
            notes.push(MidiNote { expression: None,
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
fn repeatable_step(notes: &[MidiNote], pitch: u8, tick: i64, step_ticks: i64, clip_ticks: i64) -> Option<usize> {
    let start = tick - tick.rem_euclid(step_ticks);
    let mut hits = notes.iter().enumerate()
        .filter(|(_, note)| note_in_step(note, pitch, start, step_ticks, clip_ticks));
    let (index, note) = hits.next()?;
    (tick == start && note.start.ticks() == start && note.step == Default::default()
        && !note.muted && hits.next().is_none()).then_some(index)
}

/// Set the velocity of every `pitch` note starting in the step.
fn set_step_velocity(notes: &mut [MidiNote], pitch: u8, start: i64, len: i64, clip_ticks: i64, velocity: u8) -> bool {
    let mut changed = false;
    for note in notes.iter_mut().filter(|n| note_in_step(n, pitch, start, len, clip_ticks)) {
        if note.velocity != velocity {
            note.velocity = velocity;
            changed = true;
        }
    }
    changed
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DrumEntry {
    ChooseClip,
    Multiple,
    Frozen(u64),
    Captured,
    Ready { track: u64, clip: u64 },
}

impl Studio {
    /// The DRUM RACK track holding `clip_id`, if the clip is on one.
    fn drum_track_of_clip(&self, clip_id: u64) -> Option<u64> {
        let track = self.project.tracks.iter()
            .find(|track| track.all_clips().any(|clip| clip.id == clip_id))?;
        (self.native_kind(track.id) == Some(NativeKind::DrumRack)).then_some(track.id)
    }

    /// Whether the clip opens in STEPS: its saved choice, else STEPS on a
    /// DRUM RACK track.
    fn clip_shows_steps(&self, clip: &Clip) -> bool {
        let ClipKind::Midi(midi) = &clip.kind else { return false };
        self.drum_track_of_clip(clip.id).is_some() && midi.step_view.unwrap_or(true)
    }

    fn set_clip_step_view(&mut self, clip_id: u64, steps: bool) {
        if let Some(clip) = self.project.tracks.iter_mut()
            .flat_map(|track| track.all_clips_mut()).find(|clip| clip.id == clip_id)
            && let ClipKind::Midi(midi) = &mut clip.kind
            && midi.step_view != Some(steps)
        {
            midi.step_view = Some(steps);
            self.dirty = true;
        }
    }

    fn drum_entry(&self) -> DrumEntry {
        if self.view == View::Arrangement && self.selected_arrangement_clips().take(2).count() > 1 {
            return DrumEntry::Multiple;
        }
        let Some((track, clip)) = self.selected_clip_pair() else { return DrumEntry::ChooseClip };
        if !matches!(clip.kind, ClipKind::Midi(_)) || self.native_kind(track.id) != Some(NativeKind::DrumRack) {
            return DrumEntry::ChooseClip;
        }
        if self.view == View::Arrangement && track.frozen.is_some() {
            return DrumEntry::Frozen(track.id);
        }
        if self.piano_selection_has_captured() {
            return DrumEntry::Captured;
        }
        DrumEntry::Ready { track: track.id, clip: clip.id }
    }

    fn clip_detail_shows_steps(&self) -> bool {
        !(self.view == View::Session && self.show_clip_envelopes)
            && matches!(self.drum_entry(), DrumEntry::Ready { .. })
            && self.selected_clip_pair().is_some_and(|(_, clip)| {
                self.step_ui.editor_choice.filter(|(id, _)| *id == clip.id)
                    .map_or_else(|| self.clip_shows_steps(clip), |(_, steps)| steps)
            })
    }

    fn drum_sequencer(&mut self, ui: &mut egui::Ui) {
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
            self.project.time_signature, &self.project.meter_changes,
        );
        let mut choices = Vec::new();
        let mut add = |track: &Track, clip: &Clip, scene: Option<(usize, u64)>| {
            if !matches!(clip.kind, ClipKind::Midi(_)) || clip.session_capture.is_some()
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
            choices.push((track.id, clip.id, scene.map(|(_, id)| id), format!("{} · {placement}", track.name)));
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
        ui.allocate_ui_with_layout(Vec2::new(width, 26.0), egui::Layout::top_down(egui::Align::Min), |ui| {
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
        });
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

    /// Apply one cell edit to the live project. Deleting notes shifts note
    /// indices, so the piano-roll selection is cleared.
    fn step_edit(&mut self, clip_id: u64, pitch: u8, start: i64, len: i64, op: StepOp) -> bool {
        let Some(target) = self.project.tracks.iter_mut()
            .flat_map(|track| track.all_clips_mut()).find(|c| c.id == clip_id) else { return false };
        let clip_ticks = target.duration.ticks();
        let ClipKind::Midi(midi) = &mut target.kind else { return false };
        let changed = apply_step_op(&mut midi.notes, pitch, start, len, clip_ticks, op);
        if changed {
            self.piano_selected = None;
            self.piano_selection.clear();
            self.dirty = true;
        }
        changed
    }

    fn step_half_fill(&mut self, clip_id: u64, pitch: u8, step_ticks: i64, odd: bool) -> bool {
        let Some(target) = self.project.tracks.iter_mut()
            .flat_map(|track| track.all_clips_mut()).find(|c| c.id == clip_id) else { return false };
        let clip_ticks = target.duration.ticks();
        let ClipKind::Midi(midi) = &mut target.kind else { return false };
        let changed = apply_half_fill(&mut midi.notes, pitch, step_ticks, clip_ticks, odd, STEP_VELOCITY);
        if changed {
            self.piano_selected = None;
            self.piano_selection.clear();
            self.dirty = true;
        }
        changed
    }

    fn step_set_velocity(&mut self, clip_id: u64, pitch: u8, start: i64, len: i64, velocity: u8) -> bool {
        let Some(target) = self.project.tracks.iter_mut()
            .flat_map(|track| track.all_clips_mut()).find(|c| c.id == clip_id) else { return false };
        let clip_ticks = target.duration.ticks();
        let ClipKind::Midi(midi) = &mut target.kind else { return false };
        let changed = set_step_velocity(&mut midi.notes, pitch, start, len, clip_ticks, velocity);
        if changed {
            self.dirty = true;
        }
        changed
    }

    fn set_step_performance(
        &mut self, clip_id: u64, pitch: u8, tick: i64, performance: daw_core::StepPerformance,
    ) {
        let Some(clip) = self.project.tracks.iter_mut()
            .flat_map(|track| track.all_clips_mut()).find(|clip| clip.id == clip_id) else { return };
        let ClipKind::Midi(midi) = &mut clip.kind else { return };
        if let Some(note) = midi.notes.iter_mut().find(|note| note.pitch == pitch && note.start.ticks() == tick)
            && note.step != performance
        {
            note.step = performance;
            self.dirty = true;
            self.restart_for_edit();
        }
    }

    fn repeat_step_hit(&mut self, clip_id: u64, pitch: u8, tick: i64, step_ticks: i64, count: i64) -> bool {
        let Some(clip) = self.project.tracks.iter_mut()
            .flat_map(|track| track.all_clips_mut()).find(|clip| clip.id == clip_id) else { return false };
        let clip_ticks = clip.duration.ticks();
        let ClipKind::Midi(midi) = &mut clip.kind else { return false };
        let Some(index) = repeatable_step(&midi.notes, pitch, tick, step_ticks, clip_ticks) else { return false };
        let span = step_ticks.min(clip_ticks - tick);
        if !(2..=4).contains(&count) || span < count {
            return false;
        }
        let note = midi.notes[index].clone();
        midi.notes.splice(index..=index, (0..count).map(|part| {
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
        }));
        self.piano_selected = None;
        self.piano_selection.clear();
        self.dirty = true;
        self.restart_for_edit();
        true
    }

    fn step_performance_menu(
        &mut self, ui: &mut egui::Ui, clip: u64, notes: &[MidiNote], step_ticks: i64,
    ) {
        let Some((id, pitch, tick)) = self.step_ui.performance_cell.filter(|cell| cell.0 == clip) else {
            ui.label("add a hit before editing its probability or timing");
            return;
        };
        let Some(note) = notes.iter().find(|note| note.pitch == pitch && note.start.ticks() == tick) else { return };
        let clip_ticks = self.project.tracks.iter().flat_map(|track| track.all_clips())
            .find(|candidate| candidate.id == id).map_or(0, |clip| clip.duration.ticks());
        if repeatable_step(notes, pitch, tick, step_ticks, clip_ticks).is_some() {
            let mut repeat = None;
            ui.horizontal(|ui| {
                ui.label("repeat");
                for count in 2..=4 {
                    if ui.add_enabled(clip_ticks - tick >= count, egui::Button::new(format!("{count}×"))).clicked() {
                        repeat = Some(count);
                    }
                }
            });
            if let Some(count) = repeat {
                self.repeat_step_hit(id, pitch, tick, step_ticks, count);
                self.step_ui.performance_draft = None;
                ui.close();
                return;
            }
        }
        let mut performance = self.step_ui.performance_draft.unwrap_or(note.step);
        let mut percent = f64::from(performance.offset_ticks) * 100.0 / step_ticks as f64;
        ui.add(egui::DragValue::new(&mut performance.probability).range(0..=100)
            .prefix("probability ").suffix(" %"));
        if ui.add(egui::DragValue::new(&mut percent).range(-49.0..=49.0)
            .clamp_existing_to_range(false).speed(1.0).fixed_decimals(0)
            .prefix("timing ").suffix(" % of step")).changed() {
            performance.offset_ticks = (percent * step_ticks as f64 / 100.0).round() as i16;
        }
        let apply = ui.button("apply").clicked();
        let reset = ui.button("reset").clicked();
        if apply || reset {
            self.set_step_performance(id, pitch, tick, if reset { Default::default() } else { performance });
            self.step_ui.performance_draft = None;
            ui.close();
        } else {
            self.step_ui.performance_draft = Some(performance);
        }
    }

    /// The clip-relative tick the transport is playing in `clip`, from the
    /// same sources the piano roll and the Session slots use.
    fn step_playhead_tick(&self, clip: &Clip) -> Option<i64> {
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

    fn step_meter_timeline(
        &self, track_id: u64, clip: &Clip,
    ) -> (daw_core::meter::MeterTimeline, i64, f64) {
        use daw_core::meter::MeterTimeline;
        let scene = self.project.tracks.iter().find(|track| track.id == track_id)
            .and_then(|track| track.session_slots.iter().find(|(_, slot)| slot.id == clip.id))
            .map(|(&scene, _)| scene);
        let origin = if scene.is_some() { 0 } else { clip.start.ticks() };
        let tempo = self.project.tempo_map.bpm_at(MusicalTime::from_ticks(origin)).unwrap_or(120.0);
        let initial_meter = self.project.time_signature;
        let changes = &self.project.meter_changes;
        if let Some(scene) = scene {
            let setting = self.project.session.as_ref().and_then(|session| session.scene_setting(scene));
            let meter = setting.and_then(|setting| setting.time_signature)
                .unwrap_or_else(|| daw_core::meter::meter_at(changes, initial_meter, 0));
            let tempo = setting.and_then(|setting| setting.tempo).map_or(tempo, |tempo| tempo.bpm());
            (MeterTimeline::new(meter, &[]), origin, tempo)
        } else {
            (MeterTimeline::new(initial_meter, changes), origin, tempo)
        }
    }

    /// The step grid for a MIDI clip on a DRUM RACK track.
    fn step_editor(&mut self, ui: &mut egui::Ui, track_id: u64, clip: &Clip) {
        let ClipKind::Midi(midi) = &clip.kind else { return };
        let notes = midi.notes.clone();
        let clip_ticks = clip.duration.ticks().max(1);
        let fallback = DrumRackState::default();
        let rack = self.project.tracks.iter().find(|track| track.id == track_id)
            .and_then(|track| track.instrument.as_ref())
            .and_then(|instrument| instrument.drum_rack.clone())
            .unwrap_or(fallback);
        let editing = self.step_ui.paint.is_some() || self.step_ui.vel_drag.is_some()
            || self.step_ui.audition.is_some();
        let mut bank = self.drum_ui.bank;
        let bank_picked = ui
            .add_enabled_ui(!editing, |ui| {
                drum_bank_picker(ui, ("step-bank", track_id), &mut bank)
            })
            .inner;
        self.drum_ui.bank = bank;
        if bank_picked {
            self.note_pad_selection_navigation();
        }
        let bank_pads = editable_bank(&rack, bank);
        let pads: Vec<(u8, String, bool)> = bank_pads.iter().enumerate()
            .map(|(index, pad)| (pad.note, pad_display_name(pad, index), pad.muted)).collect();
        let rows = pads.len();
        if rows == 0 {
            return;
        }
        self.step_ui.selected_row = self.step_ui.selected_row.min(rows - 1);
        let (meters, origin, bpm) = self.step_meter_timeline(track_id, clip);
        let (first_bar, first_bar_start, meter) = meters.bar_at_tick(origin);
        let mut duration = self.step_ui.duration;
        let mut mute_pad: Option<usize> = None;
        let mut half_fill: Option<(usize, bool)> = None;
        let mut pad_gain_change = None;

        // ---- toolbar
        ui.horizontal_wrapped(|ui| {
            eg_heading(ui, "STEP SEQUENCER", eg_display(13.0), EG_PHOSPHOR);
            let count = notes.iter().filter(|n| visible_note_span(n, clip_ticks).is_some()).count();
            ui.label(egui::RichText::new(format!("{count:02} NOTES")).font(eg_mono(9.5)).color(EG_ASH))
                .help("NOTES", "number of notes in this clip.");
            ui.label(egui::RichText::new(format!("{bpm:.1} bpm · {}/{}", meter.numerator, meter.denominator))
                .font(eg_mono(9.5)).color(EG_ASH))
                .help("CLIP TEMPO AND METER", "tempo and meter at the start of this clip.");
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
        ui.label(egui::RichText::new("CLICK TO TOGGLE · DRAG TO PAINT · SHIFT-CLICK ACCENTS · CLICK A PAD NAME TO HEAR IT · DRAG THE VELOCITY BARS")
            .font(eg_mono(8.5)).color(EG_SMOKE));

        if duration != self.step_ui.duration {
            self.set_step_division(duration);
        }
        let step_ticks = self.step_ui.duration.ticks();
        let steps = ((clip_ticks - 1) / step_ticks + 1) as usize;

        // ---- sizes
        let grid_h = (ui.available_height() - STEP_VEL_H - STEP_VEL_GAP - 14.0).max(rows as f32 * 22.0);
        let row_h = (grid_h / rows as f32).clamp(22.0, 28.0);
        let view_w = (ui.available_width() - STEP_HEADER_W).max(120.0);
        let page_end = meters.start_tick(first_bar + u64::from(self.step_ui.page_bars))
            .unwrap_or(i64::MAX);
        let page_steps = ((page_end - first_bar_start) / step_ticks).max(1) as f32;
        let cell_w = (view_w / page_steps).floor().max(8.0);
        let canvas_h = rows as f32 * row_h + STEP_VEL_GAP + STEP_VEL_H;
        let playhead = self.step_playhead_tick(clip).map(|tick| (tick / step_ticks) as usize);
        let selected_row = self.step_ui.selected_row;

        let draw_rows = |ui: &mut egui::Ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            // ---- pad names
            let (header, _) = ui.allocate_exact_size(Vec2::new(STEP_HEADER_W, canvas_h), Sense::hover());
            let painter = ui.painter_at(header);
            painter.rect_filled(header, 0.0, EG_VOID);
            for (row, (note, name, muted)) in pads.iter().enumerate() {
                let y = header.top() + row as f32 * row_h;
                let name_rect = Rect::from_min_size(Pos2::new(header.left(), y),
                    Vec2::new(STEP_HEADER_W - 146.0, row_h - 1.0));
                let response = ui.interact(name_rect, egui::Id::new(("step_pad", track_id, row)), Sense::click_and_drag())
                    .help("PAD", format!("pad {} · {name} · note {note}. click to hear it and to show its velocities.", row + 1));
                let selected = row == selected_row;
                painter.rect_filled(name_rect, 0.0, if selected { EG_EMBER_LO } else { EG_CARBON });
                painter.rect_filled(Rect::from_min_size(name_rect.min, Vec2::new(3.0, name_rect.height())),
                    0.0, if selected { EG_EMBER } else { EG_LINE2 });
                let short: String = name.to_uppercase().chars().take(14).collect();
                painter.text(Pos2::new(name_rect.left() + 8.0, name_rect.center().y), egui::Align2::LEFT_CENTER,
                    short, eg_mono(9.0), if *muted { EG_SMOKE } else if selected { EG_BONE } else { EG_ASH });
                if response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
                    self.step_ui.selected_row = row;
                    if self.step_ui.audition.is_none() {
                        self.step_ui.audition = self.start_audition_note_velocity(*note, STEP_VELOCITY);
                    }
                }
                let initial_gain = bank_pads[row].gain;
                let mut gain = initial_gain;
                let mut knob_ui = ui.new_child(egui::UiBuilder::new().id_salt(("step-pad-gain", row))
                    .max_rect(Rect::from_min_size(Pos2::new(header.right() - 140.0, y), Vec2::splat(row_h))));
                step_pad_gain_knob(&mut knob_ui, name, &mut gain, row_h - 6.0);
                if gain != initial_gain {
                    pad_gain_change = Some((row, gain));
                }
                painter.text(Pos2::new(header.right() - 94.0, y + row_h * 0.5), egui::Align2::RIGHT_CENTER,
                    format!("{:.0}%", gain * 100.0), eg_mono(7.5), EG_ASH);
                let mut key_ui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(
                    Pos2::new(header.right() - 24.0, y + 1.0), Vec2::new(22.0, row_h - 2.0))));
                let pitch = *note;
                for (odd, label, x) in [(false, "ON", 90.0_f32), (true, "OFF", 58.0)] {
                    let width = if odd { 30.0 } else { 28.0 };
                    let mut half_ui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(
                        Pos2::new(header.right() - x, y + 1.0), Vec2::new(width, row_h - 2.0))));
                    let lit = half_fill_matches(&notes, pitch, step_ticks, clip_ticks, odd);
                    let (title, body) = if odd {
                        ("HALF FILL · OFF-BEAT", format!("fill {name} on every other step, 2 4 6 8 (1 off, 1 on). replaces this pad's notes. click again to clear."))
                    } else {
                        ("HALF FILL · ON-BEAT", format!("fill {name} on every other step, 1 3 5 7 (1 on, 1 off). replaces this pad's notes. click again to clear."))
                    };
                    if eg_key(&mut half_ui, ("step-half", row, odd), Vec2::new(width, (row_h - 3.0).max(10.0)), label, lit, EgKeyStyle::Toggle)
                        .help(title, body).clicked() {
                        half_fill = Some((row, odd));
                    }
                }
                if eg_key(&mut key_ui, ("step-mute", row), Vec2::new(22.0, (row_h - 3.0).max(10.0)), "M", *muted, EgKeyStyle::Toggle)
                    .help("MUTE PAD", "silence or restore this pad (the same mute as the drum rack's pad menu).").clicked() {
                    mute_pad = Some(row);
                }
            }
            let vel_rect = Rect::from_min_size(Pos2::new(header.left(), header.top() + rows as f32 * row_h + STEP_VEL_GAP),
                Vec2::new(STEP_HEADER_W - 4.0, STEP_VEL_H));
            painter.rect_filled(vel_rect, 0.0, EG_CARBON);
            eg_label(&painter, vel_rect.left_top() + Vec2::new(8.0, 10.0), egui::Align2::LEFT_CENTER, "VELOCITY", EG_ASH);
            let selected_name: String = pads[selected_row].1.to_uppercase().chars().take(14).collect();
            painter.text(vel_rect.left_top() + Vec2::new(8.0, 26.0), egui::Align2::LEFT_CENTER,
                selected_name, eg_mono(9.0), EG_EMBER);
            help_at(ui, vel_rect, "VELOCITY", "velocities of the selected pad's steps. drag across the bars to set them.");

            // ---- grid + velocity strip
            let scroll = egui::ScrollArea::horizontal()
                .id_salt(("step_scroll", clip.id))
                .scroll_source(egui::scroll_area::ScrollSource::SCROLL_BAR | egui::scroll_area::ScrollSource::MOUSE_WHEEL)
                .auto_shrink([false, true]);
            scroll.show(ui, |ui| {
                let width = steps as f32 * cell_w;
                let (rect, response) = ui.allocate_exact_size(Vec2::new(width, canvas_h), Sense::click_and_drag());
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, 0.0, EG_VOID);
                let geometry = StepGeometry {
                    origin: rect.min, cell_w, row_h, rows, steps, step_ticks,
                    vel_top: rect.top() + rows as f32 * row_h + STEP_VEL_GAP,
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
                    response.context_menu(|ui| self.step_performance_menu(ui, clip.id, &notes, step_ticks));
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
                                let pitch = pads[row].0;
                                let start = step as i64 * step_ticks;
                                let op = if modifiers.shift {
                                    StepOp::Accent
                                } else if step_cell(&notes, pitch, start, step_ticks, clip_ticks) == StepCell::Empty {
                                    StepOp::Set(STEP_VELOCITY)
                                } else {
                                    StepOp::Clear
                                };
                                self.step_ui.selected_row = row;
                                let changed = self.step_edit(clip.id, pitch, start, step_ticks, op);
                                self.step_ui.paint = Some(StepPaint {
                                    clip: clip.id, op, visited: [(row, step)].into_iter().collect(),
                                    last_cell: (row, step), changed,
                                });
                            } else if strip.contains(pos) {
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

        if let Some((row, gain)) = pad_gain_change {
            self.edit_drum_rack(track_id, false, |rack| {
                if let Some(pad) = rack.pad_mut(bank, row) {
                    pad.gain = gain;
                }
            });
            if bank == DrumBank::A
                && let Some(uid) = self.project.tracks.iter().find(|track| track.id == track_id)
                    .and_then(|track| track.instrument.as_ref()).map(|instrument| instrument.uid)
                && let Some(info) = daw_core::rack_params::DrumField::Gain.info(row)
            {
                self.automation_knob_change(track_id,
                    AutomationTarget::DeviceParam { device_uid: uid, param: info.index },
                    info.normalize(gain));
            }
        }
        if let Some((row, odd)) = half_fill {
            let step_ticks = self.step_ui.duration.ticks();
            if self.step_half_fill(clip.id, pads[row].0, step_ticks, odd) {
                self.step_ui.selected_row = row;
                self.restart_for_edit();
            }
        }
        if let Some(row) = mute_pad {
            self.edit_drum_rack(track_id, false, |rack| {
                if let Some(pad) = rack.pad_mut(bank, row) {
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
    fn finish_step_gestures(&mut self, pointer_down: bool) {
        if pointer_down {
            return;
        }
        if let Some(held) = self.step_ui.audition.take() {
            self.stop_audition_note(held);
        }
        let painted = self.step_ui.paint.take().is_some_and(|paint| paint.changed);
        let velocity = self.step_ui.vel_drag.take().is_some_and(|(_, changed)| changed);
        if painted || velocity {
            self.dirty = true;
            self.restart_for_edit();
        }
    }
}

#[cfg(test)]
mod step_sequencer_tests {
    use super::*;
    use egui::{Event, PointerButton, RawInput};

    /// A studio with a DRUM RACK track holding one empty two-bar clip,
    /// selected and shown in the bottom editor.
    fn drum_studio() -> (Studio, egui::Context, u64, u64) {
        let ctx = eg_test_context();
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.load_native_device(None, DRUM_RACK_BANK);
        let track_id = studio.selected_track.unwrap();
        let clip_id = 77_001;
        let track = studio.project.track_mut(track_id).unwrap();
        track.clips.push(Clip {
            id: clip_id,
            start: MusicalTime::from_ticks(0),
            duration: MusicalTime::from_ticks(8 * PPQ),
            kind: ClipKind::Midi(MidiClip::default()),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        studio.select_arrangement_clip(track_id, clip_id, false, false);
        studio.history.observe(&mut studio.project, EditorSelection::default(), false);
        (studio, ctx, track_id, clip_id)
    }

    fn frame(ctx: &egui::Context, studio: &mut Studio, events: Vec<Event>, modifiers: egui::Modifiers) {
        let _ = ctx.run(RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 600.0))),
            events,
            modifiers,
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let (track_id, clip) = studio.selected_clip_pair()
                    .map(|(track, clip)| (track.id, clip.clone())).unwrap();
                studio.step_editor(ui, track_id, &clip);
            });
        });
    }

    fn button(pos: Pos2, pressed: bool, modifiers: egui::Modifiers) -> Event {
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
    }

    fn click(ctx: &egui::Context, studio: &mut Studio, pos: Pos2, modifiers: egui::Modifiers) {
        frame(ctx, studio, vec![Event::PointerMoved(pos)], modifiers);
        frame(ctx, studio, vec![button(pos, true, modifiers)], modifiers);
        frame(ctx, studio, vec![button(pos, false, modifiers)], modifiers);
        frame(ctx, studio, vec![], modifiers);
    }

    fn notes(studio: &Studio, clip_id: u64) -> Vec<MidiNote> {
        let clip = studio.project.tracks.iter().flat_map(|t| t.all_clips())
            .find(|c| c.id == clip_id).unwrap();
        let ClipKind::Midi(midi) = &clip.kind else { panic!("midi clip") };
        midi.notes.clone()
    }

    fn observe(studio: &mut Studio) {
        studio.history.observe(&mut studio.project, EditorSelection::default(), false);
    }

    #[test]
    fn batched_step_bank_click_counts_once_for_change_and_same_value() {
        use egui::{Event, PointerButton, Pos2, RawInput};

        fn text_centers(output: &egui::FullOutput, label: &str) -> Vec<Pos2> {
            let mut found = Vec::new();
            let mut stack: Vec<&egui::epaint::Shape> =
                output.shapes.iter().map(|clipped| &clipped.shape).collect();
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                        found.push(text.pos + text.galley.size() / 2.0);
                    }
                    egui::epaint::Shape::Vec(children) => stack.extend(children.iter()),
                    _ => {}
                }
            }
            found
        }

        let (mut studio, ctx, _, _) = drum_studio();
        let draw = |studio: &mut Studio, events: Vec<Event>| -> egui::FullOutput {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        Pos2::ZERO,
                        Vec2::new(1400.0, 600.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let (track_id, clip) = studio
                            .selected_clip_pair()
                            .map(|(track, clip)| (track.id, clip.clone()))
                            .unwrap();
                        studio.step_editor(ui, track_id, &clip);
                    });
                },
            )
        };
        let button = |pos: Pos2, pressed: bool| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let click_split = |studio: &mut Studio, pos: Pos2| {
            let _ = draw(studio, vec![Event::PointerMoved(pos)]);
            let _ = draw(studio, vec![button(pos, true)]);
            let _ = draw(studio, vec![button(pos, false)]);
        };
        let click_batched = |studio: &mut Studio, pos: Pos2| {
            let _ = draw(
                studio,
                vec![
                    Event::PointerMoved(pos),
                    button(pos, true),
                    button(pos, false),
                ],
            );
        };

        let output = draw(&mut studio, vec![]);
        let bank_a = text_centers(&output, "bank A")[0];
        click_split(&mut studio, bank_a);
        let popup = draw(&mut studio, vec![]);
        let d_items = text_centers(&popup, "bank D");
        let bank_d = *d_items.iter().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
        let nav_before = studio.library.pad_load.selection_nav;
        click_batched(&mut studio, bank_d);
        assert_eq!(studio.drum_ui.bank, DrumBank::D);
        assert_eq!(
            studio.library.pad_load.selection_nav,
            nav_before + 1,
            "one-frame batched bank selection counts once"
        );

        let output = draw(&mut studio, vec![]);
        let bank_d_button = text_centers(&output, "bank D")[0];
        click_split(&mut studio, bank_d_button);
        let popup = draw(&mut studio, vec![]);
        let d_items = text_centers(&popup, "bank D");
        let current_d = *d_items.iter().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
        let nav_before = studio.library.pad_load.selection_nav;
        click_batched(&mut studio, current_d);
        assert_eq!(studio.drum_ui.bank, DrumBank::D);
        assert_eq!(
            studio.library.pad_load.selection_nav,
            nav_before + 1,
            "batched same-value bank click counts once"
        );
    }

    #[test]
    fn explicit_step_grid_bank_click_advances_shared_pad_navigation() {
        use egui::{Event, PointerButton, Pos2, RawInput};

        fn text_centers(output: &egui::FullOutput, label: &str) -> Vec<Pos2> {
            let mut found = Vec::new();
            let mut stack: Vec<&egui::epaint::Shape> =
                output.shapes.iter().map(|clipped| &clipped.shape).collect();
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::epaint::Shape::Text(text) if text.galley.text() == label => {
                        found.push(text.pos + text.galley.size() / 2.0);
                    }
                    egui::epaint::Shape::Vec(children) => stack.extend(children.iter()),
                    _ => {}
                }
            }
            found
        }

        let (mut studio, ctx, _, _) = drum_studio();
        let draw = |studio: &mut Studio, events: Vec<Event>| -> egui::FullOutput {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        Pos2::ZERO,
                        Vec2::new(1400.0, 600.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let (track_id, clip) = studio
                            .selected_clip_pair()
                            .map(|(track, clip)| (track.id, clip.clone()))
                            .unwrap();
                        studio.step_editor(ui, track_id, &clip);
                    });
                },
            )
        };
        let button = |pos: Pos2, pressed: bool| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let click = |studio: &mut Studio, pos: Pos2| {
            let _ = draw(studio, vec![Event::PointerMoved(pos)]);
            let _ = draw(studio, vec![button(pos, true)]);
            let _ = draw(studio, vec![button(pos, false)]);
        };

        let _ = draw(&mut studio, vec![]);
        let _ = draw(&mut studio, vec![]);
        assert_eq!(studio.library.pad_load.selection_nav, 0);
        let output = draw(&mut studio, vec![]);
        let bank_button = text_centers(&output, "bank A")[0];
        click(&mut studio, bank_button);
        let popup = draw(&mut studio, vec![]);
        let d_items = text_centers(&popup, "bank D");
        assert!(!d_items.is_empty(), "step bank picker popup is visible");
        let bank_d = *d_items.iter().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
        click(&mut studio, bank_d);
        assert_eq!(studio.drum_ui.bank, DrumBank::D);
        assert_eq!(studio.library.pad_load.selection_nav, 1);
        let output = draw(&mut studio, vec![]);
        assert_eq!(
            studio.library.pad_load.selection_nav, 1,
            "shared bank assignment on stable step frames is not navigation"
        );

        // Same-value bank click still counts as explicit navigation.
        let bank_button = text_centers(&output, "bank D")[0];
        click(&mut studio, bank_button);
        let popup = draw(&mut studio, vec![]);
        let d_items = text_centers(&popup, "bank D");
        let current_d = *d_items.iter().max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
        click(&mut studio, current_d);
        assert_eq!(studio.drum_ui.bank, DrumBank::D);
        assert_eq!(studio.library.pad_load.selection_nav, 2);

        // Ordinary step-cell edits are not pad/bank selection navigation.
        let geometry = studio.step_ui.geometry;
        let cell = geometry.cell_center(0, 0);
        let nav = studio.library.pad_load.selection_nav;
        let _ = draw(&mut studio, vec![Event::PointerMoved(cell)]);
        let _ = draw(&mut studio, vec![button(cell, true)]);
        let _ = draw(&mut studio, vec![button(cell, false)]);
        let _ = draw(&mut studio, vec![]);
        assert_eq!(studio.library.pad_load.selection_nav, nav);
    }

    #[test]
    fn drum_sequencer_tab_shares_notes_and_respects_multi_frozen_and_session_targets() {
        let (mut studio, ctx, track, clip) = drum_studio();
        studio.clear_arrangement_selection();
        let original = studio.project.clone();
        studio.select_detail_tab(Detail::DrumSequencer, false);
        assert!(studio.drum_entry() == DrumEntry::ChooseClip);
        assert_eq!(studio.project, original);

        studio.select_arrangement_clip(track, clip, false, false);
        studio.select_detail_tab(Detail::DrumSequencer, false);
        assert_eq!(studio.displayed_detail(), Detail::DrumSequencer);
        let before_navigation = studio.project.clone();
        studio.dirty = false;
        studio.select_detail_tab(Detail::Channel, true);
        studio.select_detail_tab(Detail::Mixer, false);
        studio.select_detail_tab(Detail::Clip, false);
        assert_eq!(studio.displayed_detail(), Detail::Clip);
        studio.select_detail_tab(Detail::DrumSequencer, false);
        assert_eq!(studio.displayed_detail(), Detail::DrumSequencer);
        assert_eq!(studio.project, before_navigation, "cycling editors is view-only");
        assert!(!studio.dirty);
        studio.select_detail_tab(Detail::Channel, true);
        studio.select_detail_tab(Detail::Clip, true);
        assert_eq!(studio.displayed_detail(), Detail::Clip);
        assert_eq!(studio.project, before_navigation, "entering from Channel is view-only");
        studio.select_detail_tab(Detail::DrumSequencer, false);
        let before_hits = notes(&studio, clip);
        let geometry_frame = |studio: &mut Studio, events, modifiers| {
            ctx.run(RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
                events,
                modifiers,
                ..Default::default()
            }, |ctx| studio.detail_panel(ctx))
        };
        geometry_frame(&mut studio, vec![], egui::Modifiers::NONE);
        let output = geometry_frame(&mut studio, vec![], egui::Modifiers::NONE);
        let tab = |label| output.shapes.iter().find_map(|clipped| {
            if let egui::Shape::Text(text) = &clipped.shape
                && text.galley.text() == label
            {
                Some(text.visual_bounding_rect().center())
            } else {
                None
            }
        }).unwrap();
        let piano = tab("PIANO ROLL / CLIP");
        let drum = tab("DRUM SEQUENCER");
        let channel = tab("CHANNEL");
        assert!(piano.x < drum.x && drum.x < channel.x);
        assert!((piano.y - drum.y).abs() < 3.0 && (drum.y - channel.y).abs() < 3.0);

        let grid = studio.step_ui.geometry;
        for (step, modifiers) in [(0, egui::Modifiers::NONE), (2, egui::Modifiers::SHIFT)] {
            let at = grid.cell_center(0, step);
            geometry_frame(&mut studio, vec![Event::PointerMoved(at), button(at, true, modifiers)], modifiers);
            geometry_frame(&mut studio, vec![button(at, false, modifiers)], modifiers);
        }
        let edited = notes(&studio, clip);
        assert_eq!(edited.len(), before_hits.len() + 2);
        assert!(edited[0].velocity < edited[1].velocity);
        studio.select_detail_tab(Detail::Clip, false);
        assert_eq!(studio.piano_editable_clip().map(|clip| clip.id), Some(clip));
        studio.select_detail_tab(Detail::DrumSequencer, false);
        assert_eq!(notes(&studio, clip), edited);

        let first = studio.project.tracks.iter().find(|t| t.id == track).unwrap().clips[0].id;
        studio.select_arrangement_clip(track, first, true, false);
        studio.select_detail_tab(Detail::DrumSequencer, false);
        assert!(studio.drum_entry() == DrumEntry::Multiple);
        assert!(studio.piano_editable_clip().is_none());

        studio.select_arrangement_clip(track, clip, false, false);
        let track_data = studio.project.track_mut(track).unwrap();
        track_data.frozen = Some(daw_core::FrozenRender { path: "frozen.wav".into(), frames: 48_000 });
        let mut session_clip = track_data.clips.iter().find(|item| item.id == clip).unwrap().clone();
        session_clip.id = clip + 1;
        assert!(studio.drum_entry() == DrumEntry::Frozen(track));
        studio.select_detail_tab(Detail::DrumSequencer, false);
        assert!(studio.project.track_mut(track).unwrap().frozen.is_some());
        assert_eq!(notes(&studio, clip), edited);

        studio.view = View::Session;
        let scene = studio.project.session.as_ref().unwrap().scenes[0];
        studio.selected_clip = Some(session_clip.id);
        studio.project.track_mut(track).unwrap().session_slots.insert(scene, session_clip);
        studio.show_clip_envelopes = true;
        studio.detail = Detail::Clip;
        assert_eq!(studio.displayed_detail(), Detail::Clip);
        studio.select_detail_tab(Detail::DrumSequencer, false);
        assert_eq!(studio.displayed_detail(), Detail::DrumSequencer);
        assert!(!studio.show_clip_envelopes);
        assert_eq!(notes(&studio, clip + 1), edited);
    }

    #[test]
    fn a_new_drum_clip_opens_in_steps_and_remembers_piano() {
        let (mut studio, _, _, clip_id) = drum_studio();
        let clip = studio.selected_clip_pair().unwrap().1.clone();
        assert!(studio.clip_shows_steps(&clip), "DRUM RACK clips default to STEPS");
        studio.set_clip_step_view(clip_id, false);
        let clip = studio.selected_clip_pair().unwrap().1.clone();
        assert!(!studio.clip_shows_steps(&clip));
        // The choice is saved with the clip; old clips load without it.
        let ClipKind::Midi(midi) = &clip.kind else { unreachable!() };
        let json = serde_json::to_string(midi).unwrap();
        assert!(json.contains("step_view"), "{json}");
        let old: MidiClip = serde_json::from_str(r#"{"notes":[]}"#).unwrap();
        assert_eq!(old.step_view, None);
        assert!(!serde_json::to_string(&MidiClip::default()).unwrap().contains("step_view"));
        // A clip on a plain MIDI track never shows steps.
        let mut plain = Studio::with_sample_rate(48_000);
        let any_midi = plain.project.tracks.iter().flat_map(|t| t.clips.iter())
            .find(|c| matches!(c.kind, ClipKind::Midi(_))).cloned().unwrap();
        plain.view = View::Arrangement;
        assert!(!plain.clip_shows_steps(&any_midi));
    }

    #[test]
    fn toggle_adds_one_note_removes_it_and_each_is_one_undo_step() {
        let (mut studio, ctx, _, clip_id) = drum_studio();
        let none = egui::Modifiers::NONE;
        frame(&ctx, &mut studio, vec![], none);
        let geometry = studio.step_ui.geometry;
        assert_eq!(geometry.step_ticks, PPQ / 4, "1/16 by default");
        assert_eq!(geometry.steps, 32, "two bars of 1/16");
        // Row 3 (pad 3, note 38), step 5.
        click(&ctx, &mut studio, geometry.cell_center(2, 4), none);
        let added = notes(&studio, clip_id);
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].pitch, 38);
        assert_eq!(added[0].start.ticks(), 4 * PPQ / 4);
        assert_eq!(added[0].duration.ticks(), PPQ / 4);
        assert_eq!(added[0].velocity, STEP_VELOCITY);
        observe(&mut studio);
        click(&ctx, &mut studio, geometry.cell_center(2, 4), none);
        assert!(notes(&studio, clip_id).is_empty(), "second click removes it");
        observe(&mut studio);
        let nothing = EditorSelection::default();
        studio.history.undo(&mut studio.project, nothing.clone());
        assert_eq!(notes(&studio, clip_id), added, "undo restores the note");
        studio.history.undo(&mut studio.project, nothing.clone());
        assert!(notes(&studio, clip_id).is_empty(), "undo removes the added note");
        studio.history.redo(&mut studio.project, nothing.clone());
        assert_eq!(notes(&studio, clip_id), added);
        studio.history.redo(&mut studio.project, nothing);
        assert!(notes(&studio, clip_id).is_empty());
    }

    #[test]
    fn half_fill_lights_every_other_step_and_a_second_press_clears() {
        let step = PPQ / 4;
        let clip = 16 * step;
        let mut notes = vec![MidiNote { expression: None,
            pitch: 36, start: MusicalTime::from_ticks(3 * step), duration: MusicalTime::from_ticks(step),
            velocity: 90, muted: false, step: Default::default(),
        }, MidiNote { expression: None,
            pitch: 38, start: MusicalTime::from_ticks(0), duration: MusicalTime::from_ticks(step),
            velocity: 90, muted: false, step: Default::default(),
        }];
        assert!(apply_half_fill(&mut notes, 36, step, clip, false, STEP_VELOCITY));
        let mine: Vec<i64> = notes.iter().filter(|n| n.pitch == 36).map(|n| n.start.ticks() / step).collect();
        assert_eq!(mine.len(), 8, "8 of 16 lit");
        assert!(mine.iter().all(|s| s % 2 == 0), "on-beat: steps 1, 3, 5...");
        assert_eq!(notes.iter().filter(|n| n.pitch == 38).count(), 1, "other pads are untouched");
        assert!(half_fill_matches(&notes, 36, step, clip, false) && !half_fill_matches(&notes, 36, step, clip, true));
        // The other variant replaces it with the odd steps.
        assert!(apply_half_fill(&mut notes, 36, step, clip, true, STEP_VELOCITY));
        let mine: Vec<i64> = notes.iter().filter(|n| n.pitch == 36).map(|n| n.start.ticks() / step).collect();
        assert_eq!(mine.len(), 8);
        assert!(mine.iter().all(|s| s % 2 == 1), "off-beat: steps 2, 4, 6...");
        // Pressing it again clears the pad.
        assert!(apply_half_fill(&mut notes, 36, step, clip, true, STEP_VELOCITY));
        assert!(notes.iter().all(|n| n.pitch != 36));
    }

    #[test]
    fn half_fill_keys_in_the_pad_row_fill_the_clip_and_undo_in_one_step() {
        let (mut studio, ctx, _, clip_id) = drum_studio();
        let none = egui::Modifiers::NONE;
        frame(&ctx, &mut studio, vec![], none);
        let g = studio.step_ui.geometry;
        let key_y = g.origin.y + 2.5 * g.row_h;
        // Row 3 (note 38): the ON key, then the OFF key.
        click(&ctx, &mut studio, Pos2::new(g.origin.x - 76.0, key_y), none);
        let on = notes(&studio, clip_id);
        assert_eq!(on.len(), 16, "two bars of 1/16 = 32 steps, half lit");
        assert!(on.iter().all(|n| n.pitch == 38 && (n.start.ticks() / (PPQ / 4)) % 2 == 0));
        observe(&mut studio);
        click(&ctx, &mut studio, Pos2::new(g.origin.x - 43.0, key_y), none);
        assert!(notes(&studio, clip_id).iter().all(|n| (n.start.ticks() / (PPQ / 4)) % 2 == 1));
        observe(&mut studio);
        studio.history.undo(&mut studio.project, EditorSelection::default());
        assert_eq!(notes(&studio, clip_id), on, "one undo step per press");
    }

    #[test]
    fn half_fill_in_six_eight_targets_only_the_active_bank() {
        let (mut studio, ctx, track_id, clip_id) = drum_studio();
        let none = egui::Modifiers::NONE;
        let meter = TimeSignature::new(6, 8).unwrap();
        studio.project.time_signature = meter;
        studio.project.track_mut(track_id).unwrap().clips.iter_mut()
            .find(|clip| clip.id == clip_id).unwrap().duration = MusicalTime::from_ticks(bar_ticks_for(meter));
        frame(&ctx, &mut studio, vec![], none);
        let g = studio.step_ui.geometry;
        assert_eq!(g.steps, 12);
        click(&ctx, &mut studio, g.cell_center(0, 0), none);
        observe(&mut studio);
        let bank_a = notes(&studio, clip_id);
        studio.drum_ui.bank = DrumBank::D;
        frame(&ctx, &mut studio, vec![], none);
        let g = studio.step_ui.geometry;
        let on_key = Pos2::new(g.origin.x - 76.0, g.origin.y + 0.5 * g.row_h);
        click(&ctx, &mut studio, on_key, none);
        let on = notes(&studio, clip_id);
        assert_eq!(on.iter().filter(|n| n.pitch == 84).map(|n| n.start.ticks() / (PPQ / 4)).collect::<Vec<_>>(), vec![0, 2, 4, 6, 8, 10]);
        assert!(on.contains(&bank_a[0]));
        observe(&mut studio);
        click(&ctx, &mut studio, on_key, none);
        assert_eq!(notes(&studio, clip_id), bank_a);
        observe(&mut studio);
        studio.history.undo(&mut studio.project, EditorSelection::default());
        assert_eq!(notes(&studio, clip_id), on);
    }

    #[test]
    fn shift_click_accents_and_paint_over_eight_cells_is_one_undo_step() {
        let (mut studio, ctx, _, clip_id) = drum_studio();
        let none = egui::Modifiers::NONE;
        frame(&ctx, &mut studio, vec![], none);
        let geometry = studio.step_ui.geometry;
        // Paint kick (row 0) over steps 0..8 in one drag.
        frame(&ctx, &mut studio, vec![Event::PointerMoved(geometry.cell_center(0, 0))], none);
        frame(&ctx, &mut studio, vec![button(geometry.cell_center(0, 0), true, none)], none);
        frame(&ctx, &mut studio, vec![Event::PointerMoved(geometry.cell_center(0, 7))], none);
        frame(&ctx, &mut studio, vec![Event::PointerMoved(geometry.cell_center(0, 3))], none);
        let outside = geometry.cell_center(0, 7) - Vec2::new(0.0, geometry.row_h * 2.0);
        frame(&ctx, &mut studio, vec![button(outside, false, none)], none);
        frame(&ctx, &mut studio, vec![], none);
        let painted = notes(&studio, clip_id);
        assert_eq!(painted.len(), 8);
        let mut starts: Vec<i64> = painted.iter().map(|n| n.start.ticks()).collect();
        starts.sort_unstable();
        assert_eq!(starts, (0..8).map(|s| s * PPQ / 4).collect::<Vec<_>>());
        assert!(painted.iter().all(|n| n.pitch == 36));
        observe(&mut studio);
        studio.history.undo(&mut studio.project, EditorSelection::default());
        assert!(notes(&studio, clip_id).is_empty(), "the whole stroke is one undo step");
        studio.history.redo(&mut studio.project, EditorSelection::default());
        // Shift-click on an empty step adds an accent; on a lit step it toggles.
        let shift = egui::Modifiers::SHIFT;
        click(&ctx, &mut studio, geometry.cell_center(1, 12), shift);
        let accent = notes(&studio, clip_id).into_iter().find(|n| n.pitch == 37).unwrap();
        assert_eq!(accent.velocity, STEP_ACCENT);
        click(&ctx, &mut studio, geometry.cell_center(0, 3), shift);
        let kick = notes(&studio, clip_id).into_iter().find(|n| n.pitch == 36 && n.start.ticks() == 3 * PPQ / 4).unwrap();
        assert_eq!(kick.velocity, STEP_ACCENT);
    }

    #[test]
    fn off_grid_notes_show_dim_are_never_moved_and_click_deletes_them() {
        let (mut studio, ctx, track_id, clip_id) = drum_studio();
        let off = MidiNote { expression: None, step: Default::default(), pitch: 42, start: MusicalTime::from_ticks(PPQ / 4 * 6 + 17),
            duration: MusicalTime::from_ticks(30), velocity: 88, muted: false };
        if let Some(clip) = studio.project.track_mut(track_id).unwrap().clips.iter_mut().find(|c| c.id == clip_id)
            && let ClipKind::Midi(midi) = &mut clip.kind {
            midi.notes.push(off.clone());
        }
        let none = egui::Modifiers::NONE;
        frame(&ctx, &mut studio, vec![], none);
        let geometry = studio.step_ui.geometry;
        assert!(matches!(step_cell(&notes(&studio, clip_id), 42, PPQ / 4 * 6, PPQ / 4, 8 * PPQ),
            StepCell::OffGrid { .. }));
        // Unrelated edits (same row, neighbour step; another row same step).
        let hat_row = 42 - 36;
        click(&ctx, &mut studio, geometry.cell_center(hat_row, 5), none);
        click(&ctx, &mut studio, geometry.cell_center(hat_row, 7), none);
        click(&ctx, &mut studio, geometry.cell_center(0, 6), none);
        assert!(notes(&studio, clip_id).contains(&off), "the off-grid hat is untouched");
        assert_eq!(notes(&studio, clip_id).len(), 4);
        // Clicking its cell deletes it, adds nothing.
        click(&ctx, &mut studio, geometry.cell_center(hat_row, 6), none);
        let after = notes(&studio, clip_id);
        assert!(!after.contains(&off));
        assert_eq!(after.len(), 3);
        assert!(!after.iter().any(|n| n.pitch == 42 && (PPQ / 4 * 6..PPQ / 4 * 7).contains(&n.start.ticks())));
    }

    #[test]
    fn grid_1_32_and_1_8_map_clicks_to_the_right_ticks() {
        for (grid, step_ticks, steps) in [(StepDivision::ThirtySecond, PPQ / 8, 64), (StepDivision::Eighth, PPQ / 2, 16)] {
            let (mut studio, ctx, _, clip_id) = drum_studio();
            studio.set_step_division(grid);
            let none = egui::Modifiers::NONE;
            frame(&ctx, &mut studio, vec![], none);
            let geometry = studio.step_ui.geometry;
            assert_eq!(geometry.step_ticks, step_ticks);
            assert_eq!(geometry.steps, steps);
            click(&ctx, &mut studio, geometry.cell_center(1, 5), none);
            let added = notes(&studio, clip_id);
            assert_eq!(added.len(), 1, "{grid:?}");
            assert_eq!(added[0].start.ticks(), 5 * step_ticks, "{grid:?}");
            assert_eq!(added[0].duration.ticks(), step_ticks, "{grid:?}");
            assert_eq!(added[0].pitch, 37);
        }
    }

    #[test]
    fn bank_d_steps_write_only_the_selected_bank_notes() {
        let (mut studio, ctx, _, clip_id) = drum_studio();
        let none = egui::Modifiers::NONE;
        frame(&ctx, &mut studio, vec![], none);
        let cell = studio.step_ui.geometry.cell_center(0, 0);
        click(&ctx, &mut studio, cell, none);
        studio.drum_ui.bank = DrumBank::D;
        frame(&ctx, &mut studio, vec![], none);
        let cell = studio.step_ui.geometry.cell_center(15, 1);
        click(&ctx, &mut studio, cell, none);
        let notes = notes(&studio, clip_id);
        assert_eq!(notes.len(), 2);
        assert!(notes.iter().any(|note| note.pitch == 36 && note.start.ticks() == 0));
        assert!(notes.iter().any(|note| note.pitch == 99 && note.start.ticks() == PPQ / 4));
    }

    #[test]
    fn step_density_is_independent_of_arrangement_grid() {
        let dir = std::env::temp_dir().join(format!("rusty-step-density-{}", std::process::id()));
        let (mut studio, ctx, track_id, clip_id) = drum_studio();
        studio.settings = AppSettings::load(Some(dir.clone()));
        let (migrated, result) = StepDivision::load(&studio.settings, ArrangeGrid::ThirtySecond);
        result.unwrap();
        assert_eq!(migrated, StepDivision::ThirtySecond);

        let clip = studio.project.track_mut(track_id).unwrap().clips.iter_mut()
            .find(|clip| clip.id == clip_id).unwrap();
        clip.duration = MusicalTime::from_ticks(4 * PPQ);
        let before = serde_json::to_vec(&studio.project).unwrap();
        let undo_len = studio.history.undo_len();
        studio.set_step_division(migrated);
        for grid in [ArrangeGrid::Bar, ArrangeGrid::Quarter] {
            studio.grid = grid;
            frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
            assert_eq!(studio.step_ui.geometry.step_ticks, 120);
            assert_eq!(studio.step_ui.geometry.steps, 32);
        }
        let reopened = AppSettings::load(Some(dir.clone()));
        assert_eq!(StepDivision::load(&reopened, ArrangeGrid::Quarter).0, migrated);
        assert_eq!(serde_json::to_vec(&studio.project).unwrap(), before);
        assert_eq!(studio.history.undo_len(), undo_len);

        studio.set_step_division(StepDivision::Sixteenth);
        for (numerator, denominator, columns) in [(4, 4, 16), (6, 8, 12), (7, 8, 14)] {
            let meter = TimeSignature::new(numerator, denominator).unwrap();
            let clip = studio.project.track_mut(track_id).unwrap().clips.iter_mut()
                .find(|clip| clip.id == clip_id).unwrap();
            clip.duration = MusicalTime::from_ticks(bar_ticks_for(meter));
            frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
            assert_eq!(studio.step_ui.geometry.steps, columns);
        }

        write_pref(Some(&dir), StepDivision::FILE, "invalid").unwrap();
        assert_eq!(StepDivision::load(&reopened, ArrangeGrid::Quarter).0, StepDivision::Sixteenth);
        assert_eq!(StepDivision::from_legacy_arrange_grid(ArrangeGrid::Half), StepDivision::Sixteenth);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn velocity_strip_drag_sets_the_selected_pads_steps_in_one_undo_step() {
        let (mut studio, ctx, _, clip_id) = drum_studio();
        let none = egui::Modifiers::NONE;
        frame(&ctx, &mut studio, vec![], none);
        let g = studio.step_ui.geometry;
        click(&ctx, &mut studio, g.cell_center(0, 0), none);
        click(&ctx, &mut studio, g.cell_center(0, 1), none);
        observe(&mut studio);
        assert_eq!(studio.step_ui.selected_row, 0);
        let bottom = g.vel_top + STEP_VEL_H;
        let low = Pos2::new(g.cell_center(0, 0).x, bottom - 4.0);
        frame(&ctx, &mut studio, vec![Event::PointerMoved(low)], none);
        frame(&ctx, &mut studio, vec![button(low, true, none)], none);
        let low2 = Pos2::new(g.cell_center(0, 1).x, bottom - 4.0);
        frame(&ctx, &mut studio, vec![Event::PointerMoved(low2)], none);
        frame(&ctx, &mut studio, vec![button(low2, false, none)], none);
        frame(&ctx, &mut studio, vec![], none);
        let after = notes(&studio, clip_id);
        assert_eq!(after.len(), 2);
        assert!(after.iter().all(|n| n.velocity < 20), "{after:?}");
        observe(&mut studio);
        studio.history.undo(&mut studio.project, EditorSelection::default());
        assert!(notes(&studio, clip_id).iter().all(|n| n.velocity == STEP_VELOCITY), "one undo step");
    }

    #[test]
    fn m_key_mutes_the_drum_rack_pad_and_a_pad_click_selects_its_row() {
        let (mut studio, ctx, track_id, _) = drum_studio();
        let none = egui::Modifiers::NONE;
        frame(&ctx, &mut studio, vec![], none);
        let g = studio.step_ui.geometry;
        let header_right = g.origin.x;
        let muted = |studio: &Studio| studio.project.tracks.iter().find(|t| t.id == track_id)
            .and_then(|t| t.instrument.as_ref()).and_then(|i| i.drum_rack.as_ref())
            .map(|rack| rack.pads[4].muted).unwrap();
        assert!(!muted(&studio));
        click(&ctx, &mut studio, Pos2::new(header_right - 13.0, g.cell_center(4, 0).y), none);
        assert!(muted(&studio), "M mutes pad 5 in the drum rack itself");
        click(&ctx, &mut studio, Pos2::new(header_right - 13.0, g.cell_center(4, 0).y), none);
        assert!(!muted(&studio));
        click(&ctx, &mut studio, Pos2::new(header_right - STEP_HEADER_W + 30.0, g.cell_center(6, 0).y), none);
        assert_eq!(studio.step_ui.selected_row, 6);
        assert!(studio.step_ui.audition.is_none(), "audition ends when the pointer lifts");
    }

    #[test]
    fn step_meter_groups_compound_beats_and_follows_clip_meter_changes() {
        let (mut studio, ctx, track, clip_id) = drum_studio();
        let six_eight = TimeSignature::new(6, 8).unwrap();
        let seven_eight = TimeSignature::new(7, 8).unwrap();
        let four_four = TimeSignature::new(4, 4).unwrap();
        let step = StepDivision::Sixteenth.ticks();
        assert_eq!(step_group_ticks(six_eight) / step, 6);
        assert_eq!(step_group_ticks(seven_eight) / step, 2);
        assert_eq!(step_group_ticks(four_four) / step, 4);
        studio.project.time_signature = six_eight;
        studio.project.meter_changes = vec![(1, seven_eight)];
        let clip = studio.project.track_mut(track).unwrap().clips.iter_mut()
            .find(|clip| clip.id == clip_id).unwrap();
        clip.start = MusicalTime::ZERO;
        clip.duration = MusicalTime::from_ticks(bar_ticks_for(six_eight) + bar_ticks_for(seven_eight));
        let clip = clip.clone();
        let (timeline, origin, _) = studio.step_meter_timeline(track, &clip);
        assert_eq!(timeline.bar_at_tick(origin).2, six_eight);
        assert_eq!(timeline.bar_at_tick(origin + 12 * step).2, seven_eight);
        frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
        assert_eq!(studio.step_ui.geometry.steps, 26);
    }

    #[test]
    fn repeat_step_records_ordinary_notes_restoreable_in_one_undo() {
        let (mut studio, _, _, clip) = drum_studio();
        let step = StepDivision::Sixteenth.ticks();
        assert!(studio.step_edit(clip, 36, 0, step, StepOp::Set(88)));
        assert!(studio.step_edit(clip, 37, 0, step, StepOp::Set(113)));
        observe(&mut studio);
        let before = notes(&studio, clip);
        assert!(studio.repeat_step_hit(clip, 36, 0, step, 3));
        assert!(!studio.repeat_step_hit(clip, 36, 0, step, 2));
        let result = notes(&studio, clip);
        assert_eq!(result.iter().filter(|n| n.pitch == 36).map(|n| n.start.ticks()).collect::<Vec<_>>(),
            [0, step / 3, 2 * step / 3]);
        assert_eq!(result.iter().find(|n| n.pitch == 37), before.iter().find(|n| n.pitch == 37));
        let json = daw_core::project_to_json(&studio.project, true).unwrap();
        let restored = daw_core::load_project_bytes(&json).unwrap().project;
        let restored_clip = restored.tracks.iter().flat_map(|track| track.all_clips())
            .find(|candidate| candidate.id == clip).unwrap();
        let ClipKind::Midi(midi) = &restored_clip.kind else { panic!("expected MIDI clip") };
        assert_eq!(midi.notes, result);
        observe(&mut studio);
        studio.history.undo(&mut studio.project, EditorSelection::default());
        assert_eq!(notes(&studio, clip), before);
    }

    #[test]
    fn step_bar_palette_follows_musical_bars_across_meters_and_scroll() {
        let four = TimeSignature::new(4, 4).unwrap();
        let three = TimeSignature::new(3, 4).unwrap();
        let six = TimeSignature::new(6, 8).unwrap();
        let five = TimeSignature::new(5, 4).unwrap();
        let timeline = daw_core::meter::MeterTimeline::new(four, &[(2, three), (4, six), (6, five)]);
        let origin = timeline.start_tick(1).unwrap() + PPQ;
        let first = timeline.bar_at_tick(origin).0;
        assert_eq!(first, 1);
        for bar_count in [1, 4, 5, 6, 9] {
            let partial_end = timeline.start_tick(first + bar_count - 1).unwrap() + PPQ / 2;
            let end = partial_end.max(origin + PPQ / 2);
            for division in [StepDivision::Eighth, StepDivision::Sixteenth, StepDivision::ThirtySecond] {
                let step = division.ticks();
                let colors = (origin..end).step_by(step as usize)
                    .map(|tick| step_bar_color(timeline.bar_at_tick(tick).0 - first))
                    .collect::<Vec<_>>();
                let scrolled = colors.len() / 2;
                let tick = origin + scrolled as i64 * step;
                assert_eq!(colors[scrolled], step_bar_color(timeline.bar_at_tick(tick).0 - first));
                assert_eq!(colors[0], step_bar_color(0));
                assert_eq!(*colors.last().unwrap(), step_bar_color(bar_count - 1));
            }
        }
        let colors = (0..6).map(step_bar_color).collect::<Vec<_>>();
        for (index, color) in colors.iter().enumerate() {
            assert!(!colors[..index].contains(color));
        }
        assert_eq!(step_bar_color(6), step_bar_color(0));
        assert_ne!(step_bar_color(6), step_bar_color(5));
    }

    #[test]
    fn fast_reverse_erase_preserves_other_banks_and_untouched_step_settings() {
        let (mut studio, ctx, _, clip) = drum_studio();
        studio.drum_ui.bank = DrumBank::D;
        let bank_d = DrumBank::D.note(0).unwrap();
        let other_bank = DrumBank::A.note(0).unwrap();
        let step = StepDivision::Sixteenth.ticks();
        for index in 0..=7 {
            let at = index * step;
            assert!(studio.step_edit(clip, bank_d, at, step, StepOp::Set(70)));
            studio.set_step_performance(clip, bank_d, at, daw_core::StepPerformance {
                probability: 64, offset_ticks: -19, ..Default::default()
            });
        }
        assert!(studio.step_edit(clip, other_bank, 3 * step, step, StepOp::Set(113)));
        observe(&mut studio);
        let before = notes(&studio, clip);
        let none = egui::Modifiers::NONE;
        frame(&ctx, &mut studio, vec![], none);
        let geometry = studio.step_ui.geometry;
        let end = geometry.cell_center(0, 6);
        frame(&ctx, &mut studio, vec![Event::PointerMoved(end), button(end, true, none)], none);
        frame(&ctx, &mut studio, vec![Event::PointerMoved(geometry.cell_center(0, 1))], none);
        frame(&ctx, &mut studio, vec![Event::PointerMoved(geometry.cell_center(0, 4))], none);
        let outside = end - Vec2::new(0.0, geometry.row_h * 2.0);
        frame(&ctx, &mut studio, vec![button(outside, false, none)], none);
        observe(&mut studio);
        let expected = before.iter().filter(|note| note.pitch != bank_d ||
            !(step..=6 * step).contains(&note.start.ticks())).cloned().collect::<Vec<_>>();
        assert_eq!(notes(&studio, clip), expected);
        studio.history.undo(&mut studio.project, EditorSelection::default());
        assert_eq!(notes(&studio, clip), before);
    }

    #[test]
    fn step_row_volume_reaches_pad_from_wheel_keys_double_click_and_undo() {
        let (mut studio, ctx, track, _) = drum_studio();
        let none = egui::Modifiers::NONE;
        let shift = egui::Modifiers::SHIFT;
        frame(&ctx, &mut studio, vec![], none);
        let g = studio.step_ui.geometry;
        let pos = Pos2::new(g.origin.x - 132.0, g.cell_center(0, 0).y);
        let wheel = |delta, modifiers| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line, delta: Vec2::new(0.0, delta), modifiers,
        };
        let key = |key, modifiers| Event::Key {
            key, physical_key: None, pressed: true, repeat: false, modifiers,
        };
        let gain = |studio: &Studio| studio.project.tracks.iter().find(|t| t.id == track).unwrap()
            .instrument.as_ref().unwrap().drum_rack.as_ref().unwrap().pads[0].gain;
        let expect = |studio: &Studio, value: f32| assert!((gain(studio) - value).abs() < 0.001,
            "expected {value}, got {}", gain(studio));
        expect(&studio, 1.0);
        frame(&ctx, &mut studio, vec![Event::PointerMoved(pos)], none);
        frame(&ctx, &mut studio, vec![wheel(-1.0, none)], none);
        expect(&studio, 0.98);
        observe(&mut studio);
        studio.history.undo(&mut studio.project, EditorSelection::default());
        expect(&studio, 1.0);
        frame(&ctx, &mut studio, vec![wheel(-1.0, shift)], shift);
        expect(&studio, 0.99);
        click(&ctx, &mut studio, pos, none);
        frame(&ctx, &mut studio, vec![key(egui::Key::ArrowLeft, none)], none);
        expect(&studio, 0.94);
        frame(&ctx, &mut studio, vec![key(egui::Key::ArrowRight, shift)], shift);
        expect(&studio, 0.95);
        frame(&ctx, &mut studio, vec![key(egui::Key::PageDown, none)], none);
        expect(&studio, 0.85);
        frame(&ctx, &mut studio, vec![key(egui::Key::End, none)], none);
        expect(&studio, 1.0);
        frame(&ctx, &mut studio, vec![key(egui::Key::Home, none)], none);
        expect(&studio, 0.0);
        for _ in 0..24 {
            frame(&ctx, &mut studio, vec![], none);
        }
        click(&ctx, &mut studio, pos, none);
        click(&ctx, &mut studio, pos, none);
        expect(&studio, 1.0);
        studio.edit_drum_rack(track, false, |rack| rack.pads[0].gain = 1.50);
        frame(&ctx, &mut studio, vec![key(egui::Key::ArrowRight, none)], none);
        expect(&studio, 1.55);
        frame(&ctx, &mut studio, vec![key(egui::Key::ArrowDown, none)], none);
        expect(&studio, 1.50);
    }

    #[test]
    fn step_detail_scrolls_lower_pads_and_velocity_into_normal_and_short_panels() {
        for height in [420.0, 250.0] {
            let (mut studio, ctx, _, _) = drum_studio();
            studio.detail_height = height;
            studio.detail = Detail::Clip;
            let draw = |studio: &mut Studio, events| {
                let _ = ctx.run(RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                    events,
                    ..Default::default()
                }, |ctx| studio.detail_panel(ctx));
            };
            draw(&mut studio, vec![]);
            let before = studio.step_ui.geometry.vel_top;
            let point = studio.step_ui.geometry.cell_center(1, 1);
            draw(&mut studio, vec![Event::PointerMoved(point)]);
            for _ in 0..7 {
                draw(&mut studio, vec![Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point, delta: Vec2::new(0.0, -180.0),
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
            draw(&mut studio, vec![]);
            let after = studio.step_ui.geometry;
            assert!(after.vel_top < before, "rows must scroll at {height} px: velocity {before} → {}, point {point:?}, panel {:?}", after.vel_top, studio.detail_rect);
            assert!(after.vel_top + STEP_VEL_H <= studio.detail_rect.bottom() + 1.0,
                "velocity lane must be fully reachable at {height} px");
            assert!(after.cell_center(15, 0).y > studio.detail_rect.top(),
                "last pad remains in reach at {height} px");
        }
    }

    #[test]
    fn step_drag_skips_clipped_rows_after_scrolling_and_finishes_on_hidden_release() {
        let (mut studio, ctx, _, clip) = drum_studio();
        let none = egui::Modifiers::NONE;
        studio.detail_height = 250.0;
        studio.select_detail_tab(Detail::DrumSequencer, false);
        let draw = |studio: &mut Studio, events| {
            let _ = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
                    events,
                    ..Default::default()
                },
                |ctx| studio.detail_panel(ctx),
            );
        };

        draw(&mut studio, vec![]);
        let point = studio.step_ui.geometry.cell_center(1, 1);
        draw(&mut studio, vec![Event::PointerMoved(point)]);
        for _ in 0..7 {
            draw(
                &mut studio,
                vec![Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, -180.0),
                    modifiers: none,
                }],
            );
        }
        draw(&mut studio, vec![]);
        let g = studio.step_ui.geometry;
        let start = g.cell_center(15, 0);
        let end = g.cell_center(15, 3);
        let hidden = g.cell_center(0, 4);
        assert!(studio.detail_rect.contains(start));
        assert!(hidden.y < studio.detail_rect.top());

        let undo_before = studio.history.undo_len();
        draw(&mut studio, vec![Event::PointerMoved(start), button(start, true, none)]);
        assert!(studio.step_ui.paint.is_some());
        draw(&mut studio, vec![Event::PointerMoved(hidden)]);
        draw(&mut studio, vec![Event::PointerMoved(end)]);
        draw(&mut studio, vec![button(hidden, false, none)]);
        assert!(studio.step_ui.paint.is_none());
        let painted = notes(&studio, clip);
        assert!(painted.iter().all(|note| note.pitch == 51), "no edits to the hidden pad");
        assert_eq!(
            painted.iter().map(|note| note.start.ticks()).collect::<Vec<_>>(),
            [0, g.step_ticks, 2 * g.step_ticks, 3 * g.step_ticks],
        );

        studio.select_detail_tab(Detail::Clip, false);
        draw(&mut studio, vec![]);
        studio.select_detail_tab(Detail::DrumSequencer, false);
        draw(&mut studio, vec![]);
        assert!(studio.step_ui.paint.is_none());
        assert_eq!(notes(&studio, clip), painted);
        observe(&mut studio); // The detail-panel harness does not run App::update.
        assert_eq!(studio.history.undo_len(), undo_before + 1);
        studio.history.undo(&mut studio.project, EditorSelection::default());
        assert!(notes(&studio, clip).is_empty());
    }

    #[test]
    fn arrangement_step_playhead_follows_external_clock_instead_of_saved_bpm() {
        let (mut studio, _, track, clip) = drum_studio();
        studio.playing = true;
        studio.playback_view = View::Arrangement;
        studio.project.tempo_map = daw_core::TempoMap::new(Tempo::from_bpm(120.0).unwrap());
        studio.adopt_followed_map(daw_core::TempoMap::new(Tempo::from_bpm(60.0).unwrap()));
        studio.playhead_frame = 48_000;
        let clip = studio.project.tracks.iter().find(|candidate| candidate.id == track).unwrap()
            .clips.iter().find(|candidate| candidate.id == clip).unwrap();
        assert_eq!(studio.step_playhead_tick(clip), Some(PPQ));
    }

    #[test]
    fn batched_step_events_preserve_press_intent_through_the_edge_and_focus_loss() {
        let (mut studio, ctx, _, clip) = drum_studio();
        let none = egui::Modifiers::NONE;
        frame(&ctx, &mut studio, vec![], none);
        let g = studio.step_ui.geometry;
        let start = g.cell_center(0, 0);
        let next = g.cell_center(0, 1);
        frame(&ctx, &mut studio, vec![button(next, true, none), button(next, false, none)], none);
        assert_eq!(notes(&studio, clip).len(), 1, "same-frame click toggles");
        let outside = g.cell_center(0, g.steps - 1) + Vec2::new(g.cell_w * 2.0, 0.0);
        frame(&ctx, &mut studio, vec![
            Event::PointerMoved(start), button(start, true, none),
            Event::PointerMoved(next), Event::PointerMoved(outside), button(outside, false, none),
        ], none);
        let result = notes(&studio, clip);
        assert_eq!(result.len(), g.steps, "empty origin paints through the visible edge");
        assert!(studio.step_ui.paint.is_none());
        frame(&ctx, &mut studio, vec![
            Event::PointerMoved(start), button(start, true, none),
            Event::WindowFocused(false), Event::PointerMoved(next),
        ], none);
        assert!(studio.step_ui.paint.is_none());
        assert_eq!(notes(&studio, clip).len(), g.steps - 1);
    }

    #[test]
    fn cancel_or_losing_the_pointer_ends_the_paint_stroke() {
        let (mut studio, ctx, _, clip) = drum_studio();
        studio.drum_ui.bank = DrumBank::D;
        let pitch = DrumBank::D.note(0).unwrap();
        let other = DrumBank::A.note(0).unwrap();
        let step = StepDivision::Sixteenth.ticks();
        assert!(studio.step_edit(clip, pitch, 0, step, StepOp::Set(60)));
        studio.set_step_performance(clip, pitch, 0, daw_core::StepPerformance {
            probability: 42, offset_ticks: 7, ..Default::default()
        });
        assert!(studio.step_edit(clip, other, 2 * step, step, StepOp::Set(90)));
        observe(&mut studio);
        let before = notes(&studio, clip);
        let none = egui::Modifiers::NONE;
        frame(&ctx, &mut studio, vec![], none);
        let geometry = studio.step_ui.geometry;
        let start = geometry.cell_center(0, 2);
        frame(&ctx, &mut studio, vec![Event::PointerMoved(start), button(start, true, none)], none);
        frame(&ctx, &mut studio, vec![Event::PointerMoved(geometry.cell_center(0, 5))], none);
        assert!(studio.step_ui.paint.is_some());
        // Escape ends the stroke even though the button stays down.
        let escape = Event::Key {
            key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: none,
        };
        frame(&ctx, &mut studio, vec![escape], none);
        assert!(studio.step_ui.paint.is_none(), "Escape ends the stroke");
        let after_cancel = notes(&studio, clip);
        frame(&ctx, &mut studio, vec![Event::PointerMoved(geometry.cell_center(0, 8))], none);
        assert_eq!(notes(&studio, clip), after_cancel, "no painting after cancel");
        frame(&ctx, &mut studio, vec![button(geometry.cell_center(0, 8), false, none)], none);
        // The whole cancelled stroke is one undo step.
        studio.history.undo(&mut studio.project, EditorSelection::default());
        assert_eq!(notes(&studio, clip), before);
        // Losing the pointer (it leaves the window) also ends the stroke.
        frame(&ctx, &mut studio, vec![Event::PointerMoved(start), button(start, true, none)], none);
        assert!(studio.step_ui.paint.is_some());
        frame(&ctx, &mut studio, vec![Event::PointerGone], none);
        assert!(studio.step_ui.paint.is_none(), "pointer loss ends the stroke");
    }

    #[test]
    fn seeded_steps_save_reopen_and_match_playback_export() {
        let (mut studio, ctx, track, clip_id) = drum_studio();
        studio.project.metronome_enabled = false;
        studio.drum_ui.bank = DrumBank::D;
        let pitch = DrumBank::D.note(0).unwrap();
        studio.edit_drum_rack(track, true, |rack| {
            rack.pad_mut(DrumBank::D, 0).unwrap().sample = rack.pads[0].sample.clone();
        });
        let step = StepDivision::Sixteenth.ticks();
        for other in &mut studio.project.tracks {
            other.clips.retain(|clip| clip.id == clip_id);
        }
        let mut authored = Vec::new();
        for index in 0..16 {
            let at = index * step;
            assert!(studio.step_edit(clip_id, pitch, at, step, StepOp::Set(110)));
            let performance = daw_core::StepPerformance {
                probability: match index { 0 | 1 => 100, 15 => 0, _ => 70 },
                offset_ticks: if index % 2 == 0 { 30 } else { -30 },
                ..Default::default()
            };
            studio.set_step_performance(clip_id, pitch, at, performance);
            authored.push((at, performance));
        }
        frame(&ctx, &mut studio, vec![], egui::Modifiers::NONE);
        let point = studio.step_ui.geometry.cell_center(0, 1);
        for pressed in [true, false] {
            frame(&ctx, &mut studio, vec![
                Event::PointerMoved(point),
                Event::PointerButton { pos: point, button: PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE },
            ], egui::Modifiers::NONE);
        }
        assert_eq!(studio.step_ui.performance_cell, Some((clip_id, pitch, step)));
        assert_eq!(notes(&studio, clip_id).iter().map(|n| (n.start.ticks(), n.step)).collect::<Vec<_>>(), authored);

        let repeat_pitch = DrumBank::D.note(1).unwrap();
        studio.edit_drum_rack(track, true, |rack| {
            rack.pad_mut(DrumBank::D, 1).unwrap().sample = rack.pads[1].sample.clone();
        });
        let repeat_start = 4 * step;
        assert!(studio.step_edit(clip_id, repeat_pitch, repeat_start, step, StepOp::Set(96)));
        assert!(studio.repeat_step_hit(clip_id, repeat_pitch, repeat_start, step, 3));
        let repeat_frames = |studio: &Studio| studio.compiled_arrangement_schedule().events().iter()
            .filter_map(|(frame, command)| matches!(command, daw_engine::ArrangementAction::Command(EngineCommand::NoteOn { note, .. }) if *note == repeat_pitch)
                .then_some(*frame))
            .collect::<Vec<_>>();
        let repeat_before = repeat_frames(&studio);
        assert_eq!(repeat_before, (0..3).map(|part| studio.tick_to_frame(repeat_start + step * part / 3)).collect::<Vec<_>>());

        let hits = |studio: &Studio| studio.compiled_arrangement_schedule().events().iter()
            .filter_map(|(frame, command)| matches!(command, daw_engine::ArrangementAction::Command(EngineCommand::NoteOn { note, .. }) if *note == pitch)
                .then_some(*frame))
            .collect::<Vec<_>>();
        let before_hits = hits(&studio);
        assert_eq!(&before_hits[..2], &[studio.tick_to_frame(30), studio.tick_to_frame(step - 30)]);
        assert!((3..15).contains(&before_hits.len()), "70% steps produce both hits and rests: {before_hits:?}");
        assert!(before_hits.iter().all(|&frame| frame < studio.tick_to_frame(15 * step - 30)));

        let export = |studio: &mut Studio, schedule: &ArrangementSchedule| {
            let mut pcm = Vec::new();
            let frames = studio.tick_to_frame(16 * step);
            stream_export(studio.compiled_plugin_export_graph().unwrap(), schedule, 0, frames, false, |block| {
                pcm.extend(block.iter().map(|sample| sample.to_bits()));
                Ok(())
            }).unwrap();
            pcm
        };
        let schedule = studio.compiled_arrangement_schedule();
        let before = export(&mut studio, &schedule);
        assert!(before.iter().any(|&sample| f32::from_bits(sample).abs() > 0.05));
        let saved = daw_core::project_to_json(&studio.project, false).unwrap();
        let mut reopened = Studio::with_sample_rate(48_000);
        reopened.view = View::Arrangement;
        reopened.project = daw_core::load_project_bytes(&saved).unwrap().project;
        reopened.set_step_division(StepDivision::Eighth);
        assert_eq!(hits(&reopened), before_hits, "view grid does not retime the song");
        assert_eq!(repeat_frames(&reopened), repeat_before);
        let schedule = reopened.compiled_arrangement_schedule();
        assert_eq!(export(&mut reopened, &schedule), before);

        let mut graph = reopened.compiled_graph_with_live(true).unwrap();
        graph.set_sequencer(ArrangementSequencer::new(&schedule));
        let (mut controller, mut engine) = daw_engine::create_engine(graph);
        controller.seek_arrangement(0, 1).unwrap();
        controller.immediate(EngineCommand::Play).unwrap();
        let mut pcm = [0.0; 256];
        for (index, expected) in before.chunks(pcm.len()).enumerate() {
            if index == 20 || index == 45 {
                let (numerator, denominator) = if index == 20 { (7, 8) } else { (6, 8) };
                assert!(reopened.set_time_signature(numerator, denominator));
                controller.schedule_session_scene(reopened.meter_clock_update().unwrap()).unwrap();
            }
            engine.process_interleaved(&mut pcm[..expected.len()], 2);
            assert!(pcm.iter().zip(expected).all(|(sample, &bits)| sample.to_bits() == bits),
                "playback diverged from export in block {index}");
        }
        assert_eq!(hits(&reopened), before_hits);
    }

    #[test]
    fn step_edit_reaches_the_compiled_schedule() {
        let (mut studio, ctx, track_id, _) = drum_studio();
        let none = egui::Modifiers::NONE;
        frame(&ctx, &mut studio, vec![], none);
        let g = studio.step_ui.geometry;
        let node = Studio::track_midi_node(track_id).unwrap();
        let has_snare_at = |studio: &Studio, step: i64| {
            let frame_at = studio.project.tempo_map
                .sample_frame_at(MusicalTime::from_ticks(step * PPQ / 4), studio.sample_rate).unwrap();
            studio.compiled_arrangement_schedule().events().iter().any(|(at, command)| *at == frame_at
                && matches!(command.engine_command(), Some(EngineCommand::NoteOn { node: n, note: 38, .. }) if n == node))
        };
        assert!(!has_snare_at(&studio, 4));
        click(&ctx, &mut studio, g.cell_center(2, 4), none);
        assert!(has_snare_at(&studio, 4), "the new step is in the compiled schedule");
        // While playing, the edit goes through the piano roll's live path
        // and the running schedule carries the note.
        studio.start_playback();
        if studio.driver.is_none() {
            assert!(std::env::var_os("RUSTIE_REQUIRE_AUDIO").is_none(), "{:?}", studio.error);
            return;
        }
        click(&ctx, &mut studio, g.cell_center(2, 12), none);
        assert!(studio.playing, "a step edit never stops the transport");
        let frame_at = studio.project.tempo_map
            .sample_frame_at(MusicalTime::from_ticks(12 * PPQ / 4), studio.sample_rate).unwrap();
        assert!(studio.schedule.events().iter().any(|(at, command)| *at == frame_at
            && matches!(command.engine_command(), Some(EngineCommand::NoteOn { note: 38, .. }))));
    }
}
