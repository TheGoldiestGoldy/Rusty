// SPDX-License-Identifier: GPL-3.0-or-later
// Pure editing helpers shared by the Arrangement, piano roll and track list.
// Keeping them free of egui state lets the regression tests pin the exact
// behaviour the owner reported (hidden MIDI past a trim, grid choices, track
// reordering, rubber-band selection and keyboard nudges).

/// The part of a MIDI note that is audible and visible inside a clip of
/// `clip_ticks` length, as `(start, end)` in clip-relative ticks. Notes that
/// begin before the clip start (hidden by a left trim) or at/after the clip
/// end, or are empty, return `None`: playback starts notes only inside the
/// clip, so what is drawn matches what is heard. Notes that cross the end are
/// cut at the clip boundary. Trims keep the hidden note data so that
/// extending the clip again reveals it, but nothing outside the clip may be
/// drawn, edited or played.
fn visible_note_span(note: &MidiNote, clip_ticks: i64) -> Option<(i64, i64)> {
    let start = note.start.ticks();
    let end = start.saturating_add(note.duration.ticks());
    if note.duration.ticks() <= 0 || !(0..clip_ticks).contains(&start) {
        return None;
    }
    Some((start, end.min(clip_ticks)))
}

/// Clip length after a piano-roll edit. Only the note the user just touched
/// may grow the clip; notes hidden by an earlier trim must not silently
/// stretch the clip back over the part the user cut away.
fn clip_ticks_after_note_edit(clip_ticks: i64, edited: Option<&MidiNote>) -> i64 {
    edited.map_or(clip_ticks, |note| {
        clip_ticks.max(note.start.ticks().saturating_add(note.duration.ticks()))
    })
}

/// Track REC captures into: the armed Audio/MIDI track, otherwise the
/// selected Audio/MIDI track (which REC then arms), so the transport REC key
/// is never a dead end and no separate "record to" setting is needed.
fn record_target_track(tracks: &[Track], selected: Option<u64>) -> Option<u64> {
    let recordable = |track: &&Track| matches!(track.kind, TrackKind::Audio | TrackKind::Midi);
    // With several armed tracks, the selected armed one takes the take.
    selected
        .filter(|id| tracks.iter().filter(recordable).any(|track| track.id == *id && track.armed))
        .or_else(|| tracks.iter().filter(recordable).find(|track| track.armed).map(|track| track.id))
        .or_else(|| selected.filter(|id| tracks.iter().filter(recordable)
            .any(|track| track.id == *id)))
}

/// Toggle one track's record arm. Audio tracks arm independently, so several
/// inputs can be monitored at once. A MIDI track's arm is exclusive among MIDI
/// tracks, since live MIDI plays (and records) into one instrument.
fn toggle_track_arm(tracks: &mut [Track], id: u64) {
    let Some(kind) = tracks.iter().find(|track| track.id == id).map(|track| track.kind) else {
        return;
    };
    if !matches!(kind, TrackKind::Audio | TrackKind::Midi) {
        return;
    }
    let arm = tracks.iter().any(|track| track.id == id && !track.armed);
    for track in tracks {
        if track.id == id {
            track.armed = arm;
        } else if arm && kind == TrackKind::Midi && track.kind == TrackKind::Midi {
            track.armed = false;
        }
    }
}

/// Arrangement grid spacing, from four bars down to a 1/32 note. Snapping
/// can be turned off separately; the spacing is remembered while it is off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArrangeGrid {
    FourBars,
    TwoBars,
    Bar,
    Half,
    Quarter,
    Eighth,
    Sixteenth,
    ThirtySecond,
    SixtyFourth,
    OneTwentyEighth,
    TwoFiftySixth,
}

const ARRANGE_GRIDS: [ArrangeGrid; 11] = [
    ArrangeGrid::FourBars,
    ArrangeGrid::TwoBars,
    ArrangeGrid::Bar,
    ArrangeGrid::Half,
    ArrangeGrid::Quarter,
    ArrangeGrid::Eighth,
    ArrangeGrid::Sixteenth,
    ArrangeGrid::ThirtySecond,
    ArrangeGrid::SixtyFourth,
    ArrangeGrid::OneTwentyEighth,
    ArrangeGrid::TwoFiftySixth,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditDivision {
    Half,
    Quarter,
    Eighth,
    Sixteenth,
    ThirtySecond,
    SixtyFourth,
    OneTwentyEighth,
    TwoFiftySixth,
}

impl EditDivision {
    const ALL: [Self; 8] = [
        Self::Half,
        Self::Quarter,
        Self::Eighth,
        Self::Sixteenth,
        Self::ThirtySecond,
        Self::SixtyFourth,
        Self::OneTwentyEighth,
        Self::TwoFiftySixth,
    ];

    const fn denominator(self) -> i64 {
        match self {
            Self::Half => 2,
            Self::Quarter => 4,
            Self::Eighth => 8,
            Self::Sixteenth => 16,
            Self::ThirtySecond => 32,
            Self::SixtyFourth => 64,
            Self::OneTwentyEighth => 128,
            Self::TwoFiftySixth => 256,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Half => "1/2",
            Self::Quarter => "1/4",
            Self::Eighth => "1/8",
            Self::Sixteenth => "1/16",
            Self::ThirtySecond => "1/32",
            Self::SixtyFourth => "1/64",
            Self::OneTwentyEighth => "1/128",
            Self::TwoFiftySixth => "1/256",
        }
    }

    const fn ticks(self) -> i64 {
        4 * PPQ / self.denominator()
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|division| division.label() == text)
    }
}

impl ArrangeGrid {
    /// Grid step in ticks. Bar-based steps follow the time signature.
    fn ticks(self, bar_ticks: i64) -> i64 {
        let bar = bar_ticks.max(1);
        match self {
            Self::FourBars => bar.saturating_mul(4),
            Self::TwoBars => bar.saturating_mul(2),
            Self::Bar => bar,
            Self::Half => EditDivision::Half.ticks(),
            Self::Quarter => EditDivision::Quarter.ticks(),
            Self::Eighth => EditDivision::Eighth.ticks(),
            Self::Sixteenth => EditDivision::Sixteenth.ticks(),
            Self::ThirtySecond => EditDivision::ThirtySecond.ticks(),
            Self::SixtyFourth => EditDivision::SixtyFourth.ticks(),
            Self::OneTwentyEighth => EditDivision::OneTwentyEighth.ticks(),
            Self::TwoFiftySixth => EditDivision::TwoFiftySixth.ticks(),
        }
    }

    fn from_division(division: EditDivision) -> Self {
        match division {
            EditDivision::Half => Self::Half,
            EditDivision::Quarter => Self::Quarter,
            EditDivision::Eighth => Self::Eighth,
            EditDivision::Sixteenth => Self::Sixteenth,
            EditDivision::ThirtySecond => Self::ThirtySecond,
            EditDivision::SixtyFourth => Self::SixtyFourth,
            EditDivision::OneTwentyEighth => Self::OneTwentyEighth,
            EditDivision::TwoFiftySixth => Self::TwoFiftySixth,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::FourBars => "4 bars",
            Self::TwoBars => "2 bars",
            Self::Bar => "1 bar",
            Self::Half => EditDivision::Half.label(),
            Self::Quarter => EditDivision::Quarter.label(),
            Self::Eighth => EditDivision::Eighth.label(),
            Self::Sixteenth => EditDivision::Sixteenth.label(),
            Self::ThirtySecond => EditDivision::ThirtySecond.label(),
            Self::SixtyFourth => EditDivision::SixtyFourth.label(),
            Self::OneTwentyEighth => EditDivision::OneTwentyEighth.label(),
            Self::TwoFiftySixth => EditDivision::TwoFiftySixth.label(),
        }
    }

    /// Short label for the top bar's dot-matrix GRID readout.
    fn lcd_label(self) -> &'static str {
        match self {
            Self::FourBars => "4BAR",
            Self::TwoBars => "2BAR",
            Self::Bar => "1BAR",
            other => other.label(),
        }
    }

    /// Word stored in the grid preference file.
    fn key(self) -> &'static str {
        match self {
            Self::FourBars => "4bars",
            Self::TwoBars => "2bars",
            Self::Bar => "bar",
            Self::Half => EditDivision::Half.label(),
            Self::Quarter => EditDivision::Quarter.label(),
            Self::Eighth => EditDivision::Eighth.label(),
            Self::Sixteenth => EditDivision::Sixteenth.label(),
            Self::ThirtySecond => EditDivision::ThirtySecond.label(),
            Self::SixtyFourth => EditDivision::SixtyFourth.label(),
            Self::OneTwentyEighth => EditDivision::OneTwentyEighth.label(),
            Self::TwoFiftySixth => EditDivision::TwoFiftySixth.label(),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        ARRANGE_GRIDS.into_iter().find(|grid| grid.key() == text.trim())
    }

    /// The next finer (`finer`) or coarser spacing; stays put at either end.
    fn step(self, finer: bool) -> Self {
        let index = ARRANGE_GRIDS.iter().position(|grid| *grid == self).unwrap_or(0);
        let next = if finer {
            (index + 1).min(ARRANGE_GRIDS.len() - 1)
        } else {
            index.saturating_sub(1)
        };
        ARRANGE_GRIDS[next]
    }
}

/// Smallest on-screen gap, in points, between drawn grid steps.
const GRID_MIN_PX: f32 = 6.0;

/// How many grid cells to skip between painted dots so painted dots stay at
/// least `GRID_MIN_PX` apart. Paint only: snapping always uses the full
/// quantum of the chosen grid.
fn grid_paint_stride(quantum_ticks: i64, px_per_quarter: f32) -> i64 {
    let cell_px = quantum_ticks.max(1) as f32 * px_per_quarter / PPQ as f32;
    if !cell_px.is_finite() || cell_px <= 0.0 {
        return 1;
    }
    (GRID_MIN_PX / cell_px).ceil().max(1.0) as i64
}

/// Dot positions inside `[first, last]` for the visible `bars` (bar index,
/// start tick, meter): note divisions restart at each real bar start and
/// are thinned by an integer stride; bar-based grids paint no dots (the
/// bar lines are the grid).
fn grid_dot_ticks(
    bars: &[(u64, i64, TimeSignature)],
    grid: ArrangeGrid,
    px_per_quarter: f32,
    first: i64,
    last: i64,
) -> Vec<i64> {
    let mut dots = Vec::new();
    for &(_, start, signature) in bars {
        let length = daw_core::meter::bar_ticks(signature);
        if matches!(grid, ArrangeGrid::FourBars | ArrangeGrid::TwoBars | ArrangeGrid::Bar) {
            continue;
        }
        let quantum = grid.ticks(length);
        let step = quantum.saturating_mul(grid_paint_stride(quantum, px_per_quarter));
        let mut offset = step;
        while offset < length {
            let tick = start.saturating_add(offset);
            if tick > last {
                break;
            }
            if tick >= first {
                dots.push(tick);
            }
            offset += step;
        }
    }
    dots
}

/// Fixed keeps the chosen division at every zoom; Adaptive picks the finest
/// division whose lines stay readable at the current zoom.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum EditorGridMode {
    #[default]
    Fixed,
    Adaptive,
}

impl EditorGridMode {
    const FILE: &str = "arrange-grid-mode";

    fn key(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Adaptive => "adaptive",
        }
    }

    /// Missing or invalid text means Fixed.
    fn parse(text: &str) -> Self {
        match text.trim() {
            "adaptive" => Self::Adaptive,
            _ => Self::Fixed,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Adaptive => "adaptive",
        }
    }

    fn toggled(self) -> Self {
        match self {
            Self::Fixed => Self::Adaptive,
            Self::Adaptive => Self::Fixed,
        }
    }
}

/// Finest note division from `coarsest` down to 1/256 whose neighbouring
/// lines stay at least `GRID_MIN_PX` apart, or `None` when even `coarsest`
/// is too dense.
fn adaptive_note_division(px_per_quarter: f32, coarsest: EditDivision) -> Option<EditDivision> {
    EditDivision::ALL
        .into_iter()
        .filter(|division| division.ticks() <= coarsest.ticks())
        .take_while(|division| division.ticks() as f32 * px_per_quarter / PPQ as f32 >= GRID_MIN_PX)
        .last()
}

/// Where the arrangement grid choice is remembered between sessions.
fn arrange_grid_pref_path() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".config/rustie/arrange-grid")
}

/// The remembered grid, or 1/16 when there is none (always 1/16 in tests).
fn load_arrange_grid() -> ArrangeGrid {
    if cfg!(test) {
        return ArrangeGrid::Sixteenth;
    }
    std::fs::read_to_string(arrange_grid_pref_path())
        .ok()
        .and_then(|text| ArrangeGrid::parse(&text))
        .unwrap_or(ArrangeGrid::Sixteenth)
}

fn save_arrange_grid(grid: ArrangeGrid) {
    let path = arrange_grid_pref_path();
    if !cfg!(test)
        && let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_ok()
    {
        let _ = std::fs::write(path, grid.key());
    }
}

/// A grid choice made in a right-click menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GridChoice {
    Spacing(ArrangeGrid),
    SnapOff,
}

/// "Grid" submenu shared by every Arrangement right-click menu.
fn grid_menu(ui: &mut egui::Ui, current: ArrangeGrid, snap: bool, choice: &mut Option<GridChoice>) {
    ui.separator();
    ui.menu_button(format!("grid · {}", if snap { current.label() } else { "off" }), |ui| { eg_menu_body(ui);
        for grid in ARRANGE_GRIDS {
            if ui.radio(snap && grid == current, grid.label()).clicked() {
                *choice = Some(GridChoice::Spacing(grid));
                ui.close();
            }
        }
        ui.separator();
        if ui.radio(!snap, "snap off").help("SNAP OFF", "turn snapping off. key q toggles it.").clicked() {
            *choice = Some(GridChoice::SnapOff);
            ui.close();
        }
    });
}

/// Round to a grid rooted at a nonnegative origin, breaking ties forward.
fn nearest_edit_grid_tick(tick: i64, origin: i64, quantum: i64) -> i64 {
    let left = tick - (tick - origin) % quantum;
    match left.checked_add(quantum) {
        Some(right) if tick - left >= right - tick => right,
        _ => left,
    }
}

#[test]
fn precision_subdivisions_are_exact() {
    for (division, ticks) in EditDivision::ALL
        .into_iter()
        .zip([1920, 960, 480, 240, 120, 60, 30, 15])
    {
        assert_eq!(division.ticks(), ticks);
        assert_eq!(EditDivision::parse(division.label()), Some(division));
    }
    assert_eq!(EditDivision::parse("1/512"), None);
    assert_eq!(nearest_edit_grid_tick(30, 0, 60), 60);
    assert_eq!(nearest_edit_grid_tick(7, 0, 15), 0);
    assert_eq!(nearest_edit_grid_tick(8, 0, 15), 15);
    assert_eq!(nearest_edit_grid_tick(167, 137, 60), 197);
    assert_eq!(nearest_edit_grid_tick(i64::MAX, 0, 15), i64::MAX - i64::MAX % 15);
}

/// Snap an absolute tick to the nearest grid line (or leave it when off).
#[cfg(test)]
fn snap_to_grid(tick: i64, snap: bool, grid_ticks: i64) -> i64 {
    if !snap {
        return tick.max(0);
    }
    nearest_edit_grid_tick(tick.max(0), 0, grid_ticks.max(1))
}

fn snap_timeline_tick(
    signature: TimeSignature,
    changes: &[(u32, TimeSignature)],
    grid: ArrangeGrid,
    snap: bool,
    tick: i64,
) -> i64 {
    let tick = tick.max(0);
    if !snap {
        return tick;
    }
    let (left, right) = arrangement_grid_bounds(signature, changes, grid, tick);
    if tick - left < right - tick { left } else { right }
}

/// Grid lines bracketing the given tick: the line at or before it and the
/// next one. One lattice for constant and changing meters: note divisions
/// restart at every real bar start (the last cell of a bar may be shorter);
/// bar groups count zero-based global bar indices.
fn arrangement_grid_bounds(
    initial: TimeSignature,
    changes: &[(u32, TimeSignature)],
    grid: ArrangeGrid,
    tick: i64,
) -> (i64, i64) {
    let (bar, offset) = daw_core::meter::bar_and_offset_of_tick(changes, initial, tick);
    let start = tick.saturating_sub(offset);
    let bar_count = match grid {
        ArrangeGrid::FourBars => 4,
        ArrangeGrid::TwoBars => 2,
        ArrangeGrid::Bar => 1,
        _ => {
            let meter = daw_core::meter::meter_at(changes, initial, bar);
            let length = daw_core::meter::bar_ticks(meter);
            let quantum = grid.ticks(length);
            let left = offset / quantum * quantum;
            return (start + left, start.saturating_add((left + quantum).min(length)));
        }
    };
    let first = bar / bar_count * bar_count;
    let bar_start = |bar| daw_core::meter::bar_start_tick(changes, initial, bar);
    (bar_start(first), bar_start(first + bar_count))
}

/// Delta that moves `anchor` (the earliest selected clip) by `raw` ticks and
/// lands it on the grid, so off-grid clips snap onto it instead of keeping
/// their offset.
#[cfg(test)]
fn grid_move_delta(anchor: i64, raw: i64, snap: bool, grid_ticks: i64) -> i64 {
    snap_to_grid(anchor.saturating_add(raw), snap, grid_ticks) - anchor
}

/// Next grid line from `tick` in `direction` (-1 or +1). Off-grid clips land
/// on the adjacent line instead of keeping their offset. Never below zero.
#[cfg(test)]
fn next_grid_tick(tick: i64, direction: i64, grid_ticks: i64) -> i64 {
    let q = grid_ticks.max(1);
    let tick = tick.max(0);
    let target = if direction >= 0 {
        (tick / q).saturating_add(1).saturating_mul(q)
    } else {
        (tick.saturating_add(q - 1) / q).saturating_sub(1).saturating_mul(q)
    };
    target.max(0)
}

/// Destination track for moving a clip from `from` one step up (-1) or down
/// (+1): the nearest track of the same kind, skipping incompatible tracks.
fn adjacent_compatible_track(tracks: &[Track], from: usize, direction: i64) -> Option<usize> {
    let kind = tracks.get(from)?.kind;
    if !matches!(kind, TrackKind::Audio | TrackKind::Midi) {
        return None;
    }
    let mut index = from as i64;
    loop {
        index += direction.signum();
        let track = tracks.get(usize::try_from(index).ok()?)?;
        if track.kind == kind {
            return Some(index as usize);
        }
    }
}

/// Insertion slot (0..=rows) for a dragged track, from the pointer height and
/// each row's vertical span.
fn track_insertion_index(rows: &[(u64, f32, f32)], pointer_y: f32) -> usize {
    rows.iter().filter(|(_, top, bottom)| (top + bottom) * 0.5 < pointer_y).count()
}

/// Move the `moving` tracks (keeping their relative order) so they sit before
/// the track that was at `insert_before` in the current order. Returns true
/// when the order changed.
fn reorder_tracks(tracks: &mut Vec<Track>, moving: &[u64], insert_before: usize) -> bool {
    let before = tracks.iter().map(|track| track.id).collect::<Vec<_>>();
    let insert_before = insert_before.min(tracks.len());
    // Count moving tracks above the slot: removing them shifts the slot up.
    let shift = tracks[..insert_before].iter().filter(|track| moving.contains(&track.id)).count();
    let mut picked = Vec::new();
    let mut index = 0;
    while index < tracks.len() {
        if moving.contains(&tracks[index].id) {
            picked.push(tracks.remove(index));
        } else {
            index += 1;
        }
    }
    let at = (insert_before - shift).min(tracks.len());
    for (offset, track) in picked.into_iter().enumerate() {
        tracks.insert(at + offset, track);
    }
    tracks.iter().map(|track| track.id).ne(before)
}

/// Tracks whose rows a rubber band from `y0` to `y1` touches, top to bottom.
fn tracks_in_band(rows: &[(u64, f32, f32)], y0: f32, y1: f32) -> Vec<u64> {
    let (low, high) = (y0.min(y1), y0.max(y1));
    rows.iter().filter(|(_, top, bottom)| *bottom > low && *top < high)
        .map(|(id, ..)| *id).collect()
}

/// Rubber-band or track-header drag in progress on the Arrangement.
#[derive(Clone, Debug, PartialEq)]
enum ArrangeGesture {
    /// Selected tracks being dragged to a new position.
    MoveTracks(Vec<u64>),
    /// Selection box from this corner.
    Band(Pos2),
}

/// A finished Arrangement gesture, applied after the frame's layout.
enum GestureDone {
    Move(Vec<u64>, usize),
    Band(Vec<u64>, Vec<(u64, u64)>),
}

impl Studio {
    /// Select tracks from a header click. Shift or Ctrl adds or removes one
    /// track; a plain click selects only that track.
    fn click_track_header(&mut self, id: u64, add: bool) {
        if add {
            if let Some(index) = self.selected_tracks.iter().position(|t| *t == id) {
                self.selected_tracks.remove(index);
            } else {
                self.selected_tracks.push(id);
            }
        } else {
            self.selected_tracks = vec![id];
        }
        self.selected_track = Some(id);
        self.master_focus = None;
        self.edit_focus = EditFocus::Channel;
        self.piano_keyboard_focus = false;
        self.piano_note_owned = false;
        self.automation_selected.clear();
    }

    #[cfg(test)]
    fn track_is_selected(&self, id: u64) -> bool {
        self.selected_track == Some(id) || self.selected_tracks.contains(&id)
    }

    /// Finish a header drag: move the dragged tracks to `insert_before`.
    fn finish_track_move(&mut self, moving: &[u64], insert_before: usize) {
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.status = "stop the current take before reordering tracks".into();
            return;
        }
        if reorder_tracks(&mut self.project.tracks, moving, insert_before) {
            self.dirty = true;
            self.status = if moving.len() == 1 { "moved track".into() }
                else { format!("moved {} tracks", moving.len()) };
            self.restart_for_edit();
        }
    }

    /// Finish a rubber band: select the tracks it touched and the clips
    /// inside it.
    fn finish_band_selection(&mut self, tracks: Vec<u64>, clips: Vec<(u64, u64)>, add: bool) {
        if !add {
            self.selected_tracks.clear();
            self.clear_arrangement_selection();
        }
        for id in &tracks {
            if !self.selected_tracks.contains(id) {
                self.selected_tracks.push(*id);
            }
        }
        if let Some(first) = tracks.first() {
            self.selected_track = Some(*first);
        }
        for (track, clip) in clips {
            self.select_arrangement_clip(track, clip, false, true);
        }
        if !tracks.is_empty() {
            self.status = format!("{} track{} selected", self.selected_tracks.len(),
                if self.selected_tracks.len() == 1 { "" } else { "s" });
        }
    }

    /// Arrow-key clip move: one grid step (or one bar with Shift), landing on
    /// the grid when snapping is on. Returns false when nothing is selected.
    fn nudge_selected_clips(&mut self, direction: i64, by_bar: bool) -> bool {
        if self.view != View::Arrangement || self.recorder.is_some() || self.midi_take.is_some() {
            return false;
        }
        let Some(anchor) = self.selected_arrangement_clips()
            .map(|(_, clip)| clip.start.ticks()).min() else { return false };
        let grid = if by_bar { ArrangeGrid::Bar } else { self.effective_arrange_grid() };
        let changes = &self.project.meter_changes;
        let initial = self.project.time_signature;
        let query = if direction < 0 { anchor.saturating_sub(1).max(0) } else { anchor };
        let target = if self.snap {
            let (left, right) = arrangement_grid_bounds(initial, changes, grid, query);
            if direction < 0 { left } else { right }
        } else {
            let (bar, _) = daw_core::meter::bar_and_offset_of_tick(changes, initial, query);
            let meter = daw_core::meter::meter_at(changes, initial, bar);
            let step = grid.ticks(daw_core::meter::bar_ticks(meter));
            anchor.saturating_add(direction.signum() * step).max(0)
        };
        let delta = target - anchor;
        if delta == 0 {
            self.status = "clip is already at the start of the timeline".into();
            return true;
        }
        self.move_arrangement_selection(delta);
        let beats = target as f64 / PPQ as f64;
        self.status = format!("moved clip to beat {:.2}", beats + 1.0);
        true
    }

    /// Arrow up/down: move the selected clips to the nearest track of the
    /// same kind. All clips move or none do.
    fn move_selected_clips_vertically(&mut self, direction: i64) -> bool {
        if self.view != View::Arrangement || self.recorder.is_some() || self.midi_take.is_some() {
            return false;
        }
        let ids: Vec<u64> = self.selected_arrangement_clips().map(|(_, clip)| clip.id).collect();
        if ids.is_empty() {
            return false;
        }
        let mut moves = Vec::new();
        for (index, track) in self.project.tracks.iter().enumerate() {
            for clip in track.clips.iter().filter(|clip| ids.contains(&clip.id)) {
                let Some(to) = adjacent_compatible_track(&self.project.tracks, index, direction)
                    else {
                        self.status = "no track of the same kind in that direction".into();
                        return true;
                    };
                moves.push((clip.id, index, to));
            }
        }
        let tracks = moves.iter().flat_map(|&(_, from, to)| {
            [self.project.tracks[from].id, self.project.tracks[to].id]
        }).collect::<Vec<_>>();
        if !self.arrangement_tracks_unfrozen(tracks) {
            return true;
        }
        for (clip_id, from, to) in moves {
            let tracks = &mut self.project.tracks;
            if let Some(position) = tracks[from].clips.iter().position(|clip| clip.id == clip_id) {
                let clip = tracks[from].clips.remove(position);
                tracks[to].clips.push(clip);
                tracks[to].clips.sort_by_key(|clip| clip.start.ticks());
            }
        }
        if let Some(track) = self.project.tracks.iter()
            .find(|track| track.clips.iter().any(|clip| Some(clip.id) == self.selected_clip)) {
            self.selected_track = Some(track.id);
        }
        self.dirty = true;
        self.restart_for_edit();
        true
    }

    #[cfg(test)]
    fn arrange_grid_ticks(&self) -> i64 {
        self.effective_arrange_grid().ticks(self.bar_ticks())
    }

    /// The Arrangement grid in force: the chosen one when Fixed, or the
    /// finest readable at this zoom (one bar when none) when Adaptive.
    fn effective_arrange_grid(&self) -> ArrangeGrid {
        match self.arrange_grid_mode {
            EditorGridMode::Fixed => self.grid,
            EditorGridMode::Adaptive => adaptive_note_division(self.zoom, EditDivision::Half)
                .map_or(ArrangeGrid::Bar, ArrangeGrid::from_division),
        }
    }

    /// The Piano division in force, as above with Quarter as the fallback.
    fn effective_piano_division(&self) -> EditDivision {
        match self.piano_grid_mode {
            EditorGridMode::Fixed => self.piano_edit_division,
            EditorGridMode::Adaptive => adaptive_note_division(self.piano_zoom, EditDivision::Quarter)
                .unwrap_or(EditDivision::Quarter),
        }
    }

    /// The snap parameters a new Arrangement gesture freezes.
    fn arrange_gesture_snap(&self, scroll_x: f32, time_origin_x: f32) -> EditGestureSnap<ArrangeGrid> {
        EditGestureSnap {
            grid: self.effective_arrange_grid(),
            enabled: self.snap,
            px_per_quarter: self.zoom,
            scroll_x,
            time_origin_x,
        }
    }

    /// The frozen parameters of the gesture in progress, else the live ones.
    fn current_gesture_snap(&self) -> EditGestureSnap<ArrangeGrid> {
        self.clip_gesture_snap.unwrap_or_else(|| self.arrange_gesture_snap(0.0, 0.0))
    }

    /// Cancel an in-progress clip move or trim without committing it.
    fn cancel_clip_gesture(&mut self) {
        self.clip_drag_preview = None;
        self.clip_drag_origin_x = None;
        self.clip_resize_preview = None;
        self.clip_resize_drag = None;
        self.clip_gesture_snap = None;
    }

    fn set_arrange_grid_mode(&mut self, mode: EditorGridMode) {
        if self.arrange_grid_mode == mode {
            return;
        }
        self.arrange_grid_mode = mode;
        if let Err(error) = self.settings.save(EditorGridMode::FILE, mode.key()) {
            self.status = format!("could not save the grid mode: {error}");
        } else {
            self.status = format!("arrangement grid {}", mode.label());
        }
    }

    /// A Piano division picked from the menu. Legacy divisions also update
    /// the field the quantize and rate tools still read until 260-2C.
    fn choose_piano_division(&mut self, division: EditDivision) {
        self.piano_edit_division = division;
        self.piano_grid_mode = EditorGridMode::Fixed;
        self.piano_snap = true;
        if let Some(legacy) = PianoGrid::from_division(division) {
            self.piano_grid = legacy;
        }
    }

    fn apply_grid_choice(&mut self, choice: GridChoice) {
        match choice {
            GridChoice::Spacing(grid) => {
                if self.grid != grid {
                    save_arrange_grid(grid);
                }
                self.grid = grid;
                self.snap = true;
                self.arrange_grid_mode = EditorGridMode::Fixed;
                self.status = format!("grid {} • snap on", grid.label());
            }
            GridChoice::SnapOff => {
                self.snap = false;
                self.status = "snap off • clips move freely".into();
            }
        }
    }

    /// Top-bar GRID ‹ › keys and scroll: one step finer or coarser.
    fn step_arrange_grid(&mut self, finer: bool) {
        let next = self.grid.step(finer);
        if next != self.grid {
            self.apply_grid_choice(GridChoice::Spacing(next));
        }
    }
}

/// Arrangement pixels per beat.
const ARRANGE_ZOOM: (f32, f32) = (8.0, 512.0);
const ARRANGE_ZOOM_DEFAULT: f32 = 56.0;
/// Piano roll pixels per beat.
const PIANO_ZOOM: (f32, f32) = (20.0, 512.0);
const PIANO_ZOOM_DEFAULT: f32 = 92.0;
/// Audio clip editor magnification; 1 fits the clip to the panel.
const AUDIO_ZOOM: (f32, f32) = (1.0, 64.0);
/// One Ctrl+= / Ctrl+- step.
const ZOOM_STEP: f32 = 1.25;

/// Grid and view parameters captured when a timing gesture is accepted, so
/// zoom, scroll, mode or grid changes during the drag cannot change what the
/// preview and the commit snap to.
#[derive(Clone, Copy, Debug, PartialEq)]
struct EditGestureSnap<G> {
    grid: G,
    enabled: bool,
    px_per_quarter: f32,
    scroll_x: f32,
    time_origin_x: f32,
}

/// A loop or punch bracket drag in progress: the frozen snap and the
/// brackets as they were, restored on Escape.
#[derive(Clone, Copy, Debug, PartialEq)]
struct RulerGesture {
    snap: EditGestureSnap<ArrangeGrid>,
    before: (Option<ArrangementLoop>, Option<ArrangementLoop>),
}

impl<G> EditGestureSnap<G> {
    /// Raw tick displacement for a pixel displacement at the frozen scale.
    fn raw_ticks(&self, pixels: f32) -> i64 {
        (f64::from(pixels) / f64::from(self.px_per_quarter.max(f32::EPSILON)) * PPQ as f64).round() as i64
    }
}

/// Inclusive tick range of the visible timeline: `scroll_x` is the left edge
/// of the viewport in content coordinates, `time_origin_x` where tick 0 is
/// (after track headers or keys). Clamped to `0..=end_tick`. Computed in f64.
fn viewport_tick_range(
    scroll_x: f32,
    viewport_width: f32,
    time_origin_x: f32,
    px_per_quarter: f32,
    end_tick: i64,
) -> (i64, i64) {
    let px = f64::from(px_per_quarter.max(f32::EPSILON));
    let to_tick = |x: f32| (f64::from(x) - f64::from(time_origin_x)) / px * PPQ as f64;
    let end = end_tick.max(0);
    let first = to_tick(scroll_x).floor().clamp(0.0, end as f64) as i64;
    let last = to_tick(scroll_x + viewport_width.max(0.0)).ceil().clamp(first as f64, end as f64) as i64;
    (first, last)
}

/// Screen x of `tick`, measured from a visible anchor (`visible_left_tick`
/// drawn at `visible_left_x`). The tick difference is taken in i128 so far
/// ticks keep full precision; only the viewport-relative offset becomes f32.
fn tick_x(visible_left_x: f32, visible_left_tick: i64, tick: i64, px_per_quarter: f32) -> f32 {
    let delta = i128::from(tick) - i128::from(visible_left_tick);
    visible_left_x + (delta as f64 * f64::from(px_per_quarter) / PPQ as f64) as f32
}

/// The tick under screen `x`, rounded once and never negative.
fn x_tick(visible_left_x: f32, visible_left_tick: i64, x: f32, px_per_quarter: f32) -> i64 {
    let delta = (f64::from(x) - f64::from(visible_left_x)) / f64::from(px_per_quarter.max(f32::EPSILON))
        * PPQ as f64;
    (i128::from(visible_left_tick) + delta.round() as i128).clamp(0, i128::from(i64::MAX)) as i64
}

/// Grid dots for a note grid that has one origin (the Piano roll): every
/// `stride` cells of `quantum` inside `[first, last]`, starting at the first
/// multiple at or after `first`. Bounded by the range, not the song length.
fn grid_ticks_in_range(first: i64, last: i64, quantum: i64, stride: i64) -> Vec<i64> {
    let step = quantum.max(1).saturating_mul(stride.max(1));
    let mut tick = (first.max(0).saturating_add(step - 1) / step).saturating_mul(step);
    let mut out = Vec::new();
    while tick <= last {
        out.push(tick);
        match tick.checked_add(step) {
            Some(next) => tick = next,
            None => break,
        }
    }
    out
}

fn zoom_by(zoom: f32, factor: f32, (min, max): (f32, f32)) -> f32 {
    if !factor.is_finite() || factor <= 0.0 {
        return zoom.clamp(min, max);
    }
    (zoom * factor).clamp(min, max)
}

/// Horizontal scroll offset that keeps the content under `anchor_view_x`
/// (pointer position measured from the viewport's left edge) in place when
/// the scale changes from `old` to `new`. `origin` is the unscaled lead-in
/// (track headers, piano keys) before the scaled timeline starts.
fn zoom_anchor_offset(old: f32, new: f32, origin: f32, scroll_x: f32, anchor_view_x: f32) -> f32 {
    let content_x = scroll_x + anchor_view_x;
    let units = ((content_x - origin) / old.max(f32::EPSILON)).max(0.0);
    (origin + units * new - anchor_view_x).max(0.0)
}

/// Which editor a zoom gesture applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ZoomTarget {
    /// The whole project timeline.
    Arrangement,
    /// The single-clip editor in the bottom panel (piano roll or audio).
    Detail,
}

/// A pending zoom: from Ctrl+= / Ctrl+-, or Ctrl+scroll (anchored at the
/// pointer). Applied by the editor that owns the target, which knows its
/// scroll geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ZoomRequest {
    target: ZoomTarget,
    factor: f32,
    /// Screen x to keep fixed; `None` keeps the left edge of the view.
    anchor_x: Option<f32>,
}

impl Studio {
    /// Keyboard zoom goes to the editor under the pointer; the Arrangement
    /// is the default.
    fn zoom_target_at(&self, pointer: Option<Pos2>) -> ZoomTarget {
        if self.detail == Detail::Clip && pointer.is_some_and(|pos| self.detail_rect.contains(pos)) {
            ZoomTarget::Detail
        } else {
            ZoomTarget::Arrangement
        }
    }

    fn request_keyboard_zoom(&mut self, pointer: Option<Pos2>, zoom_in: bool) {
        let target = self.zoom_target_at(pointer);
        self.zoom_request = Some(ZoomRequest {
            target,
            factor: if zoom_in { ZOOM_STEP } else { 1.0 / ZOOM_STEP },
            anchor_x: pointer.map(|pos| pos.x),
        });
    }

    fn reset_zoom(&mut self, target: ZoomTarget) {
        match target {
            ZoomTarget::Arrangement => self.zoom = ARRANGE_ZOOM_DEFAULT,
            ZoomTarget::Detail => {
                self.piano_zoom = PIANO_ZOOM_DEFAULT;
                self.audio_zoom = 1.0;
            }
        }
    }

    /// Take a pending keyboard zoom meant for `target`.
    fn take_key_zoom(&mut self, target: ZoomTarget) -> Option<ZoomRequest> {
        let request = self.zoom_request.filter(|request| request.target == target);
        if request.is_some() {
            self.zoom_request = None;
        }
        request
    }
}

/// Ctrl+scroll (or a pinch) over `area`, anchored at the pointer.
fn wheel_zoom_request(ui: &egui::Ui, target: ZoomTarget, area: Rect) -> Option<ZoomRequest> {
    let wheel = ui.input(|input| input.zoom_delta());
    ((wheel - 1.0).abs() > f32::EPSILON && ui.rect_contains_pointer(area)).then(|| ZoomRequest {
        target,
        factor: wheel,
        anchor_x: ui.input(|input| input.pointer.latest_pos()).map(|pos| pos.x),
    })
}

/// Plan a split at `at` using the project tempo map, without borrowing the
/// map while the project is mutated.
fn plan_split_at(project: &Project, begin: i64, end: i64, at: i64, rate: u32) -> SplitPlan {
    let frame = |tick: i64| {
        project
            .tempo_map
            .sample_frame_at(MusicalTime::from_ticks(tick.max(0)), rate)
            .unwrap_or(0)
    };
    let commit = at.clamp(begin, end);
    SplitPlan {
        left_ticks: commit - begin,
        source_advance_frames: frame(commit).saturating_sub(frame(begin)),
        right_frames: frame(end).saturating_sub(frame(commit)),
    }
}

/// Split one arrangement clip at an exact tick. Returns the new right clip id.
fn split_clip_at(
    project: &mut Project,
    track_id: u64,
    clip_id: u64,
    at: i64,
    rate: u32,
    next_id: &mut u64,
) -> Option<u64> {
    let (begin, end) = project
        .tracks
        .iter()
        .find(|track| track.id == track_id)?
        .clips
        .iter()
        .find(|clip| clip.id == clip_id)
        .map(|clip| {
            let begin = clip.start.ticks();
            (begin, begin.saturating_add(clip.duration.ticks()))
        })?;
    if at <= begin || at >= end {
        return None;
    }
    let plan = plan_split_at(project, begin, end, at, rate);
    let new_id = *next_id;
    *next_id = new_id.checked_add(1)?;
    split_clip_in_project(project, track_id, clip_id, new_id, begin, end, plan)
        .then_some(new_id)
}

/// Move one range of a project forward for Insert silence.
fn shift_range_for_insert(range: &mut daw_core::ArrangementLoop, at: i64, length: i64) {
    let start = range.start.ticks();
    let end = range.end.ticks();
    if start >= at {
        range.start = MusicalTime::from_ticks(start.saturating_add(length));
        range.end = MusicalTime::from_ticks(end.saturating_add(length));
    } else if end > at {
        range.end = MusicalTime::from_ticks(end.saturating_add(length));
    }
}

fn shift_range_for_delete(range: &mut daw_core::ArrangementLoop, start: i64, end: i64) {
    let length = end.saturating_sub(start);
    let (lo, hi) = (range.start.ticks(), range.end.ticks());
    if hi <= start {
        return;
    }
    if lo >= end {
        range.start = MusicalTime::from_ticks(lo.saturating_sub(length));
        range.end = MusicalTime::from_ticks(hi.saturating_sub(length));
        return;
    }
    let new_lo = lo.min(start);
    let new_hi = if hi >= end { hi - length } else { start };
    range.start = MusicalTime::from_ticks(new_lo);
    range.end = MusicalTime::from_ticks(new_hi.max(new_lo));
}

fn shift_automation_for_insert(lanes: &mut [daw_core::AutomationLane], at: i64, length: i64) {
    for lane in lanes {
        for point in &mut lane.points {
            if point.time.ticks() >= at {
                point.time = MusicalTime::from_ticks(point.time.ticks().saturating_add(length));
            }
        }
    }
}

fn shift_automation_for_delete(lanes: &mut Vec<daw_core::AutomationLane>, start: i64, end: i64) {
    let length = end.saturating_sub(start);
    for lane in lanes {
        lane.points
            .retain(|point| point.time.ticks() < start || point.time.ticks() >= end);
        for point in &mut lane.points {
            if point.time.ticks() >= end {
                point.time = MusicalTime::from_ticks(point.time.ticks().saturating_sub(length));
            }
        }
    }
}

impl Studio {
    /// Enable the default whole-overlap fade on overlaps the user just
    /// created by moving or trimming clips. Untouched legacy overlaps keep
    /// the plain sum until the user edits one of their clips.
    fn enable_overlap_crossfades(&mut self, clip_ids: &[u64]) {
        for track in &mut self.project.tracks {
            let mut audio: Vec<(u64, i64, i64)> = track
                .clips
                .iter()
                .filter(|clip| matches!(clip.kind, ClipKind::Audio(_)))
                .map(|clip| {
                    let start = clip.start.ticks();
                    (clip.id, start, start + clip.duration.ticks())
                })
                .collect();
            audio.sort_by_key(|(_, start, _)| *start);
            let mut enable = Vec::new();
            for pair in audio.windows(2) {
                let (first_id, _, first_end) = pair[0];
                let (second_id, second_start, _) = pair[1];
                if first_end > second_start
                    && (clip_ids.contains(&first_id) || clip_ids.contains(&second_id))
                {
                    enable.push(second_id);
                }
            }
            for clip in &mut track.clips {
                if enable.contains(&clip.id)
                    && let ClipKind::Audio(audio) = &mut clip.kind
                {
                    audio.crossfade_in_ms.get_or_insert(0);
                }
            }
        }
    }

    /// Insert the selected ruler range as silence: one validated transaction
    /// across clips, automation, tempo, markers and the loop/punch brackets.
    fn insert_time_selection(&mut self) -> bool {
        let Some((at, end)) = self.time_selection.filter(|(start, end)| end > start) else {
            self.error = Some("shift-drag a range on the ruler to insert silence".into());
            return false;
        };
        let length = end - at;
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.error = Some("finish recording before editing time".into());
            return false;
        }
        if at < 0 || length <= 0 {
            self.error = Some("the selected range is invalid".into());
            return false;
        }
        let frozen = self.project.tracks.iter().find(|track| track.frozen.is_some());
        if let Some(track) = frozen {
            self.error = Some(format!(
                "unfreeze '{}' before inserting time", track.name));
            return false;
        }
        if at.checked_add(length).is_none() {
            self.error = Some("the selected range is too long".into());
            return false;
        }
        if self.captured_time_edit_blocked("inserted", at) {
            return false;
        }
        let rate = self.sample_rate;
        let plan_ranges_before = (self.project.arrangement_loop, self.project.punch_range);
        if self.project.tempo_map.shift_for_insert(at, length).is_err() {
            self.error = Some("the tempo map could not be shifted".into());
            return false;
        }
        self.project.shift_markers_for_insert(at, length);
        if let Some(range) = self.project.arrangement_loop.as_mut() {
            shift_range_for_insert(range, at, length);
        }
        if let Some(range) = self.project.punch_range.as_mut() {
            shift_range_for_insert(range, at, length);
        }
        if plan_ranges_before != (self.project.arrangement_loop, self.project.punch_range) {
            self.note_recording_plan_changed();
        }
        shift_automation_for_insert(&mut self.project.master.automation, at, length);
        for index in 0..self.project.tracks.len() {
            let track_id = self.project.tracks[index].id;
            shift_automation_for_insert(&mut self.project.tracks[index].automation, at, length);
            let shift_ids: Vec<u64> = self.project.tracks[index]
                .clips
                .iter()
                .filter(|clip| clip.start.ticks() >= at)
                .map(|clip| clip.id)
                .collect();
            let crossing: Vec<u64> = self.project.tracks[index]
                .clips
                .iter()
                .filter(|clip| {
                    let start = clip.start.ticks();
                    start < at && start.saturating_add(clip.duration.ticks()) > at
                })
                .map(|clip| clip.id)
                .collect();
            for clip_id in crossing {
                if let Some(right) = split_clip_at(
                    &mut self.project, track_id, clip_id, at, rate, &mut self.next_id)
                    && let Some(clip) = self.project.tracks[index]
                        .clips
                        .iter_mut()
                        .find(|clip| clip.id == right)
                {
                    clip.start = MusicalTime::from_ticks(at.saturating_add(length));
                }
            }
            for clip in &mut self.project.tracks[index].clips {
                if shift_ids.contains(&clip.id) {
                    clip.start = MusicalTime::from_ticks(
                        clip.start.ticks().saturating_add(length));
                }
            }
        }
        self.time_selection = None;
        self.dirty = true;
        self.status = "inserted silence; later clips, automation, tempo and markers moved".into();
        self.restart_for_edit();
        true
    }

    /// Remove the selected ruler range from every timeline object. Clips that
    /// cross a boundary are split and joined with their source unchanged.
    fn delete_time_selection(&mut self) -> bool {
        let Some((start, end)) = self.time_selection.filter(|(start, end)| end > start) else {
            self.error = Some("shift-drag a range on the ruler to delete time".into());
            return false;
        };
        if self.recorder.is_some() || self.midi_take.is_some() {
            self.error = Some("finish recording before editing time".into());
            return false;
        }
        if start < 0 || end <= start {
            self.error = Some("the selected range is invalid".into());
            return false;
        }
        let frozen = self.project.tracks.iter().find(|track| track.frozen.is_some());
        if let Some(track) = frozen {
            self.error = Some(format!(
                "unfreeze '{}' before deleting time", track.name));
            return false;
        }
        if self.captured_time_edit_blocked("deleted", start) {
            return false;
        }
        let length = end - start;
        let rate = self.sample_rate;
        let plan_ranges_before = (self.project.arrangement_loop, self.project.punch_range);
        if self.project.tempo_map.shift_for_delete(start, end).is_err() {
            self.error = Some("the tempo map could not be shifted".into());
            return false;
        }
        self.project.shift_markers_for_delete(start, end);
        if let Some(range) = self.project.arrangement_loop.as_mut() {
            shift_range_for_delete(range, start, end);
        }
        if let Some(range) = self.project.punch_range.as_mut() {
            shift_range_for_delete(range, start, end);
        }
        if plan_ranges_before != (self.project.arrangement_loop, self.project.punch_range) {
            self.note_recording_plan_changed();
        }
        shift_automation_for_delete(&mut self.project.master.automation, start, end);
        for index in 0..self.project.tracks.len() {
            let track_id = self.project.tracks[index].id;
            shift_automation_for_delete(&mut self.project.tracks[index].automation, start, end);
            let shift_ids: Vec<u64> = self.project.tracks[index]
                .clips
                .iter()
                .filter(|clip| clip.start.ticks() >= end)
                .map(|clip| clip.id)
                .collect();
            let affected: Vec<(u64, i64, i64)> = self.project.tracks[index]
                .clips
                .iter()
                .map(|clip| {
                    let begin = clip.start.ticks();
                    (clip.id, begin, begin.saturating_add(clip.duration.ticks()))
                })
                .collect();
            for (clip_id, begin, finish) in affected {
                if finish <= start || begin >= end {
                    continue;
                }
                if begin >= start && begin < end && finish > end {
                    // The cut removes the clip's head: keep the tail at `start`.
                    if let Some(right) = split_clip_at(
                        &mut self.project, track_id, clip_id, end, rate, &mut self.next_id)
                    {
                        self.project.tracks[index].clips.retain(|clip| clip.id != clip_id);
                        if let Some(clip) = self.project.tracks[index]
                            .clips
                            .iter_mut()
                            .find(|clip| clip.id == right)
                        {
                            clip.id = clip_id;
                            clip.start = MusicalTime::from_ticks(start);
                        }
                    }
                } else if begin < start && finish > end {
                    // The cut spans the middle: keep [begin,start] and [end,finish].
                    if let Some(middle) = split_clip_at(
                        &mut self.project, track_id, clip_id, start, rate, &mut self.next_id)
                    {
                        let tail = split_clip_at(
                            &mut self.project, track_id, middle, end, rate, &mut self.next_id);
                        if let Some(tail) = tail {
                            self.project.tracks[index].clips.retain(|clip| clip.id != middle);
                            if let Some(clip) = self.project.tracks[index]
                                .clips
                                .iter_mut()
                                .find(|clip| clip.id == tail)
                            {
                                clip.start = MusicalTime::from_ticks(start);
                            }
                        }
                    }
                } else if begin < start {
                    // Only the tail falls in the cut.
                    if let Some(clip) = self.project.tracks[index]
                        .clips
                        .iter_mut()
                        .find(|clip| clip.id == clip_id)
                    {
                        clip.duration = MusicalTime::from_ticks((start - begin).max(1));
                    }
                } else {
                    // The whole clip sits inside the cut.
                    self.project.tracks[index].clips.retain(|clip| clip.id != clip_id);
                }
            }
            for clip in &mut self.project.tracks[index].clips {
                if shift_ids.contains(&clip.id) {
                    clip.start = MusicalTime::from_ticks(
                        clip.start.ticks().saturating_sub(length));
                }
            }
        }
        let exists = |id: u64| self.project.tracks.iter()
            .any(|track| track.all_clips().any(|clip| clip.id == id));
        self.arrangement_selection.retain(|id| exists(*id));
        if self.selected_clip.is_some_and(|id| !exists(id)) {
            self.selected_clip = self.arrangement_selection.last().copied();
        }
        if self.piano_selected.is_some_and(|note| !exists(note.clip)) {
            self.piano_selected = None;
            self.piano_selection.clear();
        }
        self.time_selection = None;
        self.dirty = true;
        self.status = "deleted time; later clips, automation, tempo and markers moved".into();
        self.restart_for_edit();
        true
    }
}

#[cfg(test)]
mod editing_tests {
    use super::*;

    fn note(start: i64, duration: i64) -> MidiNote {
        MidiNote { expression: None,
            step: Default::default(),
            pitch: 60,
            start: MusicalTime::from_ticks(start),
            duration: MusicalTime::from_ticks(duration),
            velocity: 100,
            muted: false,
        }
    }

    #[test]
    fn notes_past_a_trimmed_clip_end_are_not_visible() {
        let clip = 4 * PPQ;
        assert_eq!(visible_note_span(&note(0, PPQ), clip), Some((0, PPQ)));
        assert_eq!(visible_note_span(&note(4 * PPQ, PPQ), clip), None, "starts at the end");
        assert_eq!(visible_note_span(&note(6 * PPQ, PPQ), clip), None, "fully hidden");
        assert_eq!(
            visible_note_span(&note(3 * PPQ, 2 * PPQ), clip),
            Some((3 * PPQ, 4 * PPQ)),
            "crossing note is cut at the clip edge"
        );
        assert_eq!(visible_note_span(&note(0, 0), clip), None);
        assert_eq!(visible_note_span(&note(-PPQ, 2 * PPQ), clip), None,
            "a note hidden by a left trim is silent, so it is not shown");
    }

    #[test]
    fn piano_edits_do_not_regrow_a_trimmed_clip_from_hidden_notes() {
        // The clip was trimmed to one bar while a hidden note sits in bar 3.
        let trimmed = 4 * PPQ;
        assert_eq!(clip_ticks_after_note_edit(trimmed, Some(&note(PPQ, PPQ))), trimmed);
        assert_eq!(clip_ticks_after_note_edit(trimmed, None), trimmed);
        // Drawing a note past the end does grow the clip to hold it.
        assert_eq!(clip_ticks_after_note_edit(trimmed, Some(&note(4 * PPQ, PPQ))), 5 * PPQ);
    }

    #[test]
    fn record_arm_drives_the_rec_target_and_audio_arms_are_independent() {
        let mut tracks = vec![
            Track::new(1, "Vox", TrackKind::Audio),
            Track::new(2, "Keys", TrackKind::Midi),
            Track::new(3, "Bus", TrackKind::Group),
        ];
        // Nothing armed: REC falls back to the selected recordable track.
        assert_eq!(record_target_track(&tracks, Some(2)), Some(2));
        assert_eq!(record_target_track(&tracks, Some(3)), None, "groups cannot record");
        toggle_track_arm(&mut tracks, 1);
        assert!(tracks[0].armed);
        assert_eq!(record_target_track(&tracks, Some(2)), Some(1), "arm wins over selection");
        // 2026-11-30 (maturity 6): audio arms are independent so several
        // inputs can be monitored at once; previously arming was exclusive.
        toggle_track_arm(&mut tracks, 2);
        assert!(tracks[0].armed && tracks[1].armed, "audio arm stays when MIDI arms");
        assert_eq!(record_target_track(&tracks, Some(2)), Some(2), "selected armed track records");
        toggle_track_arm(&mut tracks, 2);
        assert!(tracks[0].armed && !tracks[1].armed, "second press disarms");
        toggle_track_arm(&mut tracks, 1);
        assert!(tracks.iter().all(|track| !track.armed));
        toggle_track_arm(&mut tracks, 3);
        assert!(!tracks[2].armed, "group tracks have no arm");
    }

    #[test]
    fn armed_flag_round_trips_and_old_projects_load_unarmed() {
        let mut track = Track::new(1, "Vox", TrackKind::Audio);
        let old = serde_json::to_string(&track).unwrap();
        assert!(!old.contains("armed"), "unarmed tracks keep the old JSON shape");
        track.armed = true;
        let json = serde_json::to_string(&track).unwrap();
        let back: Track = serde_json::from_str(&json).unwrap();
        assert!(back.armed);
        let legacy: Track = serde_json::from_str(&old).unwrap();
        assert!(!legacy.armed);
    }

    #[test]
    fn detail_height_clamp_keeps_any_in_range_value() {
        assert_eq!(clamp_detail_height(150.0, 700.0), 150.0);
        assert_eq!(clamp_detail_height(20.0, 700.0), DETAIL_MIN_HEIGHT);
        assert_eq!(clamp_detail_height(900.0, 700.0), 700.0);
        assert_eq!(clamp_detail_height(f32::NAN, 700.0), DETAIL_DEFAULT_HEIGHT);
        assert!(detail_max_height(940.0) >= 700.0);
    }

    /// Owner report 2026-11-29: opening an audio clip made the bottom panel
    /// fight the resize and return to about a third of the window. Drag it
    /// small, then show every editor tab; the boundary must not move.
    #[test]
    fn bottom_panel_keeps_a_small_dragged_height_on_every_tab() {
        use egui::{Event, PointerButton, RawInput};
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut studio = Studio::new(&creation, None);
        studio.add_audio_track();
        let track_id = studio.selected_track.unwrap();
        let clip_id = 9_000;
        studio.project.track_mut(track_id).unwrap().clips.push(Clip {
            id: clip_id,
            start: MusicalTime::ZERO,
            duration: MusicalTime::from_ticks(4 * PPQ),
            kind: ClipKind::Audio(AudioClip {
                source: "missing-take.wav".into(), warped: false, warp: None, source_offset_frames: 0,
                placement_offset_ns: 0,
                gain: 1.0, fade_in_ms: 0, fade_out_ms: 0, reversed: false, pitch_semitones: 0.0, fine_cents: 0.0,
                crossfade_in_ms: None,
                crossfade_curve: daw_core::model::CrossfadeCurve::EqualPower,
            }),
            scale_override: None,
            envelopes: Vec::new(),
            session_capture: None,
            take_id: None,
            groove: None,
            color: None,
        });
        let frame = |studio: &mut Studio, events: Vec<Event>| {
            let mut top = 0.0;
            let _ = ctx.run(RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1540.0, 940.0))),
                events,
                ..Default::default()
            }, |ctx| {
                studio.detail_panel(ctx);
                top = ctx.available_rect().max.y;
            });
            top
        };
        let original = frame(&mut studio, vec![]);
        let grip = Pos2::new(700.0, original + 6.0);
        frame(&mut studio, vec![Event::PointerMoved(grip)]);
        frame(&mut studio, vec![Event::PointerButton {
            pos: grip, button: PointerButton::Primary, pressed: true, modifiers: Default::default(),
        }]);
        let lower = grip + Vec2::new(0.0, 160.0);
        frame(&mut studio, vec![Event::PointerMoved(lower)]);
        frame(&mut studio, vec![Event::PointerButton {
            pos: lower, button: PointerButton::Primary, pressed: false, modifiers: Default::default(),
        }]);
        let dragged = frame(&mut studio, vec![]);
        assert!(dragged > original + 120.0, "drag did not shrink the panel: {original} -> {dragged}");
        studio.selected_clip = Some(clip_id);
        for detail in [Detail::Clip, Detail::Channel, Detail::Mixer, Detail::Clip] {
            studio.detail = detail;
            for _ in 0..20 {
                let top = frame(&mut studio, vec![]);
                assert!((top - dragged).abs() < 1.0,
                    "panel snapped back on a tab: dragged={dragged} now={top}");
            }
        }
    }

    #[test]
    fn grid_offers_four_bars_to_a_256th_and_follows_the_meter() {
        let bar = 4 * PPQ;
        let ticks: Vec<i64> = ARRANGE_GRIDS.iter().map(|g| g.ticks(bar)).collect();
        assert_eq!(ticks, vec![16 * PPQ, 8 * PPQ, 4 * PPQ, 2 * PPQ, PPQ, PPQ / 2, PPQ / 4, PPQ / 8, PPQ / 16, PPQ / 32, PPQ / 64]);
        assert!(ticks.windows(2).all(|w| w[0] > w[1]), "coarsest to finest");
        // 6/8: a bar is three quarter notes.
        assert_eq!(ArrangeGrid::Bar.ticks(3 * PPQ), 3 * PPQ);
        assert_eq!(ArrangeGrid::FourBars.ticks(3 * PPQ), 12 * PPQ);
        assert_eq!(ARRANGE_GRIDS.first().unwrap().label(), "4 bars");
        assert_eq!(ARRANGE_GRIDS.last().unwrap().label(), "1/256");
    }

    #[test]
    fn moves_land_on_the_grid_and_snap_off_is_free() {
        let bar = 4 * PPQ;
        assert_eq!(snap_to_grid(PPQ + 7, true, PPQ / 8), PPQ);
        assert_eq!(snap_to_grid(3 * PPQ, true, bar), bar, "rounds to the nearest bar");
        assert_eq!(snap_to_grid(PPQ + 7, false, bar), PPQ + 7);
        // An off-grid clip at 1.1 beats dragged right by ~one bar lands on bar 2.
        let anchor = PPQ + PPQ / 10;
        assert_eq!(anchor + grid_move_delta(anchor, bar - 30, true, bar), bar);
        assert_eq!(grid_move_delta(anchor, 13, false, bar), 13);
        assert_eq!(anchor + grid_move_delta(anchor, -10 * bar, true, bar), 0, "never before zero");
    }

    #[test]
    fn keyboard_bar_nudges_follow_a_seven_eight_change() {
        let (mut studio, clip) = studio_with_clip();
        studio.snap = true;
        studio.project.meter_changes.push((1, TimeSignature::new(7, 8).unwrap()));
        let initial = clip_start(&studio, clip);
        studio.move_arrangement_selection(4 * PPQ - initial);
        assert_eq!(clip_start(&studio, clip), 4 * PPQ);
        assert!(studio.nudge_selected_clips(1, true));
        assert_eq!(clip_start(&studio, clip), 4 * PPQ + 7 * PPQ / 2);
        assert!(studio.nudge_selected_clips(-1, true));
        assert_eq!(clip_start(&studio, clip), 4 * PPQ);
        assert!(studio.nudge_selected_clips(-1, true));
        assert_eq!(clip_start(&studio, clip), 0);
    }

    #[test]
    fn grid_menu_choices_set_spacing_and_toggle_snap() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        studio.apply_grid_choice(GridChoice::SnapOff);
        assert!(!studio.snap);
        studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::TwoBars));
        assert!(studio.snap);
        assert_eq!(studio.arrange_grid_ticks(), 2 * studio.bar_ticks());
    }

    #[test]
    fn keyboard_steps_land_on_the_next_grid_line() {
        let q = PPQ;
        assert_eq!(next_grid_tick(0, 1, q), q);
        assert_eq!(next_grid_tick(q, 1, q), 2 * q);
        assert_eq!(next_grid_tick(q + 10, 1, q), 2 * q, "off-grid goes to the next line");
        assert_eq!(next_grid_tick(q + 10, -1, q), q, "and back to the previous line");
        assert_eq!(next_grid_tick(2 * q, -1, q), q);
        assert_eq!(next_grid_tick(0, -1, q), 0, "never before the start");
    }

    fn studio_with_clip() -> (Studio, u64) {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        studio.view = View::Arrangement;
        let (track, clip) = studio.project.tracks.iter()
            .find_map(|track| track.clips.first().map(|clip| (track.id, clip.id))).unwrap();
        studio.select_arrangement_clip(track, clip, false, false);
        (studio, clip)
    }

    fn clip_start(studio: &Studio, id: u64) -> i64 {
        studio.project.tracks.iter().flat_map(|t| &t.clips)
            .find(|clip| clip.id == id).unwrap().start.ticks()
    }

    #[test]
    fn grid_selector_steps_through_all_eleven_resolutions_in_order() {
        let (mut studio, _) = studio_with_clip();
        studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::FourBars));
        let mut seen = vec![studio.grid];
        for _ in 0..10 {
            studio.step_arrange_grid(true);
            seen.push(studio.grid);
        }
        assert_eq!(seen, ARRANGE_GRIDS.to_vec(), "finer walks 4 bars down to 1/256");
        studio.step_arrange_grid(true);
        assert_eq!(studio.grid, ArrangeGrid::TwoFiftySixth, "finer stops at 1/256");
        for expected in ARRANGE_GRIDS.iter().rev().skip(1) {
            studio.step_arrange_grid(false);
            assert_eq!(studio.grid, *expected);
        }
        studio.step_arrange_grid(false);
        assert_eq!(studio.grid, ArrangeGrid::FourBars, "coarser stops at 4 bars");
        // Stepping goes through apply_grid_choice: snap on, same status.
        studio.apply_grid_choice(GridChoice::SnapOff);
        studio.step_arrange_grid(true);
        assert!(studio.snap);
        assert_eq!(studio.status, "grid 2 bars • snap on");
        // Readout labels and the preference words round-trip.
        let lcd: Vec<&str> = ARRANGE_GRIDS.iter().map(|grid| grid.lcd_label()).collect();
        assert_eq!(lcd, ["4BAR", "2BAR", "1BAR", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64", "1/128", "1/256"]);
        for text in ["1/64", "1/128", "1/256"] {
            assert!(eg_dot_matrix_width(text, 2.0) <= 64.0 - 4.0, "{text} fits the LCD");
        }
        for grid in ARRANGE_GRIDS {
            assert_eq!(ArrangeGrid::parse(grid.key()), Some(grid));
        }
        assert_eq!(ArrangeGrid::parse("nonsense"), None);
    }

    #[test]
    fn precision_adaptive_thresholds_and_fixed_bypass() {
        use EditDivision as D;
        for (px, expected) in [
            (47.99, D::Sixteenth),
            (48.0, D::ThirtySecond),
            (96.0, D::SixtyFourth),
            (192.0, D::OneTwentyEighth),
            (383.99, D::OneTwentyEighth),
            (384.0, D::TwoFiftySixth),
        ] {
            assert_eq!(adaptive_note_division(px, D::Half), Some(expected), "{px}");
        }
        assert_eq!(adaptive_note_division(20.0, D::Quarter), Some(D::Eighth));
        assert_eq!(adaptive_note_division(8.0, D::Half), Some(D::Quarter));
        assert_eq!(adaptive_note_division(2.0, D::Half), None);

        let (mut studio, _) = studio_with_clip();
        // Defaults, and old preference words still parse.
        assert_eq!(studio.arrange_grid_mode, EditorGridMode::Fixed);
        assert_eq!(studio.piano_grid_mode, EditorGridMode::Fixed);
        assert_eq!(studio.effective_piano_division(), D::Sixteenth);
        assert!(studio.piano_snap);
        for old in ["4bars", "2bars", "bar", "1/2", "1/4", "1/8", "1/16", "1/32"] {
            assert!(ArrangeGrid::parse(old).is_some(), "{old}");
        }
        assert_eq!(EditorGridMode::parse(""), EditorGridMode::Fixed);
        assert_eq!(EditorGridMode::parse("garbage"), EditorGridMode::Fixed);
        assert_eq!(EditorGridMode::parse("adaptive\n"), EditorGridMode::Adaptive);
        // Fixed 1/256 at 56 px keeps its quantum: 38 -> 45, SNAP off keeps 38.
        studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::TwoFiftySixth));
        studio.zoom = 56.0;
        let (signature, changes) = (studio.project.time_signature, studio.project.meter_changes.clone());
        let grid = studio.effective_arrange_grid();
        assert_eq!(grid, ArrangeGrid::TwoFiftySixth);
        assert_eq!(snap_timeline_tick(signature, &changes, grid, true, 38), 45);
        assert_eq!(snap_timeline_tick(signature, &changes, grid, false, 38), 38);
        assert_eq!(grid_paint_stride(grid.ticks(studio.bar_ticks()), 56.0), 7, "paint thins, snap does not");
        // Adaptive follows zoom and keeps the fixed choice; zoom, mode and
        // grid alone neither dirty the project nor touch history.
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        let (before, revision, dirty) = (studio.project.clone(), studio.history.revision(), studio.dirty);
        studio.arrange_grid_mode = EditorGridMode::Adaptive;
        for (zoom, expected) in [(8.0, ArrangeGrid::Quarter), (47.99, ArrangeGrid::Sixteenth),
            (48.0, ArrangeGrid::ThirtySecond), (512.0, ArrangeGrid::TwoFiftySixth)] {
            studio.zoom = zoom;
            assert_eq!(studio.effective_arrange_grid(), expected, "zoom {zoom}");
        }
        assert_eq!(studio.grid, ArrangeGrid::TwoFiftySixth, "adaptive keeps the fixed choice");
        studio.piano_grid_mode = EditorGridMode::Adaptive;
        studio.piano_zoom = 20.0;
        assert_eq!(studio.effective_piano_division(), D::Eighth);
        studio.piano_zoom = 512.0;
        assert_eq!(studio.effective_piano_division(), D::TwoFiftySixth);
        assert_eq!(studio.piano_edit_division, D::Sixteenth);
        assert_eq!(studio.project, before);
        assert_eq!(studio.history.revision(), revision);
        assert_eq!(studio.dirty, dirty);
        // Picking a legacy spacing explicitly returns to Fixed.
        studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::Eighth));
        assert_eq!(studio.arrange_grid_mode, EditorGridMode::Fixed);
        // Piano: finer choices never overwrite the legacy field; legacy ones do.
        studio.choose_piano_division(D::SixtyFourth);
        assert_eq!((studio.piano_edit_division, studio.piano_grid), (D::SixtyFourth, PianoGrid::Sixteenth));
        assert_eq!(studio.effective_piano_division(), D::SixtyFourth);
        studio.choose_piano_division(D::Eighth);
        assert_eq!(studio.piano_grid, PianoGrid::Eighth);
        // Zoom bounds.
        assert_eq!(ARRANGE_ZOOM, (8.0, 512.0));
        assert_eq!(PIANO_ZOOM, (20.0, 512.0));
    }

    #[test]
    fn precision_arrangement_lattice_follows_meter_boundaries() {
        let initial = TimeSignature::default();
        let changes = [
            (1, TimeSignature::new(6, 8).unwrap()),
            (2, TimeSignature::new(7, 8).unwrap()),
        ];
        let bounds = |grid, tick| arrangement_grid_bounds(initial, &changes, grid, tick);
        let bar_edges: Vec<i64> = [0, 3840, 6720, 10080].to_vec();
        for window in bar_edges.windows(2) {
            assert_eq!(bounds(ArrangeGrid::Bar, window[0]), (window[0], window[1]));
            assert_eq!(bounds(ArrangeGrid::Bar, window[1] - 1), (window[0], window[1]));
        }
        assert_eq!(bounds(ArrangeGrid::SixtyFourth, 6719), (6660, 6720));
        assert_eq!(bounds(ArrangeGrid::SixtyFourth, 6720), (6720, 6780));
        // A fixed quarter in 7/8 keeps the short last cell and reaches the bar line.
        assert_eq!(bounds(ArrangeGrid::Quarter, 6720 + 3 * 960 + 10), (9600, 10080));
        assert_eq!(bounds(ArrangeGrid::TwoBars, 6720).0, 6720);
        assert_eq!(bounds(ArrangeGrid::TwoBars, 100).0, 0);
        assert_eq!(bounds(ArrangeGrid::TwoBars, 100).1, 6720);
        // Equal distance snaps later; no-change odd meters use the same lattice.
        let snap = |tick| snap_timeline_tick(initial, &changes, ArrangeGrid::Bar, true, tick);
        assert_eq!(snap(1920), 3840);
        let seven_eight = TimeSignature::new(7, 8).unwrap();
        let bar = daw_core::meter::bar_ticks(seven_eight);
        assert_eq!(bar, 3360);
        // Quarter lines restart at each real bar start, so bar 2 begins on a line.
        assert_eq!(snap_timeline_tick(seven_eight, &[], ArrangeGrid::Quarter, true, bar + 100), bar);
        assert_eq!(snap_timeline_tick(seven_eight, &[], ArrangeGrid::Quarter, true, bar - 100), bar);
        assert_eq!(snap_timeline_tick(seven_eight, &[], ArrangeGrid::Quarter, false, bar - 100), bar - 100);
        // Domain limit saturates instead of overflowing.
        let (left, right) = arrangement_grid_bounds(initial, &[], ArrangeGrid::Sixteenth, i64::MAX / 2);
        assert!(left <= i64::MAX / 2 && right >= left);
    }

    #[test]
    fn precision_viewport_and_drag_stay_local() {
        let px = 512.0;
        for left_tick in [0_i64, 4_800_000] {
            // Anchor the visible left edge at x = 100 for this tick.
            let left_x = 100.0_f32;
            let width = 960.0_f32;
            let last_tick = left_tick + (f64::from(width) / f64::from(px) * PPQ as f64) as i64;
            assert_eq!(last_tick - left_tick, 1800);
            let marks = grid_ticks_in_range(left_tick, last_tick, 15, 1);
            assert_eq!(marks.len(), 121, "left tick {left_tick}");
            assert!(marks.iter().all(|t| t % 15 == 0 && (left_tick..=last_tick).contains(t)));
            // Geometry is independent of the song length.
            assert_eq!(grid_ticks_in_range(left_tick, last_tick, 15, 1), marks);
            // One-tick round trip at the start and near the right edge.
            for tick in [left_tick, left_tick + 1, last_tick - 1] {
                let x = tick_x(left_x, left_tick, tick, px);
                assert!((x - left_x - (tick - left_tick) as f32 * px / PPQ as f32).abs() < 0.01);
                assert_eq!(x_tick(left_x, left_tick, x, px), tick);
            }
            assert_eq!(x_tick(left_x, left_tick, left_x - 5000.0, px), (left_tick - 9375).max(0));
        }
        // Viewport range at a far scroll offset, both editors' zoom limits.
        let origin = 140.0_f32;
        assert_eq!(viewport_tick_range(origin, 960.0, origin, 512.0, i64::MAX), (0, 1800));
        let (a, b) = viewport_tick_range(origin + 2_560_000.0, 960.0, origin, 512.0, 10_000_000);
        assert_eq!(a, 4_800_000);
        assert!((b - a - 1800).abs() <= 1, "{a} {b}");
        // The arrangement dots over a far window equal those at the start
        // by count and spacing, however long the song is.
        let initial = TimeSignature::default();
        let far = |first: i64| {
            let bars: Vec<_> = daw_core::meter::bars_in_tick_range(&[], initial, first, first + 1800).collect();
            grid_dot_ticks(&bars, ArrangeGrid::TwoFiftySixth, 512.0, first, first + 1800).len()
        };
        assert_eq!(far(0), far(4_800_000));
        assert!(far(4_800_000) <= 125);
        // Zoom clamps to the new finite bounds.
        assert_eq!(zoom_by(300.0, 4.0, ARRANGE_ZOOM), 512.0);
        assert_eq!(zoom_by(30.0, 100.0, PIANO_ZOOM), 512.0);
        assert_eq!(zoom_by(30.0, 0.01, PIANO_ZOOM), 20.0);
        // Anchor stays within one tick through a zoom in each editor.
        for (old, new, origin_px) in [(56.0_f32, 512.0_f32, 140.0_f32), (92.0, 512.0, 58.0)] {
            // A long project: the view starts at tick 4,800,000.
            let scroll = 4_800_000.0_f32 / PPQ as f32 * old;
            let anchor = 300.0_f32;
            let before = x_tick(0.0, 0, scroll + anchor - origin_px, old);
            let next = zoom_anchor_offset(old, new, origin_px, scroll, anchor);
            let after = x_tick(0.0, 0, next + anchor - origin_px, new);
            assert!((after - before).abs() <= 1, "{before} {after}");
        }
    }

    #[test]
    fn precision_gesture_snap_is_frozen_for_the_whole_drag() {
        let (mut studio, id) = studio_with_clip();
        let start = clip_start(&studio, id);
        assert_eq!(start % 60, 0);
        studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::SixtyFourth));
        studio.zoom = 56.0;
        // The drag starts here: q60 at 56 px per quarter.
        studio.clip_gesture_snap = Some(studio.arrange_gesture_snap(0.0, 140.0));
        // Mid-drag the grid becomes q15 and the zoom changes.
        studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::TwoFiftySixth));
        studio.zoom = 512.0;
        // 36 ticks of raw displacement at the frozen scale still commits 60.
        let pixels = 36.0 * 56.0 / PPQ as f32;
        assert_eq!(studio.arrangement_move_delta(pixels), 60);
        // Without the frozen snapshot the live parameters would give 45 or 0.
        studio.clip_gesture_snap = None;
        assert_ne!(studio.arrangement_move_delta(pixels), 60);
        // Zero displacement never snaps an off-grid clip.
        assert_eq!(studio.arrangement_move_delta(0.0), 0);
        // Escape and lost pointer clear every piece of gesture state.
        studio.clip_gesture_snap = Some(studio.arrange_gesture_snap(0.0, 0.0));
        studio.clip_drag_origin_x = Some(10.0);
        studio.clip_drag_preview = Some((id, 4.0));
        studio.cancel_clip_gesture();
        assert!(studio.clip_gesture_snap.is_none() && studio.clip_drag_origin_x.is_none());
        assert!(studio.clip_drag_preview.is_none());
        assert_eq!(clip_start(&studio, id), start, "canceling moves nothing");
    }

    #[test]
    fn arrange_grid_mode_persists_and_defaults_to_fixed() {
        let dir = std::env::temp_dir().join(format!("rusty-grid-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (mut studio, _) = studio_with_clip();
        studio.settings.config_dir = Some(dir.clone());
        studio.set_arrange_grid_mode(EditorGridMode::Adaptive);
        let saved = read_pref(Some(&dir), EditorGridMode::FILE).unwrap();
        assert_eq!(EditorGridMode::parse(&saved), EditorGridMode::Adaptive);
        studio.set_arrange_grid_mode(EditorGridMode::Fixed);
        assert_eq!(EditorGridMode::parse(&read_pref(Some(&dir), EditorGridMode::FILE).unwrap()), EditorGridMode::Fixed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn paint_stride_thins_dense_grids_but_never_changes_the_quantum() {
        // 56 px per beat: a 1/16 is 14 px, painted every cell.
        assert_eq!(grid_paint_stride(PPQ / 4, 56.0), 1);
        // 1/256 at 56 px is 0.875 px per cell: every 7th cell is painted.
        assert_eq!(grid_paint_stride(PPQ / 64, 56.0), 7);
        assert_eq!(grid_paint_stride(PPQ / 8, 8.0), 6);
        let four_four = [(0, 0, TimeSignature::default())];
        let dots = grid_dot_ticks(&four_four, ArrangeGrid::TwoFiftySixth, 56.0, 0, 4 * PPQ);
        assert_eq!(dots[0], 7 * 15);
        assert!(dots.windows(2).all(|w| w[1] - w[0] == 105));
        // Bar grids paint no dots; odd bars restart at their own start.
        assert!(grid_dot_ticks(&four_four, ArrangeGrid::Bar, 56.0, 0, 4 * PPQ).is_empty());
        let seven_eight = TimeSignature::new(7, 8).unwrap();
        let bars = [(0, 0, seven_eight), (1, 3360, seven_eight)];
        let dots = grid_dot_ticks(&bars, ArrangeGrid::Quarter, 56.0, 0, 7000);
        assert_eq!(dots, vec![960, 1920, 2880, 3360 + 960, 3360 + 1920, 3360 + 2880]);
    }

    #[test]
    fn grid_change_never_changes_project() {
        let (mut studio, _) = studio_with_clip();
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection.clone(), false);
        let before = studio.project.clone();
        let revision = studio.history.revision();
        studio.step_arrange_grid(true);
        studio.step_arrange_grid(false);
        studio.step_arrange_grid(false);
        studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::Bar));
        studio.apply_grid_choice(GridChoice::SnapOff);
        studio.snap = !studio.snap;
        studio.history.observe(&mut studio.project, selection, false);
        assert_eq!(studio.project, before);
        assert_eq!(studio.history.revision(), revision, "no edit detected");
        assert!(!studio.history.can_undo(), "no undo entry");
    }

    #[test]
    fn snap_uses_selected_grid_for_clip_moves() {
        let (mut studio, clip) = studio_with_clip();
        let bar = studio.bar_ticks();
        studio.project.tracks.iter_mut().flat_map(|t| &mut t.clips)
            .find(|c| c.id == clip).unwrap().start = MusicalTime::from_ticks(PPQ + 37);
        studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::Bar));
        studio.zoom = 56.0;
        // Drag right by a bit more than one bar's worth of pixels.
        let pixels = 4.3 * studio.zoom;
        studio.move_arrangement_selection(studio.arrangement_move_delta(pixels));
        assert_eq!(clip_start(&studio, clip), bar, "lands on bar 2");
        // A 1/4 grid lands the same drag on a beat instead.
        studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::Quarter));
        studio.move_arrangement_selection(studio.arrangement_move_delta(1.4 * studio.zoom));
        assert_eq!(clip_start(&studio, clip), bar + PPQ);
    }

    #[test]
    fn arrow_keys_move_the_selected_clip_by_the_chosen_grid() {
        let (mut studio, clip) = studio_with_clip();
        let start = clip_start(&studio, clip);
        studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::Quarter));
        assert!(studio.nudge_selected_clips(1, false));
        assert_eq!(clip_start(&studio, clip), next_grid_tick(start, 1, PPQ));
        let bar = studio.bar_ticks();
        let before = clip_start(&studio, clip);
        assert!(studio.nudge_selected_clips(1, true), "shift moves a bar");
        assert_eq!(clip_start(&studio, clip), next_grid_tick(before, 1, bar));
        studio.apply_grid_choice(GridChoice::Spacing(ArrangeGrid::ThirtySecond));
        let before = clip_start(&studio, clip);
        studio.nudge_selected_clips(-1, false);
        assert_eq!(clip_start(&studio, clip), before - PPQ / 8);
        // Snap off: exact step, no rounding to a line.
        studio.project.tracks.iter_mut().flat_map(|t| &mut t.clips)
            .find(|c| c.id == clip).unwrap().start = MusicalTime::from_ticks(PPQ + 3);
        studio.apply_grid_choice(GridChoice::SnapOff);
        studio.nudge_selected_clips(1, false);
        assert_eq!(clip_start(&studio, clip), PPQ + 3 + PPQ / 8);
        studio.clear_arrangement_selection();
        assert!(!studio.nudge_selected_clips(1, false), "no selection: arrows seek instead");
    }

    #[test]
    fn arrow_up_down_moves_clips_between_tracks_of_the_same_kind() {
        let mut tracks = vec![
            Track::new(1, "A1", TrackKind::Audio),
            Track::new(2, "M1", TrackKind::Midi),
            Track::new(3, "A2", TrackKind::Audio),
            Track::new(4, "G", TrackKind::Group),
        ];
        assert_eq!(adjacent_compatible_track(&tracks, 0, 1), Some(2), "skips the MIDI track");
        assert_eq!(adjacent_compatible_track(&tracks, 2, -1), Some(0));
        assert_eq!(adjacent_compatible_track(&tracks, 2, 1), None);
        assert_eq!(adjacent_compatible_track(&tracks, 1, -1), None);
        tracks.push(Track::new(5, "M2", TrackKind::Midi));
        assert_eq!(adjacent_compatible_track(&tracks, 1, 1), Some(4));

        let (mut studio, clip) = studio_with_clip();
        let from = studio.project.tracks.iter().position(|t| t.clips.iter().any(|c| c.id == clip))
            .unwrap();
        let expected = adjacent_compatible_track(&studio.project.tracks, from, 1);
        studio.move_selected_clips_vertically(1);
        let now = studio.project.tracks.iter().position(|t| t.clips.iter().any(|c| c.id == clip));
        assert_eq!(now, Some(expected.unwrap_or(from)));
    }

    #[test]
    fn brief201_vertical_move_rejects_frozen_sources_and_destinations_atomically() {
        for frozen in [0, 3] {
            let (mut studio, _) = studio_with_clip();
            let template = studio.project.tracks[0].clips[0].clone();
            studio.project.tracks = (0..4)
                .map(|index| Track::new(index + 1, format!("Track {index}"), TrackKind::Midi))
                .collect();
            for index in [0, 2] {
                studio.project.tracks[index].clips.push(Clip {
                    id: 20 + index as u64,
                    ..template.clone()
                });
            }
            studio.project.tracks[frozen].frozen = Some(daw_core::FrozenRender {
                path: "unused.wav".into(),
                frames: 1,
            });
            studio.select_arrangement_clip(1, 20, false, false);
            studio.select_arrangement_clip(3, 22, true, false);
            let before = studio.project.clone();
            let undo = studio.history.undo_len();

            assert!(studio.move_selected_clips_vertically(1));
            assert_eq!(studio.project, before);
            assert_eq!(studio.history.undo_len(), undo);
            assert!(studio.error.as_deref().is_some_and(|error| error.starts_with("unfreeze")));
        }
    }

    fn ids(tracks: &[Track]) -> Vec<u64> {
        tracks.iter().map(|track| track.id).collect()
    }

    #[test]
    fn dragging_tracks_reorders_them_and_keeps_a_block_together() {
        let make = || (1..=5).map(|id| Track::new(id, format!("T{id}"), TrackKind::Midi))
            .collect::<Vec<_>>();
        let mut tracks = make();
        assert!(reorder_tracks(&mut tracks, &[1], 3));
        assert_eq!(ids(&tracks), vec![2, 3, 1, 4, 5], "down: lands before the old 4th row");
        let mut tracks = make();
        assert!(reorder_tracks(&mut tracks, &[5], 0));
        assert_eq!(ids(&tracks), vec![5, 1, 2, 3, 4], "to the top");
        let mut tracks = make();
        assert!(reorder_tracks(&mut tracks, &[2, 4], 5));
        assert_eq!(ids(&tracks), vec![1, 3, 5, 2, 4], "a multi-selection moves as a block");
        let mut tracks = make();
        assert!(!reorder_tracks(&mut tracks, &[3], 3), "dropping in place changes nothing");
        assert!(!reorder_tracks(&mut tracks, &[3], 2));
        assert_eq!(ids(&tracks), vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn insertion_index_and_rubber_band_follow_row_geometry() {
        let rows = [(1, 0.0, 100.0), (2, 100.0, 200.0), (3, 200.0, 260.0)];
        assert_eq!(track_insertion_index(&rows, -5.0), 0);
        assert_eq!(track_insertion_index(&rows, 60.0), 1);
        assert_eq!(track_insertion_index(&rows, 149.0), 1);
        assert_eq!(track_insertion_index(&rows, 151.0), 2);
        assert_eq!(track_insertion_index(&rows, 999.0), 3);
        assert_eq!(tracks_in_band(&rows, 150.0, 90.0), vec![1, 2], "either drag direction");
        assert_eq!(tracks_in_band(&rows, -50.0, 900.0), vec![1, 2, 3], "select all");
        assert!(tracks_in_band(&rows, 300.0, 400.0).is_empty());
    }

    #[test]
    fn header_clicks_and_band_selection_build_a_track_selection() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        let all = ids(&studio.project.tracks);
        studio.click_track_header(all[0], false);
        studio.click_track_header(all[1], true);
        assert_eq!(studio.selected_tracks, vec![all[0], all[1]]);
        studio.click_track_header(all[0], true);
        assert_eq!(studio.selected_tracks, vec![all[1]], "modifier click toggles");
        studio.finish_band_selection(all.clone(), Vec::new(), false);
        assert!(all.iter().all(|id| studio.track_is_selected(*id)));
        let last = *all.last().unwrap();
        studio.finish_track_move(&[last], 0);
        assert_eq!(studio.project.tracks[0].id, last);
    }

    #[test]
    fn zoom_steps_are_bounded_and_reversible() {
        let z = zoom_by(56.0, ZOOM_STEP, ARRANGE_ZOOM);
        assert!((zoom_by(z, 1.0 / ZOOM_STEP, ARRANGE_ZOOM) - 56.0).abs() < 1e-3);
        assert_eq!(zoom_by(300.0, 4.0, ARRANGE_ZOOM), ARRANGE_ZOOM.1);
        assert_eq!(zoom_by(9.0, 0.1, ARRANGE_ZOOM), ARRANGE_ZOOM.0);
        assert_eq!(zoom_by(56.0, f32::NAN, ARRANGE_ZOOM), 56.0);
    }

    #[test]
    fn zoom_keeps_the_beat_under_the_pointer_in_place() {
        // Track headers are 225 px; the view is scrolled 400 px; the pointer
        // is 300 px into the view, over beat (400 + 300 - 225) / 50 = 9.5.
        let (header, scroll, view_x) = (225.0, 400.0, 300.0);
        let new_scroll = zoom_anchor_offset(50.0, 100.0, header, scroll, view_x);
        let beat_after = (new_scroll + view_x - header) / 100.0;
        assert!((beat_after - 9.5).abs() < 1e-4, "beat moved to {beat_after}");
        // Zooming out near the start never scrolls before zero.
        assert_eq!(zoom_anchor_offset(100.0, 10.0, header, 0.0, 250.0), 0.0);
        // Anchor at the view's left edge keeps the left beat.
        let left = zoom_anchor_offset(50.0, 80.0, header, 1225.0, 0.0);
        assert!(((left - header) / 80.0 - 20.0).abs() < 1e-4);
    }

    #[test]
    fn keyboard_zoom_targets_the_editor_under_the_pointer() {
        let creation = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut studio = Studio::new(&creation, None);
        studio.detail_rect = Rect::from_min_max(Pos2::new(0.0, 600.0), Pos2::new(1500.0, 900.0));
        studio.detail = Detail::Clip;
        studio.request_keyboard_zoom(Some(Pos2::new(700.0, 700.0)), true);
        assert_eq!(studio.zoom_request.unwrap().target, ZoomTarget::Detail);
        studio.request_keyboard_zoom(Some(Pos2::new(700.0, 300.0)), false);
        let request = studio.zoom_request.unwrap();
        assert_eq!(request.target, ZoomTarget::Arrangement);
        assert!(request.factor < 1.0);
        studio.request_keyboard_zoom(None, true);
        assert_eq!(studio.zoom_request.unwrap().target, ZoomTarget::Arrangement, "default");
        studio.detail = Detail::Mixer;
        studio.request_keyboard_zoom(Some(Pos2::new(700.0, 700.0)), true);
        assert_eq!(studio.zoom_request.unwrap().target, ZoomTarget::Arrangement);
    }

    /// Ctrl+scroll over the Arrangement zooms around the pointer and the
    /// next frame scrolls so the same beat stays under it.
    #[test]
    fn ctrl_scroll_zooms_the_arrangement_around_the_pointer() {
        use egui::{Event, Modifiers, MouseWheelUnit, RawInput};
        let ctx = eg_test_context();
        let creation = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut studio = Studio::new(&creation, None);
        let frame = |studio: &mut Studio, events: Vec<Event>, modifiers: Modifiers| {
            let _ = ctx.run(RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 480.0))),
                events, modifiers, ..Default::default()
            }, |ctx| { egui::CentralPanel::default().show(ctx, |ui| studio.studio_arrangement(ui)); });
        };
        frame(&mut studio, vec![], Modifiers::NONE);
        let pointer = Pos2::new(700.0, 300.0);
        frame(&mut studio, vec![Event::PointerMoved(pointer)], Modifiers::NONE);
        let before = studio.zoom;
        frame(&mut studio, vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line, delta: Vec2::new(0.0, 3.0), modifiers: Modifiers::CTRL,
        }], Modifiers::CTRL);
        for _ in 0..3 { frame(&mut studio, vec![], Modifiers::NONE); }
        assert!(studio.zoom > before, "ctrl+scroll up zooms in: {before} -> {}", studio.zoom);
        assert!(studio.zoom <= ARRANGE_ZOOM.1);
    }
}

#[cfg(test)]
mod multi_arm_tests {
    use super::*;

    #[test]
    fn several_audio_tracks_arm_together_but_midi_arm_is_exclusive() {
        let mut tracks = vec![
            Track::new(1, "Mic", TrackKind::Audio),
            Track::new(2, "Guitar", TrackKind::Audio),
            Track::new(3, "Keys", TrackKind::Midi),
            Track::new(4, "Bass synth", TrackKind::Midi),
        ];
        toggle_track_arm(&mut tracks, 1);
        toggle_track_arm(&mut tracks, 2);
        assert!(tracks[0].armed && tracks[1].armed, "two inputs armed at once");
        toggle_track_arm(&mut tracks, 3);
        toggle_track_arm(&mut tracks, 4);
        assert!(!tracks[2].armed && tracks[3].armed, "one live MIDI target");
        assert!(tracks[0].armed && tracks[1].armed);
    }
}

#[cfg(test)]
mod time_edit_tests {
    use super::*;

    fn demo_studio() -> Studio {
        let mut studio = Studio::with_sample_rate(48_000);
        studio.view = View::Arrangement;
        studio.playhead_frame = 0;
        studio.history = ProjectHistory::new(&studio.project);
        studio
    }

    fn clip_start(studio: &Studio, track: usize, id: u64) -> i64 {
        studio.project.tracks[track]
            .clips
            .iter()
            .find(|clip| clip.id == id)
            .map(|clip| clip.start.ticks())
            .unwrap_or(-1)
    }

    #[test]
    fn insert_silence_splits_crossing_clips_and_shifts_later_objects() {
        let mut studio = demo_studio();
        let marker = daw_core::Marker {
            id: 900,
            at: MusicalTime::from_ticks(3 * PPQ),
            name: "Verse".into(),
            color: daw_core::TimelineColor::Ember,
        };
        studio.project.markers.push(marker);
        studio.project.tempo_map
            .insert(MusicalTime::from_ticks(3 * PPQ), Tempo::from_bpm(90.0).unwrap())
            .unwrap();
        studio.project.tracks[0]
            .automation
            .push(daw_core::AutomationLane::new(daw_core::AutomationTarget::Volume));
        studio.project.tracks[0].automation[0].set_point(
            MusicalTime::from_ticks(5 * PPQ), 0.5);
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        let before = studio.project.clone();
        studio.time_selection = Some((2 * PPQ, 4 * PPQ));
        assert!(studio.insert_time_selection());
        // The demo clip 0..8 splits at 2; its right part starts at 4.
        let clips = &studio.project.tracks[0].clips;
        assert_eq!(clips.len(), 2);
        let left = clips.iter().find(|clip| clip.id == 2).unwrap();
        assert_eq!(left.start.ticks(), 0);
        assert_eq!(left.duration.ticks(), 2 * PPQ);
        let right = clips.iter().find(|clip| clip.id != 2).unwrap();
        assert_eq!(right.start.ticks(), 4 * PPQ);
        assert_eq!(right.duration.ticks(), 6 * PPQ);
        // Objects after the insertion point moved by the inserted length.
        assert_eq!(studio.project.markers[0].at.ticks(), 5 * PPQ);
        assert!(studio.project.tempo_map
            .changes().any(|(at, _)| at.ticks() == 5 * PPQ));
        assert_eq!(studio.project.tracks[0].automation[0].points[0].time.ticks(), 7 * PPQ);
        // Every track with arrangement clips split at the same transaction.
        for track in studio.project.tracks.iter().filter(|track| !track.clips.is_empty()) {
            assert_eq!(track.clips.len(), 2, "{} also split", track.name);
            assert!(track.clips.iter().all(|clip| clip.start.ticks() == 0
                || clip.start.ticks() == 4 * PPQ));
        }
        // The pre-range clip is untouched.
        assert_eq!(clip_start(&studio, 0, 2), 0);
        // One undo restores the whole transaction.
        let after = studio.editor_selection();
        studio.history.observe(&mut studio.project, after, false);
        studio.history_step(false);
        assert_eq!(studio.project, before);
    }

    #[test]
    fn delete_time_splits_clips_and_removes_the_cut_material() {
        let mut studio = demo_studio();
        let selection = studio.editor_selection();
        studio.history.observe(&mut studio.project, selection, false);
        let before = studio.project.clone();
        studio.time_selection = Some((2 * PPQ, 4 * PPQ));
        assert!(studio.delete_time_selection());
        let clips = &studio.project.tracks[0].clips;
        assert_eq!(clips.len(), 2, "cut through one clip leaves two parts: {clips:?}");
        let left = clips.iter().find(|clip| clip.id == 2).unwrap();
        assert_eq!((left.start.ticks(), left.duration.ticks()), (0, 2 * PPQ));
        let tail = clips.iter().find(|clip| clip.id != 2).unwrap();
        assert_eq!((tail.start.ticks(), tail.duration.ticks()), (2 * PPQ, 4 * PPQ));
        let ClipKind::Midi(midi) = &tail.kind else { panic!("demo is MIDI") };
        // Notes from 4..8 quarters were rebased to the tail; 2 and 3 are gone.
        let starts: Vec<_> = midi.notes.iter().map(|note| note.start.ticks()).collect();
        assert_eq!(starts, vec![0, PPQ, 2 * PPQ, 3 * PPQ]);
        let after = studio.editor_selection();
        studio.history.observe(&mut studio.project, after, false);
        studio.history_step(false);
        assert_eq!(studio.project, before);
    }

    #[test]
    fn time_edits_reject_a_frozen_track_without_mutating_anything() {
        let mut studio = demo_studio();
        studio.project.tracks[0].frozen = Some(daw_core::FrozenRender {
            path: "frozen.wav".into(),
            frames: 1,
        });
        let before = studio.project.clone();
        studio.time_selection = Some((2 * PPQ, 4 * PPQ));
        assert!(!studio.insert_time_selection());
        assert!(!studio.delete_time_selection());
        assert_eq!(studio.project, before);
        assert!(studio.error.as_deref().unwrap_or("").contains("unfreeze"));
    }
}
